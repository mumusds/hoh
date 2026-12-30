//! The host's local API (contracts/openapi.json; docs/adr/ADR-016.md): the same routes on the Unix socket and on the
//! loopback port, each request checked for its token and, on the port, for its Host and Origin before anything else.
//! A command is answered only after its transaction committed; events reach SSE clients only through the store's
//! committed watermark, never from a handler, so a client that disconnects cannot lose or hasten one.

use super::HostHooks;
use super::get_run_port::{GetRunPort, GetRunRead};
use axum::Router;
use axum::body::Body;
use axum::extract::{Path as UrlPath, Query, Request, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::sse::{Event as SseEvent, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use futures_util::FutureExt as _;
use futures_util::stream::{self, Stream};

/// Capture starts on accept, but read-only routes and commands with no approval path need not wait for it.
type ConnectionPeer =
    futures_util::future::Shared<futures_util::future::BoxFuture<'static, super::origin::Peer>>;
use hoh_core::persistence::{
    CommandOutcome, EventRow, FileTeam, Input, Intent, NewEvent, NewOutbox, PersistError, Reader,
    RunProjection, RunTarget, Store, SubmitCommand, TeamChange, sse_event_json,
};
use hoh_core::protocol::{self, Command, CommandBody, RunState};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::convert::Infallible;
use std::sync::{Arc, Mutex};

/// Host-wide summary of ended SSE streams (per-stream gauges are logged once at stream end, Q8; `/healthz` unchanged).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SseMetrics {
    pub streams_ended: usize,
    pub max_pending_items: usize,
    pub max_pending_bytes: usize,
    pub total_events_sent: usize,
    pub total_oversized_events: usize,
}

#[derive(Default)]
pub(super) struct SseHostStats {
    pub(super) streams_ended: std::sync::atomic::AtomicUsize,
    pub(super) max_pending_items: std::sync::atomic::AtomicUsize,
    pub(super) max_pending_bytes: std::sync::atomic::AtomicUsize,
    pub(super) total_events_sent: std::sync::atomic::AtomicUsize,
    pub(super) total_oversized_events: std::sync::atomic::AtomicUsize,
}

impl SseHostStats {
    pub(super) fn snapshot(&self) -> SseMetrics {
        use std::sync::atomic::Ordering;
        let streams_ended = self.streams_ended.load(Ordering::SeqCst);
        SseMetrics {
            streams_ended,
            max_pending_items: self.max_pending_items.load(Ordering::SeqCst),
            max_pending_bytes: self.max_pending_bytes.load(Ordering::SeqCst),
            total_events_sent: self.total_events_sent.load(Ordering::SeqCst),
            total_oversized_events: self.total_oversized_events.load(Ordering::SeqCst),
        }
    }
}

/// What every request handler shares.
pub(super) struct Shared {
    pub(super) store: Store,
    pub(super) artifact_cache: super::artifacts::Cache,
    /// Read-only connections, used off the async workers (`spawn_blocking`).
    pub(super) readers: Mutex<Vec<Reader>>,
    pub(super) project_id: String,
    pub(super) token: String,
    pub(super) port: u16,
    pub(super) hooks: Arc<dyn HostHooks>,
    /// Becomes true when the host stops: event streams end then, so the connections can finish (M2T12R-01).
    pub(super) stop: tokio::sync::watch::Receiver<bool>,
    /// The event streams open now (docs/adr/ADR-021.md decision 6).
    pub(super) subscribers: std::sync::atomic::AtomicUsize,
    /// Every event stream opened so far (M2T06R-57: a brief subscription shows here, not in the gauge).
    pub(super) opened: std::sync::atomic::AtomicUsize,
    /// Total `POST /v1/commands` requests received by this host (used by recovery single-POST assertions).
    pub(super) commands_posted: std::sync::atomic::AtomicUsize,
    /// The host's own cgroup if it is delegated: attempts are then tracked by cgroups of their own
    /// (docs/adr/ADR-021.md decision 8d v5 to v7).
    pub(super) cgroups: Option<super::cgroup::Delegated>,
    /// The project's root (prompt override files are checked against it, docs/adr/ADR-022.md decision 11).
    pub(super) root: std::path::PathBuf,
    /// This process as the launcher of the attempts its runner starts (DC-FLAKE35): `None` when its identity could not
    /// be read (its attempts then record no launcher and use none of the rules).
    pub(super) me: Option<super::processes::Me>,
    /// What holds each attempt's termination proof now, as getRun's `projection.proof_held` shows it (DC-FLAKE35).
    pub(super) held: Arc<super::processes::HeldBook>,
    /// Per-process full-file validation cache for `searchArtifact` (CR-028 Q11).
    pub(super) search_cache: super::artifact_search::SearchValidationCache,
    /// Aggregated per-stream SSE gauge roll-up recorded on stream drop (CR-028 Q8).
    pub(super) sse_stats: SseHostStats,
    /// Debug builds only, like `Store::debug_*` (M4T03INT2-R1, M4LOW4-002): when set, the next `searchArtifact`
    /// request runs an object collection with this grace at this seam: before its read pin (the GC race the route
    /// must answer with `collected`) or after the pin and the tombstone re-read (the pin must keep the object). The
    /// product never sets it.
    #[cfg(debug_assertions)]
    pub(super) collect_in_artifact_search:
        Mutex<Option<(super::artifact_search::SearchGcSeam, std::time::Duration)>>,
    /// Debug builds only (M4LOW4-004): when set, the next `searchArtifact` request runs this hook with the file's
    /// path right before it opens the file, after every path check. The product never sets it.
    #[cfg(debug_assertions)]
    pub(super) before_artifact_search_file_open: Mutex<Option<ArtifactSearchOpenHook>>,
    /// Debug builds only (M4-T07 S5h, AC-015-03): when set, the next input file's last check (after its reservation,
    /// right before its reference is sent) runs this hook with the file's path before it reads the file, so a test can
    /// make the file unreadable or change its bytes there. The product never sets it.
    #[cfg(debug_assertions)]
    pub(super) input_file_before_verify: Mutex<Option<InputFileVerifyHook>>,
}

/// A test's hook run once right before an input file is read back for its last check (debug builds only, M4-T07 S5h).
#[cfg(debug_assertions)]
pub(super) type InputFileVerifyHook = Box<dyn FnOnce(&std::path::Path) + Send>;

/// A test's hook run once before a `searchArtifact` file open (debug builds only, M4LOW4-004).
#[cfg(debug_assertions)]
pub(super) type ArtifactSearchOpenHook = Box<dyn FnOnce(&std::path::Path) + Send>;

/// One open event stream, counted while it lives.
struct Subscribed(Arc<Shared>);

impl Subscribed {
    fn new(shared: Arc<Shared>) -> Subscribed {
        shared
            .subscribers
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        shared
            .opened
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Subscribed(shared)
    }
}

impl Drop for Subscribed {
    fn drop(&mut self) {
        self.0
            .subscribers
            .fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
    }
}

/// Which listener a request came through.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Via {
    Tcp,
    Unix,
}

/// Events read from the store per query while replaying (max items per SSE batch, AC-064-05).
const PAGE: usize = 500;
/// Serialized byte ceiling per SSE replay batch (1 MiB, AC-064-05).
const MAX_SSE_BYTES: usize = 1 << 20;
/// The raw bytes at most of a `POST /v1/commands` body (CR-028 §4 D10: at most 8 MiB, so that a SendInput at the
/// decoded limit still reaches the host in its worst JSON escaping).
const REQUEST_LIMIT: usize = 8 << 20;
/// The raw bytes at most of a non-SendInput command's body, checked after its kind is decoded and before any write
/// (CR-028 §4 D10: the other kinds keep 2 MiB; JSON whitespace padding counts).
const COMMAND_LIMIT: usize = 2 << 20;
/// The bytes at most of a SendInput's text once decoded (CR-028 §4: the editor's and SendInput's 1 MiB limit; the
/// adapter inline/file budget is `hoh_agents::input_budget`'s, not this).
const INPUT_TEXT_LIMIT: usize = 1 << 20;

fn routes(shared: Arc<Shared>, via: Via) -> Router {
    Router::new()
        .route(
            "/v1/commands",
            post(submit_command).layer(axum::extract::DefaultBodyLimit::max(REQUEST_LIMIT)),
        )
        .route("/v1/runs", get(list_runs))
        .route("/v1/runs/{run_id}", get(get_run))
        .route("/v1/runs/{run_id}/team", get(list_team))
        .route("/v1/runs/{run_id}/acceptance", get(list_acceptance))
        .route("/v1/runs/{run_id}/tasks", get(list_tasks))
        .route("/v1/runs/{run_id}/issues", get(list_issues))
        .route(
            "/v1/runs/{run_id}/evidence",
            get(super::query::list_evidence),
        )
        .route("/v1/runs/{run_id}/inputs", get(super::query::list_inputs))
        .route(
            "/v1/runs/{run_id}/timeline",
            get(super::query::list_run_timeline),
        )
        .route("/v1/timeline", get(super::query::list_project_timeline))
        .route(
            "/v1/artifacts/{artifact_id}/search",
            get(super::artifact_search::search_artifact),
        )
        .route(
            "/v1/runs/{run_id}/events",
            get(super::query::list_run_events),
        )
        .route("/v1/project/events", get(super::query::list_project_events))
        .route("/v1/events", get(stream_events))
        .route("/v1/artifacts/{artifact_id}", get(super::artifacts::get))
        .route("/healthz", get(health))
        .fallback(no_route)
        .method_not_allowed_fallback(no_route)
        .layer(middleware::from_fn_with_state(
            (shared.clone(), via),
            check_request,
        ))
        .with_state(shared)
}

/// How long a stopping host lets its connections finish before it ends them (ADR-016 decision 12).
const SHUTDOWN_GRACE: std::time::Duration = std::time::Duration::from_secs(5);
/// How long a connection may take to send a request's header.
const HEADER_READ: std::time::Duration = std::time::Duration::from_secs(30);

/// A listener the host accepts on.
pub(super) enum Listener {
    Tcp(tokio::net::TcpListener),
    Unix(tokio::net::UnixListener),
}

trait Io: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send {}
impl<T: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send> Io for T {}

