//! Typed read query handlers: `/v1/timeline`, `/v1/runs/{run_id}/timeline`,
//! `/v1/runs/{run_id}/evidence`, `/v1/runs/{run_id}/inputs` (CR-028 §2, C3) and committed Event pages (CR-062).

use super::http::{Shared, error, no_run, read, store_error};
use axum::extract::{Path as UrlPath, RawQuery, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use hoh_core::kinds::Layer;
use hoh_core::persistence::{EventFilter, QueryError, TimelineFilter};
use serde_json::json;
use std::collections::HashMap;
use std::sync::Arc;

/// The first offending pair of a query string in URL order (M4LOW4-001/007), named by its key; a key that is not
/// valid percent-encoded UTF-8 is named by its raw text.
#[derive(Debug)]
pub(super) enum QueryParamError {
    Malformed(String),
    Unknown(String),
    Duplicate(String),
}

impl QueryParamError {
    /// The offending parameter, for `details.param`.
    pub(super) fn param(&self) -> &str {
        match self {
            Self::Malformed(key) | Self::Unknown(key) | Self::Duplicate(key) => key,
        }
    }

    pub(super) fn message(&self) -> String {
        match self {
            Self::Malformed(key) => {
                format!("query parameter `{key}` is not valid percent-encoded UTF-8")
            }
            Self::Unknown(key) => format!("unknown query parameter `{key}`"),
            Self::Duplicate(key) => format!("query parameter `{key}` is repeated"),
        }
    }

    /// `details.param` on the timeline, evidence and inputs routes: an unknown key is still named `query` there, as
    /// before; only `searchArtifact` names the unknown key itself (M4T03S5-206).
    fn route_param(&self) -> &str {
        match self {
            Self::Unknown(_) => "query",
            other => other.param(),
        }
    }
}

/// Parse a raw URL query string into `key -> value` pairs in one pass in URL order: the first pair whose key or
/// value is not valid percent-encoded UTF-8, whose key is not `known`, or whose key repeats an earlier one is the
/// error, so the parameter reported never depends on a map's iteration order (M4LOW4-001).
pub(super) fn parse_raw_query(
    raw: Option<&str>,
    known: impl Fn(&str) -> bool,
) -> Result<HashMap<String, String>, QueryParamError> {
    let mut map = HashMap::new();
    for pair in raw.unwrap_or("").split('&').filter(|p| !p.is_empty()) {
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        let key = percent_decode(k).ok_or_else(|| QueryParamError::Malformed(k.to_owned()))?;
        let Some(val) = percent_decode(v) else {
            return Err(QueryParamError::Malformed(key));
        };
        if !known(&key) {
            return Err(QueryParamError::Unknown(key));
        }
        if map.contains_key(&key) {
            return Err(QueryParamError::Duplicate(key));
        }
        map.insert(key, val);
    }
    Ok(map)
}

fn percent_decode(input: &str) -> Option<String> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b'%' => {
                if i + 2 >= bytes.len() {
                    return None;
                }
                let hi = hex_val(bytes[i + 1])?;
                let lo = hex_val(bytes[i + 2])?;
                out.push((hi << 4) | lo);
                i += 3;
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8(out).ok()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

pub(super) fn invalid_query(new_route: bool, param: &str, message: impl Into<String>) -> Response {
    if new_route {
        (
            StatusCode::BAD_REQUEST,
            axum::Json(json!({
                "code": "QUERY_INVALID",
                "message": message.into(),
                "retryable": false,
                "current_revision": null,
                "details": { "param": param },
            })),
        )
            .into_response()
    } else {
        error(
            StatusCode::NOT_FOUND,
            "BAD_REQUEST",
            message.into(),
            false,
            None,
        )
    }
}

/// The 410 CURSOR_EXPIRED body of the page routes: top-level `snapshot_watermark`, the shape OpenAPI gives every 410
/// (`streamEvents` too, which v1 does not produce: events are never deleted).
pub fn cursor_expired_body(snapshot_watermark: i64, message: &str) -> serde_json::Value {
    json!({
        "code": "CURSOR_EXPIRED",
        "message": message,
        "snapshot_watermark": snapshot_watermark,
    })
}

async fn query_error(
    shared: &Arc<Shared>,
    run_id: &str,
    new_route: bool,
    err: QueryError,
) -> Response {
    match err {
        QueryError::Invalid { param, message } => invalid_query(new_route, param, message),
        QueryError::RunNotFound(id) => no_run(&id),
        QueryError::CursorExpired {
            snapshot_watermark,
            message,
        } => (
            StatusCode::GONE,
            axum::Json(cursor_expired_body(snapshot_watermark, &message)),
        )
            .into_response(),
        QueryError::IndexRebuilding => (
            StatusCode::SERVICE_UNAVAILABLE,
            axum::Json(json!({
                "code": "DB_BUSY",
                "message": "ui index is rebuilding; retry shortly",
                "retryable": true,
                "current_revision": null,
                "details": { "reason": "index_rebuilding" },
            })),
        )
            .into_response(),
        QueryError::Store(e) => store_error(shared, run_id, e).await,
    }
}

fn parse_limit(
    params: &HashMap<String, String>,
    default: usize,
    max: usize,
) -> Result<usize, (&'static str, String)> {
    let Some(raw) = params.get("limit") else {
        return Ok(default);
    };
    let n = raw.parse::<usize>().map_err(|_| {
        (
            "limit",
            format!("limit must be an integer between 1 and {max}"),
        )
    })?;
    if !(1..=max).contains(&n) {
        return Err(("limit", format!("limit must be between 1 and {max}")));
    }
    Ok(n)
}

fn parse_nonneg_i64(
    params: &HashMap<String, String>,
    key: &'static str,
) -> Result<Option<i64>, (&'static str, String)> {
    let Some(raw) = params.get(key) else {
        return Ok(None);
    };
    let n = raw
        .parse::<i64>()
        .map_err(|_| (key, format!("{key} must be a non-negative integer")))?;
    if n < 0 {
        return Err((key, format!("{key} must be a non-negative integer")));
    }
    Ok(Some(n))
}

fn parse_nonempty(
    params: &HashMap<String, String>,
    key: &'static str,
) -> Result<Option<String>, (&'static str, String)> {
    let Some(raw) = params.get(key) else {
        return Ok(None);
    };
    if raw.is_empty() {
        return Err((key, format!("{key} must not be empty")));
    }
    Ok(Some(raw.clone()))
}

fn parse_descending(params: &HashMap<String, String>) -> Result<bool, (&'static str, String)> {
    match params.get("order").map(String::as_str) {
        None | Some("asc") => Ok(false),
        Some("desc") => Ok(true),
        _ => Err(("order", "order must be asc or desc".to_owned())),
    }
}

/// The timeline routes' query parameters; `run_id` only on `/v1/timeline`.
fn timeline_param_known(key: &str, allow_run_id: bool) -> bool {
    const ALLOWED: &[&str] = &[
        "limit",
        "cursor",
        "level",
        "iteration_id",
        "role",
        "role_epoch",
        "attempt_id",
        "session_id",
        "after_seq",
        "before_seq",
        "order",
        "watermark",
        "run_id",
    ];
    ALLOWED.contains(&key) && (key != "run_id" || allow_run_id)
}

fn parse_timeline_filter(
    params: &HashMap<String, String>,
    allow_run_id: bool,
    path_run_id: Option<String>,
) -> Result<TimelineFilter, (&'static str, String)> {
    let limit = parse_limit(params, 100, 500)?;
    let level = match params.get("level").map(String::as_str) {
        None => None,
        Some("project") => Some(Layer::Project),
        Some("iteration") => Some(Layer::Iteration),
        Some("agent") => Some(Layer::Agent),
        Some(_) => {
            return Err((
                "level",
                "level must be one of project, iteration, agent".to_owned(),
            ));
        }
    };
    let role_epoch = match params.get("role_epoch") {
        None => None,
        Some(raw) => {
            let n = raw.parse::<i64>().map_err(|_| {
                (
                    "role_epoch",
                    "role_epoch must be an integer >= 1".to_owned(),
                )
            })?;
            if n < 1 {
                return Err(("role_epoch", "role_epoch must be >= 1".to_owned()));
            }
            Some(n)
        }
    };
    let run_id = if allow_run_id {
        parse_nonempty(params, "run_id")?
    } else {
        path_run_id
    };
    Ok(TimelineFilter {
        descending: parse_descending(params)?,
        run_id,
        level,
        iteration_id: parse_nonempty(params, "iteration_id")?,
        role: parse_nonempty(params, "role")?,
        role_epoch,
        attempt_id: parse_nonempty(params, "attempt_id")?,
        session_id: parse_nonempty(params, "session_id")?,
        after_seq: parse_nonneg_i64(params, "after_seq")?,
        before_seq: parse_nonneg_i64(params, "before_seq")?,
        watermark: parse_nonneg_i64(params, "watermark")?,
        limit,
        cursor: parse_nonempty(params, "cursor")?,
    })
}

/// `GET /v1/timeline` (OpenAPI `listProjectTimeline`).
pub(super) async fn list_project_timeline(
    State(shared): State<Arc<Shared>>,
    RawQuery(raw_query): RawQuery,
) -> Response {
    let params = match parse_raw_query(raw_query.as_deref(), |k| timeline_param_known(k, true)) {
        Ok(p) => p,
        Err(e) => return invalid_query(true, e.route_param(), e.message()),
    };
    let filter = match parse_timeline_filter(&params, true, None) {
        Ok(f) => f,
        Err((param, msg)) => return invalid_query(true, param, msg),
    };
    let run_for_err = filter.run_id.clone().unwrap_or_default();
    match read(&shared, move |reader| {
        Ok(reader.timeline_page("project_timeline", &filter))
    })
    .await
    {
        Ok(Ok(page)) => (StatusCode::OK, axum::Json(page)).into_response(),
        Ok(Err(err)) => query_error(&shared, &run_for_err, true, err).await,
        Err(e) => store_error(&shared, &run_for_err, e).await,
    }
}

/// `GET /v1/runs/{run_id}/timeline` (OpenAPI `listTimeline`).
pub(super) async fn list_run_timeline(
    State(shared): State<Arc<Shared>>,
    run_id: Result<UrlPath<String>, axum::extract::rejection::PathRejection>,
    RawQuery(raw_query): RawQuery,
) -> Response {
    let Ok(UrlPath(run_id)) = run_id else {
        return no_run("");
    };
    let params = match parse_raw_query(raw_query.as_deref(), |k| timeline_param_known(k, false)) {
        Ok(p) => p,
        Err(e) => return invalid_query(false, e.route_param(), e.message()),
    };
    let filter = match parse_timeline_filter(&params, false, Some(run_id.clone())) {
        Ok(f) => f,
        Err((param, msg)) => return invalid_query(false, param, msg),
    };
    match read(&shared, move |reader| {
        Ok(reader.timeline_page("run_timeline", &filter))
    })
    .await
    {
        Ok(Ok(page)) => (StatusCode::OK, axum::Json(page)).into_response(),
        Ok(Err(err)) => query_error(&shared, &run_id, false, err).await,
        Err(e) => store_error(&shared, &run_id, e).await,
    }
}

/// `GET /v1/runs/{run_id}/evidence` (OpenAPI `listEvidence`).
pub(super) async fn list_evidence(
    State(shared): State<Arc<Shared>>,
    run_id: Result<UrlPath<String>, axum::extract::rejection::PathRejection>,
    RawQuery(raw_query): RawQuery,
) -> Response {
    let Ok(UrlPath(run_id)) = run_id else {
        return no_run("");
    };
    let params = match parse_raw_query(raw_query.as_deref(), |k| {
        matches!(k, "limit" | "cursor" | "candidate_id" | "test_id")
    }) {
        Ok(p) => p,
        Err(e) => return invalid_query(false, e.route_param(), e.message()),
    };
    let limit = match parse_limit(&params, 100, 500) {
        Ok(n) => n,
        Err((param, msg)) => return invalid_query(false, param, msg),
    };
    let candidate_id = match parse_nonempty(&params, "candidate_id") {
        Ok(v) => v,
        Err((param, msg)) => return invalid_query(false, param, msg),
    };
    let test_id = match parse_nonempty(&params, "test_id") {
        Ok(v) => v,
        Err((param, msg)) => return invalid_query(false, param, msg),
    };
    let cursor = match parse_nonempty(&params, "cursor") {
        Ok(v) => v,
        Err((param, msg)) => return invalid_query(false, param, msg),
    };
    let wanted = run_id.clone();
    match read(&shared, move |reader| {
        Ok(reader.evidence_page(
            &wanted,
            candidate_id.as_deref(),
            test_id.as_deref(),
            limit,
            cursor.as_deref(),
        ))
    })
    .await
    {
        Ok(Ok(page)) => (StatusCode::OK, axum::Json(page)).into_response(),
        Ok(Err(err)) => query_error(&shared, &run_id, false, err).await,
        Err(e) => store_error(&shared, &run_id, e).await,
    }
}

/// `GET /v1/runs/{run_id}/inputs` (OpenAPI `listInputStates`, CR-028 C3).
pub(super) async fn list_inputs(
    State(shared): State<Arc<Shared>>,
    run_id: Result<UrlPath<String>, axum::extract::rejection::PathRejection>,
    RawQuery(raw_query): RawQuery,
) -> Response {
    let Ok(UrlPath(run_id)) = run_id else {
        return no_run("");
    };
    let params = match parse_raw_query(raw_query.as_deref(), |k| {
        matches!(k, "limit" | "cursor" | "watermark" | "input_id")
    }) {
        Ok(p) => p,
        Err(e) => return invalid_query(false, e.route_param(), e.message()),
    };
    let limit = match parse_limit(&params, 100, 500) {
        Ok(n) => n,
        Err((param, msg)) => return invalid_query(false, param, msg),
    };
    let watermark = match parse_nonneg_i64(&params, "watermark") {
        Ok(v) => v,
        Err((param, msg)) => return invalid_query(false, param, msg),
    };
    let cursor = match parse_nonempty(&params, "cursor") {
        Ok(v) => v,
        Err((param, msg)) => return invalid_query(false, param, msg),
    };
    let input_id = match parse_nonempty(&params, "input_id") {
        Ok(v) => v,
        Err((param, msg)) => return invalid_query(false, param, msg),
    };
    let wanted = run_id.clone();
    match read(&shared, move |reader| {
        Ok(reader.inputs_page_filtered(
            &wanted,
            watermark,
            limit,
            cursor.as_deref(),
            input_id.as_deref(),
        ))
    })
    .await
    {
        Ok(Ok(page)) => (StatusCode::OK, axum::Json(page)).into_response(),
        Ok(Err(err)) => query_error(&shared, &run_id, false, err).await,
        Err(e) => store_error(&shared, &run_id, e).await,
    }
}

/// `GET /v1/runs/{run_id}/events` (OpenAPI `listRunEvents`).
pub(super) async fn list_run_events(
    State(shared): State<Arc<Shared>>,
    run_id: Result<UrlPath<String>, axum::extract::rejection::PathRejection>,
    RawQuery(raw): RawQuery,
) -> Response {
    let Ok(UrlPath(run_id)) = run_id else {
        return invalid_query(false, "run_id", "expected a Run id");
    };
    if !(1..=160).contains(&run_id.chars().count()) {
        return invalid_query(false, "run_id", "invalid Run id length");
    }
    list_events(&shared, Some(run_id), raw.as_deref()).await
}

/// `GET /v1/project/events` (OpenAPI `listProjectEvents`).
pub(super) async fn list_project_events(
    State(shared): State<Arc<Shared>>,
    RawQuery(raw): RawQuery,
) -> Response {
    list_events(&shared, None, raw.as_deref()).await
}

fn parse_event_filter(
    project_id: &str,
    params: &HashMap<String, String>,
    run_id: Option<String>,
) -> Result<EventFilter, (&'static str, String)> {
    Ok(EventFilter {
        project_id: project_id.to_owned(),
        run_id,
        attempt_id: parse_nonempty(params, "attempt_id")?,
        kinds: parse_nonempty(params, "kinds")?,
        descending: parse_descending(params)?,
        after_seq: parse_nonneg_i64(params, "after_seq")?,
        before_seq: parse_nonneg_i64(params, "before_seq")?,
        watermark: parse_nonneg_i64(params, "watermark")?,
        limit: parse_limit(params, 100, 500)?,
        cursor: parse_nonempty(params, "cursor")?,
    })
}

async fn list_events(shared: &Arc<Shared>, run: Option<String>, raw: Option<&str>) -> Response {
    let project = run.is_none();
    let params = match parse_raw_query(raw, |key| {
        matches!(
            key,
            "limit" | "cursor" | "watermark" | "order" | "kinds" | "after_seq" | "before_seq"
        ) || (!project && key == "attempt_id")
    }) {
        Ok(p) => p,
        Err(e) => return invalid_query(project, e.param(), e.message()),
    };
    let filter = match parse_event_filter(&shared.project_id, &params, run) {
        Ok(f) => f,
        Err((param, msg)) => return invalid_query(project, param, msg),
    };
    match read(shared, move |reader| Ok(reader.event_page(&filter))).await {
        Ok(Ok(page)) => axum::Json(page).into_response(),
        // A command failure can look up current_revision in a second read.
        // Event queries need no such read, even on a storage error.
        Err(e) | Ok(Err(QueryError::Store(e))) => super::http::event_read_error(e),
        Ok(Err(err)) => query_error(shared, "", project, err).await,
    }
}