impl Listener {
    async fn accept(&self) -> std::io::Result<(Box<dyn Io>, super::origin::Transport)> {
        use super::origin::Transport;
        Ok(match self {
            Listener::Tcp(l) => {
                let (stream, remote) = l.accept().await?;
                let local = stream.local_addr()?;
                (Box::new(stream), Transport::Tcp { local, remote })
            }
            Listener::Unix(l) => {
                let (stream, _) = l.accept().await?;
                let transport = stream
                    .peer_cred()
                    .ok()
                    .and_then(|cred| {
                        Some(Transport::Unix {
                            uid: cred.uid(),
                            pid: u32::try_from(cred.pid()?).ok()?,
                            inode: rustix::fs::fstat(&stream).ok()?.st_ino,
                        })
                    })
                    .unwrap_or(Transport::Unknown);
                (Box::new(stream), transport)
            }
        })
    }
}

/// Serve `listener` until the host stops; every connection is a task of this loop, so none outlives it: on stop each
/// gets a graceful shutdown (it finishes the request in hand), then [`SHUTDOWN_GRACE`], then it is ended and awaited
/// (ADR-016 decision 12, M2T12R-01, -60).
pub(super) async fn serve(
    listener: Listener,
    shared: Arc<Shared>,
    mut stop: tokio::sync::watch::Receiver<bool>,
) {
    let via = match listener {
        Listener::Tcp(_) => Via::Tcp,
        Listener::Unix(_) => Via::Unix,
    };
    let router = routes(shared, via);
    let mut connections = tokio::task::JoinSet::new();
    loop {
        tokio::select! {
            accepted = listener.accept() => {
                let (stream, transport) = match accepted {
                    Ok(stream) => stream,
                    Err(e) if matches!(
                        e.kind(),
                        std::io::ErrorKind::ConnectionRefused
                            | std::io::ErrorKind::ConnectionAborted
                            | std::io::ErrorKind::ConnectionReset
                    ) => continue,
                    // Out of descriptors and the like: the listener stays readable, so wait rather than spin
                    // (M2T12R-92).
                    Err(_) => {
                        tokio::select! {
                            _ = tokio::time::sleep(std::time::Duration::from_secs(1)) => {}
                            _ = stopped(stop.clone()) => break,
                        }
                        continue;
                    }
                };
                let router = router.clone();
                let mut conn_stop = stop.clone();
                // In the host's scope (super::begun): what a request starts is counted; the connection is not, this
                // loop joins it (ended after the grace) before it returns.
                connections.spawn(super::begun::scoped(async move {
                    let capture = super::begun::spawn_blocking(move || super::origin::Peer::capture(transport));
                    let peer: ConnectionPeer = async move {
                        capture.await.unwrap_or_else(|_| super::origin::Peer::capture(super::origin::Transport::Unknown))
                    }.boxed().shared();
                    let service = hyper_util::service::TowerToHyperService::new(router.layer(axum::Extension(peer)));
                    let mut builder = hyper::server::conn::http1::Builder::new();
                    builder
                        .timer(hyper_util::rt::TokioTimer::new())
                        .header_read_timeout(HEADER_READ);
                    let conn = builder.serve_connection(hyper_util::rt::TokioIo::new(stream), service);
                    tokio::pin!(conn);
                    tokio::select! {
                        _ = conn.as_mut() => {}
                        _ = stopped(conn_stop.clone()) => {
                            conn.as_mut().graceful_shutdown();
                            let _ = conn.await;
                        }
                    }
                    let _ = conn_stop.borrow_and_update();
                }));
            }
            // A finished connection is collected as it goes.
            Some(_) = connections.join_next(), if !connections.is_empty() => {}
            _ = stopped(stop.clone()) => break,
        }
    }
    let _ = stop.borrow_and_update();
    drop(listener);
    let finished = tokio::time::timeout(SHUTDOWN_GRACE, async {
        while connections.join_next().await.is_some() {}
    })
    .await;
    if finished.is_err() {
        connections.abort_all();
        while connections.join_next().await.is_some() {}
    }
}

async fn stopped(mut stop: tokio::sync::watch::Receiver<bool>) {
    while !*stop.borrow_and_update() {
        if stop.changed().await.is_err() {
            return;
        }
    }
}

/// An `Error` body (openapi `components.schemas.Error`).
pub(super) fn error(
    status: StatusCode,
    code: &str,
    message: impl Into<String>,
    retryable: bool,
    current_revision: Option<i64>,
) -> Response {
    let body = json!({
        "code": code,
        "message": message.into(),
        "retryable": retryable,
        "current_revision": current_revision,
    });
    (status, axum::Json(body)).into_response()
}

/// A refused team change (REQ-018, ADR-022 decision 5): 400 INVALID_TEAM_CONFIG with the key path and the team
/// revision that stays current.
fn team_refused(key_path: &str, message: &str, current_revision: Option<i64>) -> Response {
    let body = json!({
        "code": "INVALID_TEAM_CONFIG",
        "message": message,
        "retryable": false,
        "current_revision": current_revision,
        "details": {"key_path": key_path},
    });
    (StatusCode::BAD_REQUEST, axum::Json(body)).into_response()
}

/// The key path of a ConfigureTeam's schema violation that is the team's (ADR-022 decision 5): one inside the payload
/// is its path there; one of the payload itself is the name of the member it misses, else `payload` (M2T07R-100).
fn team_key_path(violation: &hoh_core::schema::Violation) -> Option<String> {
    if let Some(inside) = violation.instance_path.strip_prefix("/payload/") {
        return Some(inside.replace('/', "."));
    }
    if violation.instance_path != "/payload" {
        return None;
    }
    let missing = violation
        .schema_path
        .ends_with("/required")
        .then(|| violation.message.strip_prefix("missing required property "))
        .flatten();
    Some(missing.unwrap_or("payload").to_owned())
}

/// Anything else: an Error body too (M2T12R-03).
async fn no_route() -> Response {
    error(
        StatusCode::NOT_FOUND,
        "NOT_FOUND",
        "no such route or method",
        false,
        None,
    )
}

/// A store failure's own text goes to the host's stderr, never to a client (ADR-016 decision 6, M2T12R-02).
fn log(detail: &str) {
    use std::io::Write as _;
    let _ = writeln!(std::io::stderr(), "hoh host: {detail}");
}

fn forbidden(message: &str) -> Response {
    error(StatusCode::FORBIDDEN, "FORBIDDEN", message, false, None)
}

/// Tokens compared in time independent of where they differ.
fn same_token(given: &[u8], expected: &[u8]) -> bool {
    given.len() == expected.len()
        && given
            .iter()
            .zip(expected)
            .fold(0u8, |acc, (a, b)| acc | (a ^ b))
            == 0
}

/// On the port: `Host` must be the bound loopback address and `Origin` absent or that address (a page elsewhere, or a
/// DNS-rebound name, is refused). On the socket: no `Origin` at all. Everywhere but `/healthz`: the token.
async fn check_request(
    State((shared, via)): State<(Arc<Shared>, Via)>,
    request: Request,
    next: Next,
) -> Response {
    // A stopping host takes nothing more (ADR-016 decision 12).
    if *shared.stop.borrow() {
        return error(
            StatusCode::SERVICE_UNAVAILABLE,
            "GONE",
            "the host is stopping; retry with the next host",
            true,
            None,
        );
    }
    let headers = request.headers();
    let origins: Vec<&HeaderValue> = headers.get_all(header::ORIGIN).iter().collect();
    // More than one Origin is refused, and so is a request target naming any authority (M2T12R-05).
    if origins.len() > 1 {
        return forbidden("more than one Origin");
    }
    let authority = request.uri().authority().map(|a| a.as_str().to_owned());
    match via {
        Via::Tcp => {
            let bound = format!("127.0.0.1:{}", shared.port);
            let hosts: Vec<&HeaderValue> = headers.get_all(header::HOST).iter().collect();
            if hosts.len() != 1 || hosts[0].to_str().ok() != Some(bound.as_str()) {
                return forbidden("the Host header is not the host's loopback address");
            }
            if authority.is_some_and(|a| a != bound) {
                return forbidden("the request target names another authority");
            }
            if origins
                .first()
                .is_some_and(|o| o.to_str().ok() != Some(format!("http://{bound}").as_str()))
            {
                return forbidden("the Origin is not the host's loopback address");
            }
        }
        Via::Unix => {
            if !origins.is_empty() {
                return forbidden("requests on the socket carry no Origin");
            }
            if authority.is_some() {
                return forbidden("the request target names an authority");
            }
        }
    }
    if request.uri().path() != "/healthz" {
        let given = headers
            .get("x-hoh-token")
            .map(HeaderValue::as_bytes)
            .unwrap_or_default();
        if !same_token(given, shared.token.as_bytes()) {
            return forbidden("missing or wrong X-HoH-Token");
        }
    }
    next.run(request).await
}

/// 200 while the host can write; 503 once its database writer has ended (M2T12R-150).
async fn health(State(shared): State<Arc<Shared>>) -> Response {
    if shared.store.writer_alive() {
        (StatusCode::OK, axum::Json(json!({"status": "ok"}))).into_response()
    } else {
        (
            StatusCode::SERVICE_UNAVAILABLE,
            axum::Json(json!({"status": "the database writer stopped"})),
        )
            .into_response()
    }
}

/// Read with a pooled read-only connection, off the async workers (REQ-062: reads are never held up by the writer).
pub(super) async fn read<T: Send + 'static>(
    shared: &Arc<Shared>,
    query: impl FnOnce(&Reader) -> Result<T, PersistError> + Send + 'static,
) -> Result<T, PersistError> {
    let shared = shared.clone();
    #[cfg(debug_assertions)]
    let traced = GET_RUN_TRACED.try_with(Clone::clone).ok();
    super::begun::spawn_blocking(move || {
        let pooled = shared.readers.lock().ok().and_then(|mut pool| pool.pop());
        let reader = match pooled {
            Some(reader) => reader,
            None => shared.store.reader()?,
        };
        #[cfg(debug_assertions)]
        let recording = traced.as_deref().map(|run| reader.debug_trace_get_run(run));
        let result = query(&reader);
        #[cfg(debug_assertions)]
        drop(recording);
        if let Ok(mut pool) = shared.readers.lock() {
            pool.push(reader);
        }
        result
    })
    .await
    .map_err(|e| PersistError::Storage(format!("a read did not finish: {e}")))?
}

/// The project's team revision now, for a team command's `current_revision`; none when it cannot be read.
async fn team_revision(shared: &Arc<Shared>) -> Option<i64> {
    let project = shared.project_id.clone();
    read(shared, move |reader| reader.team_revision(&project))
        .await
        .ok()
}

/// The project's configuration file as a team revision (docs/adr/ADR-022.md decision 6), read at the host's start and at
/// each StartRun: when its parsed team+scheduler (or built-in defaults) differs from the last file team identity,
/// its whole team becomes the next revision, through the same store path as a ConfigureTeam, its command
/// `config-file/<sha256>/<base revision>`. An invalid file changes nothing: one `config.invalid` event per file content,
/// and the error for StartRun to refuse with (REQ-018 failure mode 5).
pub(super) async fn sync_config(
    shared: &Arc<Shared>,
) -> Result<hoh_core::config::Config, Unsynced> {
    let root = shared.root.clone();
    let loaded = super::begun::spawn_blocking(move || hoh_core::config::load_file(&root))
        .await
        .unwrap_or_else(|e| {
            Err(hoh_core::config::ConfigError {
                file: None,
                key: None,
                line: None,
                column: None,
                message: format!("the file could not be read: {e}"),
            })
        });
    let sha = |text: &[u8]| -> String {
        Sha256::digest(text)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect()
    };
    let (config, text) = match loaded {
        Ok(found) => found,
        Err(error) => {
            let content =
                std::fs::read(shared.root.join(hoh_core::config::FILE)).unwrap_or_default();
            let event_id = format!("config-invalid/{}", sha(&content));
            let project = shared.project_id.clone();
            let seen = {
                let id = event_id.clone();
                read(shared, move |reader| reader.event_exists(&project, &id))
                    .await
                    .unwrap_or(false)
            };
            if !seen {
                let commit = hoh_core::persistence::Commit {
                    events: vec![NewEvent {
                        intent: Intent::Progress,
                        project_id: shared.project_id.clone(),
                        event_id,
                        run_id: None,
                        kind: hoh_core::kinds::ProducedEventKind::ConfigInvalid,
                        payload: json!({
                            "path": error.file.as_ref().map(|f| f.display().to_string()),
                            "key_path": error.key, "line": error.line, "column": error.column,
                            "message": error.message,
                        }),
                    }],
                    ..hoh_core::persistence::Commit::default()
                };
                if let Err(e) = shared.store.commit(commit).await {
                    log(&format!("config.invalid could not be recorded: {e}"));
                }
            }
            return Err(Unsynced::Invalid(error));
        }
    };
    // Q6: file identity is the parsed team+scheduler (a role's prompt path included), never the bytes of UI settings,
    // budgets, comments or prompt files.
    let identity = |team: &std::collections::BTreeMap<String, hoh_core::config::Role>,
                    scheduler: &hoh_core::schedule::Params| {
        sha(json!({"team": team, "scheduler": scheduler})
            .to_string()
            .as_bytes())
    };
    let team_digest = |cfg: &hoh_core::config::Config| identity(&cfg.team, &cfg.scheduler);
    let digest = team_digest(&config);
    let builtin_digest = team_digest(&hoh_core::config::Config::default());
    let source = match &text {
        Some(_) => json!({"kind": "file", "path": hoh_core::config::FILE,
            "identity": "team-scheduler-v1", "sha256": digest}),
        None => json!({"kind": "builtin"}),
    };
    // Another host life, or a StartRun at the same time, may have made it already: the command is then a replay. A
    // file that could not be applied is not taken as applied (M2T07R-204).
    for _ in 0..3 {
        let project = shared.project_id.clone();
        let latest = read(shared, move |reader| {
            Ok((
                reader.team_file_revision(&project)?,
                reader.team_revision(&project)?,
            ))
        })
        .await;
        let (made, base) = latest.map_err(Unsynced::Store)?;
        let previous_digest = match made.as_ref() {
            None => Some(builtin_digest.clone()),
            Some(old) if old.source["kind"] == "builtin" => Some(builtin_digest.clone()),
            Some(old) if old.source["identity"] == "team-scheduler-v1" => {
                old.source["sha256"].as_str().map(str::to_owned)
            }
            // A legacy raw-file identity: the identity of the team and scheduler that revision recorded, so an
            // unchanged file makes no revision and a later API ConfigureTeam stays current (T08S1-R-202).
            Some(old) => Some(identity(
                &old.team,
                &hoh_core::schedule::Params::from_settings(Some(&old.scheduler)),
            )),
        };
        if previous_digest.as_deref() == Some(digest.as_str()) {
            return Ok(config);
        }
        shared.hooks.before_file_revision();
        let tag = source["sha256"].as_str().unwrap_or("builtin").to_owned();
        let command_id = format!("config-file/{tag}/{base}");
        let payload = json!({"source": source});
        let submit = SubmitCommand {
            command_id: command_id.clone(),
            idempotency_key: command_id.clone(),
            kind: "ConfigureTeam".to_owned(),
            run_id: String::new(),
            expected_revision: base,
            payload: payload.clone(),
            payload_sha256: sha(payload.to_string().as_bytes()),
            target: RunTarget::Team(TeamChange {
                bindings: None,
                scheduler: None,
                root: None,
                file: Some(FileTeam {
                    team: config.team.clone(),
                    scheduler: config.scheduler,
                    source: source.clone(),
                }),
            }),
            event: NewEvent {
                intent: Intent::Progress,
                project_id: shared.project_id.clone(),
                event_id: command_id.clone(),
                run_id: None,
                kind: hoh_core::kinds::ProducedEventKind::TeamConfigured,
                payload: json!({"command_id": command_id, "revision": base + 1, "source": source}),
            },
            outbox: None,
        };
        match shared.store.submit_command(submit).await {
            Err(PersistError::StaleRevision { .. }) => continue,
            Err(e) => return Err(Unsynced::Store(e)),
            Ok(_) => return Ok(config),
        }
    }
    Err(Unsynced::Moving)
}

/// Why the project's configuration file was not made the current team revision (decision 6).
#[derive(Debug)]
pub(super) enum Unsynced {
    /// The file is invalid (REQ-018 failure mode 5): StartRun is refused with where.
    Invalid(hoh_core::config::ConfigError),
    /// Its revision could not be read or written.
    Store(PersistError),
    /// The team changed under it at each of its tries.
    Moving,
}

impl std::fmt::Display for Unsynced {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Unsynced::Invalid(e) => write!(f, "{e}"),
            Unsynced::Store(e) => write!(f, "its revision could not be written: {e}"),
            Unsynced::Moving => f.write_str("the team changed at each try to apply it"),
        }
    }
}

/// A StartRun refused for the project's invalid configuration file (REQ-018 failure mode 5): 400 INVALID_TEAM_CONFIG
/// with the file's path, the key path, line and column, and the team's revision.
async fn config_refused(shared: &Arc<Shared>, e: &hoh_core::config::ConfigError) -> Response {
    let body = json!({
        "code": "INVALID_TEAM_CONFIG",
        "message": e.message,
        "retryable": false,
        "current_revision": team_revision(shared).await,
        "details": {
            "path": e.file.as_ref().map(|f| f.display().to_string()),
            "key_path": e.key, "line": e.line, "column": e.column,
        },
    });
    (StatusCode::BAD_REQUEST, axum::Json(body)).into_response()
}

/// The revision of `run_id` now, for a conflict's `current_revision`.
async fn current_revision(shared: &Arc<Shared>, run_id: &str) -> Option<i64> {
    let run_id = run_id.to_owned();
    read(shared, move |reader| reader.snapshot(&run_id))
        .await
        .ok()
        .flatten()
        .map(|(run, _)| run.revision)
}

fn approval_refused(reason: &str) -> Response {
    (
        StatusCode::FORBIDDEN,
        axum::Json(json!({
            "code":"SPEC_APPROVAL_NOT_USER", "message":"only a user may approve a specification",
            "retryable":false, "current_revision":null, "details":{"reason":reason}
        })),
    )
        .into_response()
}

/// Read failures on the committed Event routes have no command revision.
pub(super) fn event_read_error(e: PersistError) -> Response {
    log(&e.to_string());
    let (code, message, retryable) = match e {
        PersistError::Busy(_) => (
            "DB_BUSY",
            "the database stayed locked for the busy timeout",
            true,
        ),
        PersistError::Full(_) => ("DB_FULL", "the database's file system is full", true),
        _ => (
            "UNPROCESSABLE",
            "the store could not read committed events",
            false,
        ),
    };
    error(
        StatusCode::SERVICE_UNAVAILABLE,
        code,
        message,
        retryable,
        None,
    )
}

/// A store error as the API answers it (ADR-016): conflicts are 409 with the current revision, a busy or full
/// database is 503 and retryable; the database's own text never reaches the client.
pub(super) async fn store_error(shared: &Arc<Shared>, run_id: &str, e: PersistError) -> Response {
    match e {
        PersistError::StorageLowSpace{available_bytes,required_bytes,min_free_bytes} => (
            StatusCode::SERVICE_UNAVAILABLE,
            axum::Json(json!({"code":"STORAGE_LOW_SPACE","message":"input not accepted: storage space is insufficient",
                "retryable":false,"current_revision":current_revision(shared,run_id).await,
                "details":{"reason":"STORAGE_LOW_SPACE","available_bytes":available_bytes,"required_bytes":required_bytes,"min_free_bytes":min_free_bytes}}))
        ).into_response(),
        PersistError::SpecApprovalNotUser(reason) => approval_refused(reason),
        PersistError::SpecConflict(details) => (
            StatusCode::CONFLICT,
            axum::Json(json!({"code":"SPEC_CONFLICT","message":"specification conflicts with the current sources or approved base",
                "retryable":false,"current_revision":current_revision(shared,run_id).await,"details":*details})),
        ).into_response(),
        PersistError::SpecInvalid(error) => (
            StatusCode::UNPROCESSABLE_ENTITY,
            axum::Json(json!({"code":"SPEC_INVALID","message":error.to_string(),"retryable":false,
                "current_revision":current_revision(shared,run_id).await,
                "details":{"path":error.path,"line":error.line,"error":error.error}})),
        ).into_response(),
        PersistError::SpecUnsourced(details) => (
            StatusCode::UNPROCESSABLE_ENTITY,
            axum::Json(json!({"code":"SPEC_INVALID","message":"decisions of the specification cite no source the project holds",
                "retryable":false,"current_revision":current_revision(shared,run_id).await,"details":*details})),
        ).into_response(),
        PersistError::KeyReuse(key) => error(
            StatusCode::CONFLICT,
            "KEY_REUSE",
            format!("idempotency key {key} was accepted with another payload"),
            false,
            current_revision(shared, run_id).await,
        ),
        PersistError::StaleRevision {
            entity,
            expected,
            actual,
            ..
        } => {
            let what = if entity == hoh_core::persistence::Entity::Team {
                "the team"
            } else {
                "the run"
            };
            error(
                StatusCode::CONFLICT,
                "STALE_REVISION",
                match actual {
                    Some(actual) => {
                        format!("expected revision {expected}, {what} is at revision {actual}")
                    }
                    None => format!("expected revision {expected}, {what} has no revision"),
                },
                false,
                actual,
            )
        }
        PersistError::InvalidTeamConfig {
            key_path,
            message,
            current_revision,
        } => team_refused(&key_path, &message, Some(current_revision)),
        PersistError::RunConfigFrozen(run_id) => {
            let body = json!({
                "code": "RUN_CONFIG_FROZEN",
                "message": format!(
                    "run {run_id} keeps the scheduler parameters of its snapshot; a change applies to runs started later"
                ),
                "retryable": false,
                "current_revision": null,
                "details": {"key_path": "scheduler"},
            });
            (StatusCode::CONFLICT, axum::Json(body)).into_response()
        }
        // With the store's details when it gives them: a ResumeRun's refusal names the run's state and what of its
        // stop still holds, which a client reads instead of the message (docs/adr/ADR-031.md decision 16).
        PersistError::IllegalTransition {
            from,
            to,
            why,
            details,
            ..
        } => {
            let mut body = json!({
                "code": "ILLEGAL_TRANSITION",
                "message": format!("{from} -> {to}: {why}"),
                "retryable": false,
                "current_revision": current_revision(shared, run_id).await,
            });
            if let Some(details) = details {
                body["details"] = *details;
            }
            (StatusCode::CONFLICT, axum::Json(body)).into_response()
        }
        PersistError::RunNotFound(id) => error(
            StatusCode::CONFLICT,
            "RUN_NOT_FOUND",
            format!("run {id} does not exist"),
            false,
            None,
        ),
        // An answer's choice that is not its question's (docs/adr/ADR-031.md decision 7).
        PersistError::BadRequest(detail) => error(
            StatusCode::BAD_REQUEST,
            "BAD_REQUEST",
            detail,
            false,
            current_revision(shared, run_id).await,
        ),
        PersistError::Busy(_) => error(
            StatusCode::SERVICE_UNAVAILABLE,
            "DB_BUSY",
            "the database stayed locked for the busy timeout; nothing was written",
            true,
            current_revision(shared, run_id).await,
        ),
        PersistError::SpecSourceUnavailable(detail) => error(
            StatusCode::SERVICE_UNAVAILABLE,
            "SPEC_SOURCE_UNAVAILABLE",
            format!("specification source could not be read; nothing was written: {detail}"),
            true,
            current_revision(shared, run_id).await,
        ),
        // The writer ended (a panic): this host can write no more and stops; the next one can (M2T12R-150).
        PersistError::WriterStopped => error(
            StatusCode::SERVICE_UNAVAILABLE,
            "GONE",
            "the host's database writer stopped; retry with the next host",
            true,
            None,
        ),
        // The fixed text to the client (decision 6); the store's reason, with any path its room probe left
        // (docs/09 fault matrix item 7, F7-303), to the host's log.
        PersistError::Full(detail) => {
            log(&detail);
            error(
                StatusCode::SERVICE_UNAVAILABLE,
                "DB_FULL",
                "the database's file system is full; nothing was written",
                true,
                current_revision(shared, run_id).await,
            )
        }
        PersistError::IntegrityViolation(detail) => {
            log(&detail);
            error(
                StatusCode::CONFLICT,
                "CONFLICT",
                "the command conflicts with stored data (its command_id may be used by another command)",
                false,
                current_revision(shared, run_id).await,
            )
        }
        // With the store's reason: the host's log may be where it cannot write either (a file system turned
        // read-only, docs/09 fault matrix item 7).
        other => {
            log(&other.to_string());
            error(
                StatusCode::SERVICE_UNAVAILABLE,
                "UNPROCESSABLE",
                format!("the store could not apply the request: {other}"),
                false,
                None,
            )
        }
    }
}

/// Why the decoded `body` of `command` is over its limit (CR-028 §4 D10; see [`COMMAND_LIMIT`], [`INPUT_TEXT_LIMIT`]).
fn decoded_too_large(body: &[u8], command: &Command) -> Option<String> {
    let over = |what: &str, limit: usize| {
        Some(format!(
            "the request body is too large ({what}: at most {limit} bytes): the input was not accepted"
        ))
    };
    match &command.body {
        CommandBody::SendInput(input) if input.text.len() > INPUT_TEXT_LIMIT => {
            over("a SendInput text", INPUT_TEXT_LIMIT)
        }
        CommandBody::SendInput(_) => None,
        _ if body.len() > COMMAND_LIMIT => over("this command kind", COMMAND_LIMIT),
        _ => None,
    }
}

/// `POST /v1/commands` (openapi `submitCommand`). StartRun, PauseRun, ResumeRun and CancelRun are applied (ADR-021);
/// the other kinds come with their tasks and are refused as not yet supported, with nothing written.
async fn submit_command(
    State(shared): State<Arc<Shared>>,
    axum::Extension(peer): axum::Extension<ConnectionPeer>,
    body: Result<axum::body::Bytes, axum::extract::rejection::BytesRejection>,
) -> Response {
    shared
        .commands_posted
        .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let Ok(body) = body else {
        return error(
            StatusCode::BAD_REQUEST,
            "BAD_REQUEST",
            "the request body could not be read (too large or broken)",
            false,
            None,
        );
    };
    let value: Value = match serde_json::from_slice(&body) {
        Ok(value) => value,
        Err(e) => {
            return error(
                StatusCode::BAD_REQUEST,
                "BAD_REQUEST",
                format!("the body is not JSON: {e}"),
                false,
                None,
            );
        }
    };
    let command: Command = match protocol::decode(&value) {
        Ok(command) => command,
        // A team change that does not match the contract (apply_at other than checkpoint, a bindings member of
        // another type, a payload missing apply_at): 400 INVALID_TEAM_CONFIG with the key path (REQ-018 failure mode 4,
        // ADR-022 decision 5). A violation of the payload or inside it is the team's; the envelope's stays BAD_REQUEST
        // (M2T07R-58, -100).
        Err(protocol::DecodeError::Schema(violations))
            if value["kind"] == "ConfigureTeam"
                && violations.iter().any(|v| team_key_path(v).is_some()) =>
        {
            let (key_path, message) = violations
                .iter()
                .find_map(|v| team_key_path(v).map(|key_path| (key_path, v.message.clone())))
                .unwrap_or_default();
            let revision = team_revision(&shared).await;
            return team_refused(&key_path, &message, revision);
        }
        Err(e) => {
            return error(
                StatusCode::BAD_REQUEST,
                "BAD_REQUEST",
                format!("the command does not match the contract: {e}"),
                false,
                None,
            );
        }
    };
    // The decoded body's limits, after the kind is known and before anything is written (CR-028 §4 D10, AC-015-03): a
    // non-SendInput command over 2 MiB of raw body, or a SendInput whose text is over 1 MiB. Same 400 as a body the
    // route could not read; no 413, no new error body, nothing written, the client keeps its draft.
    if let Some(too_large) = decoded_too_large(&body, &command) {
        return error(
            StatusCode::BAD_REQUEST,
            "BAD_REQUEST",
            too_large,
            false,
            None,
        );
    }
    // Only these command shapes can become a specification approval (including question answers and untargeted REPLY).
    // Everything else carries no approval authority and must not be delayed by /proc observations.
    let may_approve = matches!(
        &command.body,
        CommandBody::ApproveSpec(_) | CommandBody::AnswerQuestion(_)
    ) || matches!(&command.body, CommandBody::SendInput(input) if input.input_kind == hoh_core::protocol::InputKind::Reply && input.target_role.is_none());
    let origin = if may_approve {
        let peer = peer.await;
        super::begun::spawn_blocking(move || peer.origin())
            .await
            .unwrap_or(hoh_core::origin::Origin::Unknown)
    } else {
        hoh_core::origin::Origin::Unknown
    };
    // Refuse before reading the specification or consulting idempotency. The store repeats this guard.
    if matches!(command.body, CommandBody::ApproveSpec(_))
        && let Some(reason) = origin.refusal()
    {
        return approval_refused(reason);
    }
    // A new run takes the project's configuration file as it is now: an invalid one refuses it, the last revision
    // staying (docs/adr/ADR-022.md decision 6, REQ-018 failure mode 5).
    let mut effective = None;
    if matches!(command.body, CommandBody::StartRun(_)) {
        match sync_config(&shared).await {
            Ok(config) => effective = Some(config),
            Err(Unsynced::Invalid(e)) => return config_refused(&shared, &e).await,
            // As any store failure of a command: nothing was started.
            Err(Unsynced::Store(e)) => return store_error(&shared, "", e).await,
            Err(Unsynced::Moving) => {
                return error(
                    StatusCode::CONFLICT,
                    "STALE_REVISION",
                    "the team changed while the project's configuration file was applied; retry",
                    true,
                    team_revision(&shared).await,
                );
            }
        }
    }
    // The control commands (docs/adr/ADR-021.md decisions 5, 7, 8): their kind, where the run moves, the event's kind
    // and payload, and the runtime notice for the host loop (ADR-016 decision 5, ADR-018 decision 4).
    let mut regeneration = None;
    let (name, target, event_kind, control, details) = match &command.body {
        CommandBody::StartRun(start) => {
            let mode = json!(start.mode).as_str().unwrap_or("AUTO").to_owned();
            (
                "StartRun",
                RunTarget::Start {
                    max_discussion_rounds: effective
                        .as_ref()
                        .map_or(2, |config| config.supervision.max_discussion_rounds),
                    mode: mode.clone(),
                    project: effective.as_ref().map_or_else(
                        || hoh_core::config::Config::default().project,
                        |c| c.project.clone(),
                    ),
                    mode_cycle: effective.as_ref().map_or_else(
                        || hoh_core::config::Config::default().ui.mode_cycle,
                        |config| config.ui.mode_cycle.clone(),
                    ),
                    budget: effective.as_ref().map_or_else(
                        || hoh_core::config::Config::default().budget,
                        |config| config.budget.clone(),
                    ),
                    policy: effective.as_ref().map_or_else(
                        || hoh_core::config::Config::default().supervision.policy,
                        |config| config.supervision.policy.clone(),
                    ),
                    assumptions: effective
                        .as_ref()
                        .map(|config| config.assumptions.clone())
                        .unwrap_or_default(),
                    unattended: !start.interactive,
                },
                hoh_core::kinds::ProducedEventKind::RunCreated,
                None,
                start_run_details(&start.goal, &mode, start.interactive),
            )
        }
        CommandBody::SetMode(change) => (
            "SetMode",
            RunTarget::SetMode(change.mode),
            hoh_core::kinds::ProducedEventKind::RunModeChanged,
            None,
            json!({}),
        ),
        CommandBody::PauseRun(reason) => (
            "PauseRun",
            RunTarget::To(RunState::PauseRequested),
            hoh_core::kinds::ProducedEventKind::RunPauseRequested,
            Some("PAUSE_REQUESTED"),
            json!({"state": "PAUSE_REQUESTED", "reason": reason.reason}),
        ),
        CommandBody::CancelRun(reason) => (
            "CancelRun",
            RunTarget::To(RunState::CancelRequested),
            hoh_core::kinds::ProducedEventKind::RunCancelRequested,
            Some("CANCEL_REQUESTED"),
            json!({"state": "CANCEL_REQUESTED", "reason": reason.reason}),
        ),
        // The project's team (docs/adr/ADR-022.md decisions 3 to 5): revision r+1 when accepted.
        CommandBody::ConfigureTeam(team) => (
            "ConfigureTeam",
            RunTarget::Team(TeamChange {
                bindings: team.bindings.clone().map(Value::Object),
                scheduler: team.scheduler.clone(),
                root: Some(shared.root.clone()),
                file: None,
            }),
            hoh_core::kinds::ProducedEventKind::TeamConfigured,
            None,
            // The project's event whether or not a run is named (ADR-022 decision 4; docs/adr/ADR-031.md correction
            // D, -501): the named run, if any, only in its payload.
            json!({
                "revision": command.expected_revision.saturating_add(1),
                "bindings": team.bindings,
                "scheduler": team.scheduler,
                "run_id": command.run_id,
            }),
        ),
        // No notice: nothing waits for a resume but the rounds, which follow the run's state.
        CommandBody::ResumeRun(reason) => (
            "ResumeRun",
            RunTarget::Resume,
            hoh_core::kinds::ProducedEventKind::RunResumed,
            None,
            json!({"reason": reason.reason}),
        ),
        // An input to the run (docs/adr/ADR-031.md decision 7): its acceptance event names the command (and the
        // question it answered, added by the store), so a client follows from it.
        CommandBody::SendInput(input) => (
            "SendInput",
            RunTarget::Input(Input::Send {
                text: input.text.clone(),
                target_role: input.target_role.clone(),
                input_kind: json!(input.input_kind)
                    .as_str()
                    .unwrap_or("REPLY")
                    .to_owned(),
            }),
            hoh_core::kinds::ProducedEventKind::InputAccepted,
            None,
            json!({}),
        ),
        CommandBody::AnswerQuestion(answer) => (
            "AnswerQuestion",
            RunTarget::Input(Input::Answer {
                question_id: answer.question_id.clone(),
                answer: answer.answer.clone(),
                choice_id: answer.choice_id.clone().flatten(),
            }),
            hoh_core::kinds::ProducedEventKind::QuestionAnswerAccepted,
            None,
            json!({}),
        ),
        CommandBody::ApproveSpec(_) | CommandBody::ProposeSpecChange(_) => {
            let root = shared.root.clone();
            let hooks = Arc::clone(&shared.hooks);
            let files = super::begun::spawn_blocking(move || {
                // A test hook asks for a real JoinError (M3LE-02). The product hook returns false.
                if hooks.fail_spec_source_read() {
                    panic!("injected spec-source join failure");
                }
                super::spec::files(&root)
            })
            .await;
            let files = files.unwrap_or_else(|e| {
                // CR-036 / M4L1-002: map a join failure into SpecReadError::Unavailable so the store still decides
                // missing-run, stale-revision, replay and Reject before checking source files, as inputs.rs does.
                Err(hoh_core::persistence::SpecReadError::unavailable(
                    "specification read stopped",
                    e,
                ))
            });
            let (name, action) = match &command.body {
                CommandBody::ApproveSpec(approval) => (
                    "ApproveSpec",
                    hoh_core::persistence::SpecAction::Approve(approval.clone()),
                ),
                CommandBody::ProposeSpecChange(proposal) => {
                    // A successful command or its replay may finish the generated file's publication. An old replay
                    // whose current sources no longer have its digest never regenerates those new sources for it.
                    if let Ok(snapshot) = &files
                        && hoh_core::specindex::generate_index(&snapshot.sources)
                            .is_ok_and(|index| index.sha256() == proposal.spec_sha256)
                    {
                        regeneration = Some(snapshot.clone());
                    }
                    (
                        "ProposeSpecChange",
                        hoh_core::persistence::SpecAction::Propose(proposal.clone()),
                    )
                }
                _ => unreachable!("specification command matched above"),
            };
            (
                name,
                RunTarget::Specification(Box::new(hoh_core::persistence::SpecRequest {
                    origin,
                    action,
                    files,
                })),
                hoh_core::kinds::ProducedEventKind::SpecChanged,
                None,
                json!({}),
            )
        }
    };
    let target = if let RunTarget::Input(input) = target {
        let root = shared.root.clone();
        let files = if may_approve {
            super::begun::spawn_blocking(move || super::spec::files(&root))
                .await
                .unwrap_or_else(|e| {
                    Err(hoh_core::persistence::SpecReadError::unavailable(
                        "docs/spec",
                        e.to_string(),
                    ))
                })
        } else {
            Err(hoh_core::specindex::IndexError::at("docs/spec", 1, "not an approval input").into())
        };
        RunTarget::ObservedInput {
            input,
            origin,
            files: Box::new(files),
        }
    } else {
        target
    };
    // A new run's id is the host's (CR-003); every other control command names its run.
    let run_id = match (&command.body, &command.run_id) {
        (CommandBody::StartRun(_), None) => super::new_id(),
        (CommandBody::StartRun(_), Some(_)) => {
            return error(
                StatusCode::BAD_REQUEST,
                "BAD_REQUEST",
                "StartRun names no run_id: the host gives the new run its id",
                false,
                None,
            );
        }
        (_, Some(run_id)) => run_id.clone(),
        // A ConfigureTeam with no run is the project's.
        (CommandBody::ConfigureTeam(_), None) => String::new(),
        (_, None) => {
            return error(
                StatusCode::BAD_REQUEST,
                "BAD_REQUEST",
                format!("{name} needs a run_id"),
                false,
                None,
            );
        }
    };
    let Ok(expected_revision) = i64::try_from(command.expected_revision) else {
        return error(
            StatusCode::BAD_REQUEST,
            "BAD_REQUEST",
            "expected_revision is out of range",
            false,
            None,
        );
    };
    // The key is compared on the whole command in canonical form (keys sorted), so two kinds with the same payload
    // differ.
    let canonical = serde_json::to_vec(&value).unwrap_or_default();
    let payload_sha256: String = Sha256::digest(&canonical)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let event_id = super::new_id();
    let project_scoped = matches!(target, RunTarget::Team(_));
    let payload = command_event_payload(&command.command_id, &details);
    let submit = SubmitCommand {
        command_id: command.command_id.clone(),
        idempotency_key: command.idempotency_key.clone(),
        kind: name.to_owned(),
        run_id: run_id.clone(),
        expected_revision,
        payload: value.get("payload").cloned().unwrap_or_else(|| json!({})),
        payload_sha256,
        target,
        event: NewEvent {
            intent: Intent::Progress,
            project_id: shared.project_id.clone(),
            event_id: event_id.clone(),
            run_id: (!run_id.is_empty() && !project_scoped).then(|| run_id.clone()),
            kind: event_kind,
            payload,
        },
        outbox: control.map(|control| NewOutbox {
            message_id: super::new_id(),
            event: 0,
            run_id: Some(run_id.clone()),
            recipient_role: "commander".to_owned(),
            role_epoch: 1,
            payload: json!({
                "notice": "runtime",
                "kind": "run.control",
                "control": control,
                "run_id": run_id,
                "command_id": command.command_id,
                "event_id": event_id,
                "reason": details.get("reason"),
            }),
        }),
    };
    let run_id = &run_id;
    match shared.store.submit_command(submit).await {
        Ok(CommandOutcome::Accepted { result_json, .. }) => {
            shared.hooks.after_commit();
            publish_spec(&shared, regeneration, result_json, false).await
        }
        Ok(CommandOutcome::Replayed { result_json }) => {
            publish_spec(&shared, regeneration, result_json, true).await
        }
        // A team command's revision is the team's (M2T07R-04).
        Err(PersistError::KeyReuse(key)) if name == "ConfigureTeam" => error(
            StatusCode::CONFLICT,
            "KEY_REUSE",
            format!("idempotency key {key} was accepted with another payload"),
            false,
            team_revision(&shared).await,
        ),
        Err(e) => store_error(&shared, run_id, e).await,
    }
}

/// The payload of an accepted command's event: its `command_id` and the command's `details`.
pub fn command_event_payload(command_id: &str, details: &Value) -> Value {
    let mut payload = json!({ "command_id": command_id });
    if let (Some(all), Some(more)) = (payload.as_object_mut(), details.as_object()) {
        all.extend(more.clone());
    }
    payload
}

/// The details of a StartRun's `run.created` (see [`command_event_payload`]).
pub fn start_run_details(goal: &str, mode: &str, interactive: bool) -> Value {
    json!({"goal": goal, "mode": mode, "interactive": interactive})
}

async fn publish_spec(
    shared: &Arc<Shared>,
    snapshot: Option<hoh_core::persistence::SpecFiles>,
    result_json: String,
    replayed: bool,
) -> Response {
    if let Some(snapshot) = snapshot {
        let root = shared.root.clone();
        let result =
            super::begun::spawn_blocking(move || super::spec::publish(&root, &snapshot)).await;
        let failure = match result {
            Ok(Ok(())) => None,
            Ok(Err(error)) => Some(error),
            Err(error) => Some(error.to_string()),
        };
        if let Some(failure) = failure {
            return error(
                StatusCode::SERVICE_UNAVAILABLE,
                "UNPROCESSABLE",
                format!(
                    "proposal accepted; index publication failed: {failure}; retry the identical command"
                ),
                true,
                None,
            );
        }
    }
    accepted(result_json, replayed)
}

/// 202 with the stored result bytes; a replay says so.
fn accepted(result_json: String, replayed: bool) -> Response {
    let mut response = Response::builder()
        .status(StatusCode::ACCEPTED)
        .header(header::CONTENT_TYPE, "application/json");
    if replayed {
        response = response.header("idempotent-replayed", "true");
    }
    response
        .body(Body::from(result_json))
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

#[derive(serde::Deserialize)]
struct RunsQuery {
    limit: Option<usize>,
    cursor: Option<String>,
    state: Option<String>,
}

/// `GET /v1/runs` (openapi `listRuns`; docs/adr/ADR-021.md decision 6): a page of the project's runs, newest first,
/// each with its label and its goal, and a COMPLETED run's candidate accepted last as `accepted` (null for none; no
/// such key for a run in any other state), whose commit the Workspace shows as the project's baseline
/// (docs/adr/ADR-031.md decision 13); `cursor` is opaque. A query that cannot be read names no page: 404, within
/// openapi's codes.
async fn list_runs(
    State(shared): State<Arc<Shared>>,
    query: Result<Query<RunsQuery>, axum::extract::rejection::QueryRejection>,
) -> Response {
    let unreadable = || {
        error(
            StatusCode::NOT_FOUND,
            "BAD_REQUEST",
            "limit must be 1 to 500, cursor one this host gave, state text",
            false,
            None,
        )
    };
    let Ok(Query(query)) = query else {
        return unreadable();
    };
    let limit = query.limit.unwrap_or(100);
    let before = match query.cursor.as_deref().map(str::parse::<i64>) {
        None => None,
        Some(Ok(before)) if before > 0 => Some(before),
        Some(_) => return unreadable(),
    };
    if !(1..=500).contains(&limit) {
        return unreadable();
    }
    let state = query.state;
    match read(&shared, move |reader| reader.list_runs(state.as_deref(), limit, before)).await {
        Ok(hoh_core::persistence::RunsPage {
            runs,
            next,
            watermark,
        }) => (
            StatusCode::OK,
            axum::Json(json!({
                "items": runs.iter().map(|listed| {
                    let run = &listed.run;
                    let mut item = json!({
                        "run_id": run.run_id,
                        "state": run.state,
                        "label": serde_json::from_value::<RunState>(json!(run.state))
                            .map_or_else(|_| run.state.clone(), |s| hoh_core::lifecycle::label(s).to_owned()),
                        "mode": run.mode,
                        "revision": run.revision,
                        "resume_state": run.resume_state,
                        "blocked_reason": run.blocked_reason,
                        "created_at": listed.created_at,
                        "goal": listed.goal,
                    });
                    if let Some(accepted) = &listed.accepted {
                        item["accepted"] = accepted.as_ref().map_or(Value::Null, |c| json!({
                            "candidate_id": c.candidate_id,
                            "git_commit": c.git_commit,
                            "seq": c.seq,
                        }));
                    }
                    item
                }).collect::<Vec<_>>(),
                "next_cursor": next.map(|n| n.to_string()),
                "watermark": watermark,
            })),
        )
            .into_response(),
        Err(e) => store_error(&shared, "", e).await,
    }
}

#[derive(serde::Deserialize)]
struct TeamQuery {
    limit: Option<usize>,
    cursor: Option<String>,
}

/// `GET /v1/runs/{run_id}/team` (openapi `listTeam`): a page of the run's role bindings in the role order, with the
/// watermark they were read at (docs/adr/ADR-022.md decision 18): at most `limit` (1 to 500, 100 by default) after
/// the role named by `cursor`; a query that cannot be read names no page, 404 as for `GET /v1/runs` (M2T07R-06).
async fn list_team(
    State(shared): State<Arc<Shared>>,
    run_id: Result<UrlPath<String>, axum::extract::rejection::PathRejection>,
    query: Result<Query<TeamQuery>, axum::extract::rejection::QueryRejection>,
) -> Response {
    let unreadable = || {
        error(
            StatusCode::NOT_FOUND,
            "BAD_REQUEST",
            "limit must be 1 to 500, cursor a role of this team",
            false,
            None,
        )
    };
    let Ok(Query(query)) = query else {
        return unreadable();
    };
    let limit = query.limit.unwrap_or(100);
    if !(1..=500).contains(&limit) {
        return unreadable();
    }
    let Ok(UrlPath(run_id)) = run_id else {
        return error(
            StatusCode::NOT_FOUND,
            "RUN_NOT_FOUND",
            "no run has that id",
            false,
            None,
        );
    };
    let wanted = run_id.clone();
    match read(&shared, move |reader| reader.run_view(&wanted)).await {
        Ok(Some((_, team, watermark))) => {
            let from = match &query.cursor {
                None => 0,
                Some(cursor) => match team.members.iter().position(|m| &m.role == cursor) {
                    Some(at) => at + 1,
                    None => return unreadable(),
                },
            };
            let page: Vec<_> = team.members.iter().skip(from).take(limit).collect();
            let next = (from + page.len() < team.members.len())
                .then(|| page.last().map(|m| m.role.clone()))
                .flatten();
            (
                StatusCode::OK,
                axum::Json(json!({
                    "items": page,
                    "next_cursor": next,
                    "watermark": watermark,
                })),
            )
                .into_response()
        }
        Ok(None) => error(
            StatusCode::NOT_FOUND,
            "RUN_NOT_FOUND",
            format!("run {run_id} does not exist"),
            false,
            None,
        ),
        Err(e) => store_error(&shared, &run_id, e).await,
    }
}

/// The answer to a page query that names no page (openapi has no 400 for these lists: 404, as `GET /v1/runs`).
fn unreadable_page() -> Response {
    error(
        StatusCode::NOT_FOUND,
        "BAD_REQUEST",
        "limit must be 1 to 500, cursor one this host gave",
        false,
        None,
    )
}

/// The answer for a run that does not exist.
pub(super) fn no_run(run_id: &str) -> Response {
    error(
        StatusCode::NOT_FOUND,
        "RUN_NOT_FOUND",
        format!("run {run_id} does not exist"),
        false,
        None,
    )
}

/// The acceptance cursor's third part, as this host writes it: 20 digits, ':', a non-empty AC id (M3B-53).
fn canonical_revision_order(order: &str) -> bool {
    let Some((revision, ac)) = order.split_once(':') else {
        return false;
    };
    revision.len() == 20 && revision.bytes().all(|b| b.is_ascii_digit()) && !ac.is_empty()
}

/// `GET /v1/runs/{run_id}/acceptance` (openapi `listAcceptance`; docs/adr/ADR-029.md decision 5): a page of the run's
/// acceptance projection, each AC in its scope on each of its candidates, the latest candidate first, with the
/// watermark it was read at; at most `limit` (1 to 500, 100 by default) after the opaque `cursor`. A query that cannot
/// be read names no page: 404, as for `GET /v1/runs`.
async fn list_acceptance(
    State(shared): State<Arc<Shared>>,
    run_id: Result<UrlPath<String>, axum::extract::rejection::PathRejection>,
    query: Result<Query<TeamQuery>, axum::extract::rejection::QueryRejection>,
) -> Response {
    let Ok(Query(query)) = query else {
        return unreadable_page();
    };
    let limit = query.limit.unwrap_or(100);
    if !(1..=500).contains(&limit) {
        return unreadable_page();
    }
    // The opaque cursor is the freeze seq, candidate row and revision/AC order (ADR-033).
    // Unobserved current criteria use the reserved (i64::MAX, 0) position before candidate history.
    let after = match query.cursor.as_deref().map(|c| {
        let mut parts = c.splitn(3, ':');
        (parts.next(), parts.next(), parts.next())
    }) {
        None => None,
        Some((Some(seq), Some(row), Some(ac))) => match (seq.parse::<i64>(), row.parse::<i64>()) {
            (Ok(seq), Ok(row)) if seq >= 0 && row >= 0 && canonical_revision_order(ac) => {
                Some((seq, row, ac.to_owned()))
            }
            _ => return unreadable_page(),
        },
        Some(_) => return unreadable_page(),
    };
    let Ok(UrlPath(run_id)) = run_id else {
        return error(
            StatusCode::NOT_FOUND,
            "RUN_NOT_FOUND",
            "no run has that id",
            false,
            None,
        );
    };
    let wanted = run_id.clone();
    match read(&shared, move |reader| {
        reader.acceptance_page(&wanted, limit, after)
    })
    .await
    {
        Ok(Some(page)) => (
            StatusCode::OK,
            axum::Json(json!({
                "items": page.items,
                "next_cursor": page.next.map(|(seq, row, ac)| format!("{seq}:{row}:{ac}")),
                "watermark": page.watermark,
            })),
        )
            .into_response(),
        Ok(None) => no_run(&run_id),
        Err(e) => store_error(&shared, &run_id, e).await,
    }
}

/// `GET /v1/runs/{run_id}/issues` (openapi `listIssues`; docs/adr/ADR-029.md decisions 5 and 10): a page of the run's
/// Issues, newest first, each state evaluated by the state function now, with the watermark it was read at; at most
/// `limit` (1 to 500, 100 by default) older than the opaque `cursor`. A query that cannot be read names no page: 404.
async fn list_issues(
    State(shared): State<Arc<Shared>>,
    run_id: Result<UrlPath<String>, axum::extract::rejection::PathRejection>,
    query: Result<Query<TeamQuery>, axum::extract::rejection::QueryRejection>,
) -> Response {
    let Ok(Query(query)) = query else {
        return unreadable_page();
    };
    let limit = query.limit.unwrap_or(100);
    if !(1..=500).contains(&limit) {
        return unreadable_page();
    }
    let before = match query.cursor.as_deref().map(str::parse::<i64>) {
        None => None,
        Some(Ok(before)) if before > 0 => Some(before),
        Some(_) => return unreadable_page(),
    };
    let Ok(UrlPath(run_id)) = run_id else {
        return error(
            StatusCode::NOT_FOUND,
            "RUN_NOT_FOUND",
            "no run has that id",
            false,
            None,
        );
    };
    let wanted = run_id.clone();
    match read(&shared, move |reader| {
        reader.issues_page(&wanted, limit, before)
    })
    .await
    {
        Ok(Some(page)) => (
            StatusCode::OK,
            axum::Json(json!({
                "items": page.items,
                "next_cursor": page.next.map(|n| n.to_string()),
                "watermark": page.watermark,
            })),
        )
            .into_response(),
        Ok(None) => no_run(&run_id),
        Err(e) => store_error(&shared, &run_id, e).await,
    }
}

/// `GET /v1/runs/{run_id}/tasks` (openapi `listTasks`; docs/adr/ADR-039.md decision 2): a page of the run's tasks by
/// creation order, each with its requirements, dependencies, lease and consultation bounds (ADR-037), with the watermark
/// it was read at; at most
/// `limit` (1 to 500, 100 by default) after the opaque `cursor`. A query that cannot be read names no page: 404.
async fn list_tasks(
    State(shared): State<Arc<Shared>>,
    run_id: Result<UrlPath<String>, axum::extract::rejection::PathRejection>,
    query: Result<Query<TeamQuery>, axum::extract::rejection::QueryRejection>,
) -> Response {
    let Ok(Query(query)) = query else {
        return unreadable_page();
    };
    let limit = query.limit.unwrap_or(100);
    if !(1..=500).contains(&limit) {
        return unreadable_page();
    }
    // The opaque cursor is the last item's created_seq and task id.
    let after = match query.cursor.as_deref().map(|c| c.split_once(':')) {
        None => None,
        Some(Some((seq, task))) => match seq.parse::<i64>() {
            Ok(seq) if !task.is_empty() => Some((seq, task.to_owned())),
            _ => return unreadable_page(),
        },
        Some(None) => return unreadable_page(),
    };
    let Ok(UrlPath(run_id)) = run_id else {
        return error(
            StatusCode::NOT_FOUND,
            "RUN_NOT_FOUND",
            "no run has that id",
            false,
            None,
        );
    };
    let wanted = run_id.clone();
    match read(&shared, move |reader| {
        reader.tasks_page(&wanted, limit, after)
    })
    .await
    {
        Ok(Some(page)) => (
            StatusCode::OK,
            axum::Json(json!({
                "items": page.items,
                "next_cursor": page.next.map(|(seq, task)| format!("{seq}:{task}")),
                "watermark": page.watermark,
            })),
        )
            .into_response(),
        Ok(None) => no_run(&run_id),
        Err(e) => store_error(&shared, &run_id, e).await,
    }
}

#[cfg(debug_assertions)]
tokio::task_local! {
    /// Debug builds only (DCF35-INT-1, CR-047): the Run whose getRun this request serves. [`read`] records every read
    /// the request makes in that Run's statement trace while a test observes it, one trace per read.
    static GET_RUN_TRACED: String;
}

/// `GET /v1/runs/{run_id}` (openapi `getRun`): the run with the watermark it was read at.
async fn get_run(
    State(port): State<GetRunPort>,
    run_id: Result<UrlPath<String>, axum::extract::rejection::PathRejection>,
) -> Response {
    // A run id that is not text names no run (openapi getRun answers 404, M2T12R-03).
    let Ok(UrlPath(run_id)) = run_id else {
        return error(
            StatusCode::NOT_FOUND,
            "RUN_NOT_FOUND",
            "no run has that id",
            false,
            None,
        );
    };
    #[cfg(debug_assertions)]
    let traced = run_id.clone();
    let answer = get_run_answer(port, run_id);
    #[cfg(debug_assertions)]
    let answer = GET_RUN_TRACED.scope(traced, answer);
    answer.await
}

/// getRun's answer for run `run_id`.
async fn get_run_answer(port: GetRunPort, run_id: String) -> Response {
    match port.projection(run_id.clone()).await {
        GetRunRead::Found {
            projection,
            proof_held,
        } => render_get_run(projection, proof_held),
        GetRunRead::Missing => error(
            StatusCode::NOT_FOUND,
            "RUN_NOT_FOUND",
            format!("run {run_id} does not exist"),
            false,
            None,
        ),
        GetRunRead::Refused(response) => response,
    }
}

/// Render the projection using only its data and the host's in-memory proof observation.
fn render_get_run(projection: Box<RunProjection>, proof_held: Value) -> Response {
    let (
        run,
        team,
        acceptance,
        result,
        watermark,
        questions,
        degraded,
        active_attempts,
        open_questions,
        readiness,
        trace,
        regression,
        ui,
        _,
        progress,
        activity,
        status,
        mode_pending,
    ) = *projection;
    let mut active_roles: Vec<_> = active_attempts.iter().map(|a| &a.role).collect();
    active_roles.dedup();
    let label = serde_json::from_value::<RunState>(json!(run.state)).map_or_else(
        |_| run.state.clone(),
        |s| hoh_core::lifecycle::label(s).to_owned(),
    );
    // The run's result as of the watermark, what `hoh attach --output json` prints (docs/adr/ADR-031.md
    // decision 12): the fields of its run.result, exit_code null while it ends no client, with its label and
    // revision.
    let mut shown = json!(result);
    shown["label"] = json!(label);
    shown["revision"] = json!(run.revision);
    (
    StatusCode::OK,
    axum::Json(json!({
        "run_id": run.run_id,
        "state": run.state,
        "revision": run.revision,
        "watermark": watermark,
        "projection": {
            "mode": run.mode,
            // The change of mode that waits for its safe point: {to, seq} or null, always there
            // (docs/adr/ADR-036.md; a free object, no CR).
            "mode_pending": mode_pending,
            // The latest candidate's acceptance summary (docs/adr/ADR-029.md decision 5).
            "acceptance": {
                "candidate_id": acceptance.candidate.as_ref().map(|c| c.candidate_id.clone()),
                "candidate_state": acceptance.candidate.as_ref().map(|c| c.state.clone()),
                "spec_revision": acceptance.spec_revision,
                "accepted": acceptance.accepted,
                "passing": acceptance.passing,
                "total": acceptance.total,
            },
            // docs/adr/ADR-022.md decision 18.
            "team": team.members,
            "team_revision": team.team_revision,
            "active_roles": active_roles,
            // Which attempts these are, by the same read (a free object, no CR).
            "active_attempts": active_attempts,
            "resume_state": run.resume_state,
            "blocked_reason": run.blocked_reason,
            // CANCEL_REQUESTED is shown as CANCELLING (REQ-043 behaviour 3, ADR-021 decision 8h).
            "label": label,
            "result": shown,
            // Its open questions, what a client lists on exit 3 and the TUI shows (docs/adr/ADR-031.md
            // decision 6).
            "questions": questions.iter().map(hoh_core::persistence::questions::Question::json)
                .collect::<Vec<_>>(),
            // Its specification revision's open questions with their blocking mark (REQ-031 behaviour 6):
            // not answerable questions, so apart from `questions` (docs/adr/ADR-035.md decision 1).
            "open_questions": open_questions.iter().map(hoh_core::persistence::SpecQuestion::json)
                .collect::<Vec<_>>(),
            // Its readiness now under its revision (REQ-031 behaviour 1; null without a specification).
            "readiness": readiness.as_ref().map(|r| json!({
                "state": if r.is_ready() { "READY" } else { "NOT_READY" },
                "reasons": r.reasons().iter().map(hoh_core::readiness::Reason::json).collect::<Vec<_>>(),
            })),
            // Its attempts tracked by the degraded /proc scan, with why (docs/adr/ADR-021.md decision 8d,
            // M2T06R-560; a free object, no CR).
            "degraded_tracking": degraded.iter()
                .map(|d| json!({"attempt_id": d.attempt_id, "reason": d.reason}))
                .collect::<Vec<_>>(),
            // What holds its attempts' termination proofs now (docs/adr/ADR-021.md decision 8d, DC-FLAKE35
            // option 3; a free object, no CR): [{attempt_id, since, observed_at, holders, more}].
            "proof_held": proof_held,
            // Its requirement trace (REQ-032; docs/adr/ADR-039.md decision 2; a free object, no CR).
            "trace": trace,
            // Its latest candidate's regression judgement against its baseline (REQ-028; docs/adr/ADR-039.md
            // decision 8; a free object).
            "regression": regression,
            // Same-watermark UI projection (CR-028 §2/C3, CR-044 CR044-104).
            "ui": ui,
            // Requirement progress (CR-028 §3, AC-014-02). `complete` is not a field of this object.
            "progress": progress,
            // Classified activity and usage (CR-028 §3 item 6, AC-014-04). Sibling of the
            // closed ui and progress objects. `last_activity` inside ui stays the raw fact.
            "activity": activity,
            // Statusline and status-page same-H facts (CR-028 §3, AC-014-01, AC-014-03, AC-011-04).
            "status": status,
        },
    })),
)
    .into_response()
}

#[derive(serde::Deserialize)]
struct EventsQuery {
    after: Option<i64>,
    run_id: Option<String>,
    kinds: Option<String>,
}

/// The protocol `Event` of a stored one: its attempt is its payload's `attempt_id` when that is a string, else none
/// (docs/adr/ADR-031.md decision 10).
fn event_json(event: &EventRow) -> Value {
    sse_event_json(event)
}

/// One pre-serialized SSE event awaiting emission.
struct QueuedSse {
    seq: i64,
    data: String,
    frame_bytes: usize,
}

impl QueuedSse {
    fn from_row(event: &EventRow) -> Self {
        let data = event_json(event).to_string();
        let seq_len = event.seq.to_string().len();
        let frame_bytes = "id: ".len() + seq_len + "\ndata: ".len() + data.len() + "\n\n".len();
        Self {
            seq: event.seq,
            data,
            frame_bytes,
        }
    }
}

/// Per-stream atomic SSE gauges logged once at stream end (CR-028 Q8; `/healthz` unchanged).
struct StreamGauges {
    shared: Arc<Shared>,
    max_pending_items: std::sync::atomic::AtomicUsize,
    max_pending_bytes: std::sync::atomic::AtomicUsize,
    events_sent: std::sync::atomic::AtomicUsize,
    oversized_events: std::sync::atomic::AtomicUsize,
}

impl StreamGauges {
    fn new(shared: Arc<Shared>) -> Self {
        Self {
            shared,
            max_pending_items: std::sync::atomic::AtomicUsize::new(0),
            max_pending_bytes: std::sync::atomic::AtomicUsize::new(0),
            events_sent: std::sync::atomic::AtomicUsize::new(0),
            oversized_events: std::sync::atomic::AtomicUsize::new(0),
        }
    }

    fn record_pending(&self, items: usize, bytes: usize) {
        use std::sync::atomic::Ordering;
        self.max_pending_items.fetch_max(items, Ordering::Relaxed);
        self.max_pending_bytes.fetch_max(bytes, Ordering::Relaxed);
    }

    fn record_sent(&self, frame_bytes: usize) {
        use std::sync::atomic::Ordering;
        self.events_sent.fetch_add(1, Ordering::Relaxed);
        if frame_bytes > MAX_SSE_BYTES {
            self.oversized_events.fetch_add(1, Ordering::Relaxed);
        }
    }
}

impl Drop for StreamGauges {
    fn drop(&mut self) {
        use std::sync::atomic::Ordering;
        let items = self.max_pending_items.load(Ordering::Relaxed);
        let bytes = self.max_pending_bytes.load(Ordering::Relaxed);
        let sent = self.events_sent.load(Ordering::Relaxed);
        let oversized = self.oversized_events.load(Ordering::Relaxed);
        self.shared
            .sse_stats
            .max_pending_items
            .fetch_max(items, Ordering::SeqCst);
        self.shared
            .sse_stats
            .max_pending_bytes
            .fetch_max(bytes, Ordering::SeqCst);
        self.shared
            .sse_stats
            .total_events_sent
            .fetch_add(sent, Ordering::SeqCst);
        self.shared
            .sse_stats
            .total_oversized_events
            .fetch_add(oversized, Ordering::SeqCst);
        self.shared
            .sse_stats
            .streams_ended
            .fetch_add(1, Ordering::SeqCst);
        log(&format!(
            "sse.stream_ended max_pending_items={items} max_pending_bytes={bytes} events_sent={sent} oversized_events={oversized}"
        ));
    }
}

/// `GET /v1/events` (openapi `streamEvents`): the high watermark H is taken first, then (after, H] is replayed from
/// the database in byte-bounded batches (<= 500 items, <= 1 MiB, always >= 1 row) and every later commit is read from
/// it as the watermark moves, so a client sees each committed event once, in seq order, and nothing that did not commit.
async fn stream_events(
    State(shared): State<Arc<Shared>>,
    query: Result<Query<EventsQuery>, axum::extract::rejection::QueryRejection>,
    headers: HeaderMap,
) -> Response {
    // A cursor or filter that cannot be read is answered within openapi's codes for streamEvents: 409 (M2T12R-03).
    let Ok(Query(query)) = query else {
        return error(
            StatusCode::CONFLICT,
            "CONFLICT",
            "after must be a non-negative event seq; run_id and kinds must be text",
            false,
            None,
        );
    };
    // A Last-Event-ID that is not ASCII text is unreadable, not absent (M2T12R-62).
    let last_id = headers.get("last-event-id").map(|v| {
        v.to_str()
            .map_err(|_| ())
            .and_then(|v| v.trim().parse::<i64>().map_err(|_| ()))
    });
    let after = match (query.after, last_id) {
        (_, Some(Err(_))) => {
            return error(
                StatusCode::CONFLICT,
                "CONFLICT",
                "Last-Event-ID is not an event seq",
                false,
                None,
            );
        }
        (Some(a), Some(Ok(b))) if a != b => {
            return error(
                StatusCode::CONFLICT,
                "CONFLICT",
                format!("after={a} and Last-Event-ID={b} disagree"),
                false,
                None,
            );
        }
        (Some(a), _) => a,
        (None, Some(Ok(b))) => b,
        (None, None) => 0,
    };
    if after < 0 {
        return error(
            StatusCode::CONFLICT,
            "CONFLICT",
            "after must be a non-negative event seq",
            false,
            None,
        );
    }
    let kinds: Option<Vec<String>> = query
        .kinds
        .map(|k| k.split(',').map(|s| s.trim().to_owned()).collect());
    let mut watermark = shared.store.watermark();
    let high = *watermark.borrow_and_update();
    let state = Stream_ {
        stop: shared.stop.clone(),
        _subscribed: Subscribed::new(shared.clone()),
        gauges: StreamGauges::new(shared.clone()),
        shared,
        watermark,
        cursor: after,
        target: high,
        high,
        pending: std::collections::VecDeque::new(),
        pending_bytes: 0,
        in_flight_items: 0,
        in_flight_bytes: 0,
        run_id: query.run_id,
        kinds,
        replayed: false,
    };
    Sse::new(events(state))
        .keep_alive(KeepAlive::default())
        .into_response()
}

/// Where one SSE stream stands.
struct Stream_ {
    shared: Arc<Shared>,
    /// Counts the stream while it is open.
    _subscribed: Subscribed,
    /// Per-stream gauges logged once on drop (Q8).
    gauges: StreamGauges,
    /// The host's stop: the stream ends with it.
    stop: tokio::sync::watch::Receiver<bool>,
    watermark: tokio::sync::watch::Receiver<i64>,
    /// The last seq read from the database.
    cursor: i64,
    /// The seq to read up to before waiting for the next commit.
    target: i64,
    /// The project's high-watermark when the stream opened: the H of `: upto H`, also when the
    /// client's cursor is beyond it and nothing is replayed (M4T02S4-301).
    high: i64,
    pending: std::collections::VecDeque<QueuedSse>,
    pending_bytes: usize,
    /// Accounting for the single yielded item currently in flight to the HTTP writer.
    in_flight_items: usize,
    in_flight_bytes: usize,
    run_id: Option<String>,
    kinds: Option<Vec<String>>,
    /// The `: upto H` comment for the replay has been sent (ADR-041 S4, decision 31).
    replayed: bool,
}

fn events(state: Stream_) -> impl Stream<Item = Result<SseEvent, Infallible>> {
    stream::unfold(state, |mut s| async move {
        // The previously yielded item has now been consumed by the response writer.
        s.in_flight_items = 0;
        s.in_flight_bytes = 0;
        loop {
            // Every step looks at the stop, so a stream that is replaying ends with it too (M2T12R-98).
            if *s.stop.borrow() {
                return None;
            }
            if let Some(item) = s.pending.pop_front() {
                s.pending_bytes = s.pending_bytes.saturating_sub(item.frame_bytes);
                s.in_flight_items = 1;
                s.in_flight_bytes = item.frame_bytes;
                s.gauges.record_pending(
                    s.pending.len() + s.in_flight_items,
                    s.pending_bytes + s.in_flight_bytes,
                );
                s.gauges.record_sent(item.frame_bytes);
                let sse = SseEvent::default().id(item.seq.to_string()).data(item.data);
                return Some((Ok(sse), s));
            }
            if s.cursor < s.target {
                let (after, upto) = (s.cursor, s.target);
                let page = read(&s.shared, move |reader| {
                    reader.events_after_bounded(after, PAGE, MAX_SSE_BYTES)
                })
                .await;
                match page {
                    Ok(rows) if !rows.is_empty() => {
                        let mut saw_past_upto = false;
                        let mut any_upto = false;
                        for row in rows {
                            if row.seq > upto {
                                saw_past_upto = true;
                                break;
                            }
                            any_upto = true;
                            s.cursor = row.seq;
                            let wanted = s
                                .run_id
                                .as_ref()
                                .is_none_or(|id| row.run_id.as_ref() == Some(id))
                                && s.kinds.as_ref().is_none_or(|k| k.contains(&row.kind));
                            if wanted {
                                let queued = QueuedSse::from_row(&row);
                                s.pending_bytes =
                                    s.pending_bytes.saturating_add(queued.frame_bytes);
                                s.pending.push_back(queued);
                            }
                        }
                        if saw_past_upto || !any_upto {
                            s.cursor = upto;
                        }
                        s.gauges.record_pending(
                            s.pending.len() + s.in_flight_items,
                            s.pending_bytes + s.in_flight_bytes,
                        );
                    }
                    // The watermark said there is more; an empty or failed read ends the stream, the client resumes.
                    _ => return None,
                }
                continue;
            }
            // The replay (after, H] is complete. One SSE comment names H, so a filtered
            // stream can say it has delivered everything of its run up to H. Comments carry
            // no id and no data; event consumers skip them (ADR-041 S4, decision 31). H is
            // the high-watermark this connection captured, never the client's cursor, which
            // may be beyond it (M4T02S4-301).
            if !s.replayed {
                s.replayed = true;
                let upto = SseEvent::default().comment(format!("upto {}", s.high));
                return Some((Ok(upto), s));
            }
            if *s.stop.borrow() {
                return None;
            }
            tokio::select! {
                changed = s.watermark.changed() => {
                    if changed.is_err() {
                        return None;
                    }
                }
                _ = stopped(s.stop.clone()) => return None,
            }
            s.target = *s.watermark.borrow_and_update();
        }
    })
}
