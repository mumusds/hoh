//! Block error UI views and candidate-bound evidence resolution (REQ-012, AC-012-03, M4-T05 S4).
//!
//! Renders block load failures (404 `ARTIFACT_NOT_FOUND`, 409 `ARTIFACT_INVALID`, 503
//! `ARTIFACT_UNREADABLE` with `permission`/`io` reason, 503 `DB_BUSY`, and binding/UTF-8 errors)
//! with retry/return actions and never emits `PASS`, empty success, or control bytes.
//!
//! Evidence references are always queried and matched by their bound `candidate_id`, never by
//! filename or path alone, so an older candidate `C1` is never swapped for a same-named `C2`.
//!
//! Connection-level 403 handling (whole connection stale, stop retrying old token, explicit
//! reconnect) belongs to M4-T02 S4 and is intentionally not implemented here.

#[cfg(test)]
mod tests;

use crate::artifact::{ArtifactFailure, BodySegment, fail_io, failure_status};
use crate::block_action::Anchor;
use crate::block_cache::{BlockList, BodyLoad, LoadError, PageReader, ReaderErrorKind};
use crate::client::{HostInfo, encode, exchange};
use std::collections::BTreeSet;

/// Artifact metadata attached to one evidence record from `GET /v1/runs/{run_id}/evidence`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EvidenceArtifact {
    pub artifact_id: String,
    pub sha256: String,
    pub path: String,
    pub bytes: u64,
    pub mime: String,
    pub text_kind: Option<String>,
}

impl EvidenceArtifact {
    /// The typed counterpart of the event reader's registered_text (CR-060, CR-063).
    pub(crate) fn registered_text(&self) -> bool {
        self.text_kind.as_deref() == Some("text")
    }
}

/// One evidence record from `GET /v1/runs/{run_id}/evidence` (OpenAPI `listEvidence`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EvidenceItem {
    pub evidence_id: String,
    pub candidate_id: String,
    pub candidate_state: Option<String>,
    pub attempt_id: String,
    pub check_id: String,
    pub kind: String,
    pub outcome: String,
    pub mode: String,
    pub created_at: String,
    pub artifact: Option<EvidenceArtifact>,
    pub diagnostic: String,
}

/// One page from `GET /v1/runs/{run_id}/evidence`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EvidencePage {
    pub items: Vec<EvidenceItem>,
    pub next_cursor: Option<String>,
    pub watermark: i64,
}

/// Bound evidence reference carried by an Evidence block. Always identified by `candidate_id`
/// and `evidence_id` / `artifact_id` / `sha256`, never by filename alone (AC-012-03).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EvidenceRef {
    pub run_id: String,
    pub evidence_id: String,
    pub candidate_id: String,
    pub name: String,
    pub artifact_id: String,
    pub sha256: String,
    pub text: bool,
}

/// Verified evidence record and its single bound [`BodySegment`] ready for [`ArtifactPageReader`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedEvidence {
    pub item: EvidenceItem,
    pub segment: BodySegment,
    pub historical: bool,
}

/// Snapshot shape for the S5 App action tests (AC-012-03). S4 library handlers do not receive an
/// editor; constructing this value alone does not prove preservation of the App's draft/cursor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DraftAnchorSnapshot {
    pub draft_text: String,
    pub draft_cursor: usize,
    pub anchor: Option<Anchor>,
}

/// Keep only visible ASCII bytes so terminal error and identity lines emit LF (0x0A) as their
/// sole C0 byte and never leak ESC, OSC, DCS, BEL, NUL, DEL, or C1 control bytes.
fn ascii_visible(text: &str) -> String {
    text.chars()
        .filter(|c| c.is_ascii_graphic() || *c == ' ')
        .collect()
}

fn error_label_and_retryable(error: &LoadError) -> (&'static str, bool, String) {
    match error {
        LoadError::Reader(err) => {
            let (label, retryable) = match err.kind {
                ReaderErrorKind::NotFound => ("404 ARTIFACT_NOT_FOUND", true),
                ReaderErrorKind::Invalid => ("409 ARTIFACT_INVALID", true),
                ReaderErrorKind::Unreadable => ("503 ARTIFACT_UNREADABLE", true),
                ReaderErrorKind::DbBusy => ("503 DB_BUSY", true),
                ReaderErrorKind::DbFull => ("503 DB_FULL", true),
                ReaderErrorKind::RangeInvalid => ("416 ARTIFACT_RANGE_INVALID", false),
                ReaderErrorKind::NotText => ("422 ARTIFACT_NOT_TEXT", false),
                ReaderErrorKind::BindingMismatch => ("BINDING_MISMATCH", false),
                // Connection-level 403 stale/reconnect belongs to M4-T02 S4; never pretend it is
                // per-object permission or success.
                ReaderErrorKind::Forbidden => ("403 AUTH_REQUIRED", false),
                ReaderErrorKind::Timeout => ("TIMEOUT", true),
                ReaderErrorKind::Transport => ("TRANSPORT_ERROR", true),
                ReaderErrorKind::UnexpectedResponse => ("UNEXPECTED_RESPONSE", true),
            };
            (label, retryable, err.detail.clone())
        }
        LoadError::PageTooLarge { got } => (
            "PAGE_TOO_LARGE",
            true,
            format!("page exceeded maximum size ({got} bytes)"),
        ),
        LoadError::PageLongerThanRequested { got, requested } => (
            "PAGE_LENGTH_MISMATCH",
            true,
            format!("page returned {got} bytes for {requested} requested"),
        ),
        LoadError::ShortPage { got, requested } => (
            "SHORT_PAGE",
            true,
            format!("page returned {got} bytes for {requested} requested"),
        ),
        LoadError::InvalidUtf8 { offset } => (
            "INVALID_UTF8",
            false,
            format!("invalid UTF-8 at byte offset {offset}"),
        ),
        LoadError::TruncatedUtf8 { offset } => (
            "TRUNCATED_UTF8",
            false,
            format!("truncated UTF-8 code point at byte offset {offset}"),
        ),
    }
}

/// Render a block's load error for the terminal UI without `PASS`, empty success, or control leaks.
pub fn block_error_view(block_id: &str, candidate_id: Option<&str>, error: &LoadError) -> String {
    let (label, retryable, raw_detail) = error_label_and_retryable(error);
    let mut out = format!("block {}\n", ascii_visible(block_id));
    if let Some(cid) = candidate_id {
        out.push_str(&format!("candidate {}\n", ascii_visible(cid)));
    }
    out.push_str("status error\n");
    out.push_str(&format!("error {label}\n"));
    let detail = ascii_visible(&raw_detail);
    if !detail.is_empty() {
        out.push_str(&format!("detail {detail}\n"));
    }
    if retryable {
        out.push_str("actions retry return\n");
    } else {
        out.push_str("actions return\n");
    }
    out
}

/// Render the current UI state of `block_id` from `list`.
///
/// A failed load always renders [`block_error_view`] with `status error` and never an empty
/// loaded body or `PASS`.
pub fn block_ui_view<R: PageReader>(
    list: &BlockList<R>,
    block_id: &str,
    candidate_id: Option<&str>,
) -> String {
    match list.body_load(block_id) {
        Some(BodyLoad::Failed(err)) => block_error_view(block_id, candidate_id, &err),
        Some(BodyLoad::Loaded) => {
            if let Some(body) = list.state().loaded_body(block_id) {
                let mut out = format!("block {}\n", ascii_visible(block_id));
                if let Some(cid) = candidate_id {
                    out.push_str(&format!("candidate {}\n", ascii_visible(cid)));
                }
                out.push_str("status loaded\n");
                out.push_str(body);
                if !body.ends_with('\n') {
                    out.push('\n');
                }
                out
            } else {
                format!(
                    "block {}\nstatus unavailable\nactions return\n",
                    ascii_visible(block_id)
                )
            }
        }
        Some(BodyLoad::Loading { received, .. }) => format!(
            "block {}\nstatus loading\nbytes {received}\nactions return\n",
            ascii_visible(block_id)
        ),
        Some(BodyLoad::Idle) => format!(
            "block {}\nstatus not_loaded\nactions expand return\n",
            ascii_visible(block_id)
        ),
        None => format!(
            "block {}\nstatus unavailable\nactions return\n",
            ascii_visible(block_id)
        ),
    }
}

/// Name the candidate and its own object in either view, with the download action for non-text.
pub fn evidence_identity_view(resolved: &ResolvedEvidence) -> String {
    let state = if resolved.historical {
        "historical"
    } else {
        "current"
    };
    let diagnostic = ascii_visible(&resolved.item.diagnostic);
    // Keep the evidence id and state together so a 12-line record leaves its event row
    // visible for mouse input in the 32x120 list, even with a wrapped artifact id.
    let mut view = format!(
        "candidate {}\nevidence {}  state {state} ({diagnostic})\n",
        ascii_visible(&resolved.item.candidate_id),
        ascii_visible(&resolved.item.evidence_id),
    );
    if let Some(art) = &resolved.item.artifact {
        if resolved.segment.text {
            view.push_str(&format!(
                "artifact {}\nsha256 {}\nbytes {}\n",
                ascii_visible(&art.artifact_id),
                ascii_visible(&art.sha256),
                art.bytes
            ));
        } else {
            view.push_str(&crate::artifact::binary_download_view(
                &crate::artifact::BinaryDownload {
                    artifact_id: art.artifact_id.clone(),
                    sha256: art.sha256.clone(),
                    bytes: art.bytes,
                    media_type: art.mime.clone(),
                },
            ));
        }
    }
    view
}

fn evidence_path(
    run_id: &str,
    candidate_id: Option<&str>,
    test_id: Option<&str>,
    limit: u32,
    cursor: Option<&str>,
) -> String {
    let mut path = format!("/v1/runs/{}/evidence?limit={limit}", encode(run_id));
    if let Some(cid) = candidate_id {
        path.push_str("&candidate_id=");
        path.push_str(&encode(cid));
    }
    if let Some(tid) = test_id {
        path.push_str("&test_id=");
        path.push_str(&encode(tid));
    }
    if let Some(cur) = cursor {
        path.push_str("&cursor=");
        path.push_str(&encode(cur));
    }
    path
}

fn parse_evidence_page(body: &[u8]) -> Result<EvidencePage, ArtifactFailure> {
    let value: serde_json::Value = serde_json::from_slice(body).map_err(|e| {
        ArtifactFailure::new(
            ReaderErrorKind::UnexpectedResponse,
            format!("evidence page is not JSON: {e}"),
        )
    })?;
    let items_raw = value
        .get("items")
        .and_then(|v| v.as_array())
        .ok_or_else(|| {
            ArtifactFailure::new(
                ReaderErrorKind::UnexpectedResponse,
                "evidence page has no items array",
            )
        })?;
    let watermark = value
        .get("watermark")
        .and_then(|v| v.as_i64())
        .ok_or_else(|| {
            ArtifactFailure::new(
                ReaderErrorKind::UnexpectedResponse,
                "evidence page has no watermark",
            )
        })?;
    let next_cursor = match value.get("next_cursor") {
        Some(serde_json::Value::Null) => None,
        Some(serde_json::Value::String(s)) => Some(s.clone()),
        _ => {
            return Err(ArtifactFailure::new(
                ReaderErrorKind::UnexpectedResponse,
                "evidence page has no next_cursor",
            ));
        }
    };
    let req_str = |obj: &serde_json::Value, key: &str| -> Result<String, ArtifactFailure> {
        obj.get(key)
            .and_then(|v| v.as_str())
            .map(str::to_owned)
            .ok_or_else(|| {
                ArtifactFailure::new(
                    ReaderErrorKind::UnexpectedResponse,
                    format!("evidence item missing {key}"),
                )
            })
    };
    let mut items = Vec::with_capacity(items_raw.len());
    for raw in items_raw {
        let artifact = match raw.get("artifact") {
            None | Some(serde_json::Value::Null) => None,
            Some(art) => {
                let bytes = art.get("bytes").and_then(|v| v.as_u64()).ok_or_else(|| {
                    ArtifactFailure::new(
                        ReaderErrorKind::UnexpectedResponse,
                        "evidence artifact missing non-negative bytes",
                    )
                })?;
                Some(EvidenceArtifact {
                    artifact_id: req_str(art, "artifact_id")?,
                    sha256: req_str(art, "sha256")?,
                    path: req_str(art, "path")?,
                    bytes,
                    mime: req_str(art, "mime")?,
                    text_kind: art
                        .get("text_kind")
                        .and_then(|v| v.as_str())
                        .map(str::to_owned),
                })
            }
        };
        let candidate_state = raw
            .get("candidate_state")
            .and_then(|v| v.as_str())
            .map(str::to_owned);
        items.push(EvidenceItem {
            evidence_id: req_str(raw, "evidence_id")?,
            candidate_id: req_str(raw, "candidate_id")?,
            candidate_state,
            attempt_id: req_str(raw, "attempt_id")?,
            check_id: req_str(raw, "check_id")?,
            kind: req_str(raw, "kind")?,
            outcome: req_str(raw, "outcome")?,
            mode: req_str(raw, "mode")?,
            created_at: req_str(raw, "created_at")?,
            artifact,
            diagnostic: req_str(raw, "diagnostic")?,
        });
    }
    Ok(EvidencePage {
        items,
        next_cursor,
        watermark,
    })
}

/// `GET /v1/runs/{run_id}/evidence` (OpenAPI `listEvidence`).
pub fn list_evidence(
    host: &HostInfo,
    run_id: &str,
    candidate_id: Option<&str>,
    test_id: Option<&str>,
    limit: u32,
    cursor: Option<&str>,
) -> Result<EvidencePage, ArtifactFailure> {
    let path = evidence_path(run_id, candidate_id, test_id, limit, cursor);
    let reply = exchange(host, "GET", &path, &[]).map_err(fail_io)?;
    if reply.status != 200 {
        return Err(failure_status(reply.status, &reply.body, false));
    }
    parse_evidence_page(&reply.body)
}

/// Resolve an evidence reference strictly by its bound `candidate_id`, never swapping a
/// same-named artifact from another candidate (e.g., `C1` is never swapped for `C2`).
pub fn resolve_evidence_for_candidate(
    host: &HostInfo,
    expected: &EvidenceRef,
) -> Result<ResolvedEvidence, ArtifactFailure> {
    let mut cursor: Option<String> = None;
    let mut seen_cursors = BTreeSet::new();
    for _ in 0..10_000 {
        let page = list_evidence(
            host,
            &expected.run_id,
            Some(&expected.candidate_id),
            None,
            100,
            cursor.as_deref(),
        )?;
        for item in page.items {
            // Strict candidate identity guard: never accept an item for another candidate even
            // when it carries the same filename/evidence_id/check_id (AC-012-03).
            if item.candidate_id != expected.candidate_id {
                return Err(ArtifactFailure::new(
                    ReaderErrorKind::BindingMismatch,
                    format!(
                        "evidence {} belongs to candidate {}, not bound candidate {}",
                        item.evidence_id, item.candidate_id, expected.candidate_id
                    ),
                ));
            }
            if item.evidence_id != expected.evidence_id {
                continue;
            }
            let Some(art) = item.artifact.clone() else {
                return Err(ArtifactFailure::new(
                    ReaderErrorKind::NotFound,
                    format!(
                        "evidence {} for candidate {} has no bound artifact",
                        expected.evidence_id, expected.candidate_id
                    ),
                ));
            };
            if art.artifact_id != expected.artifact_id || art.sha256 != expected.sha256 {
                return Err(ArtifactFailure::new(
                    ReaderErrorKind::BindingMismatch,
                    format!(
                        "evidence {} for candidate {} bound to {} ({}), expected {} ({})",
                        expected.evidence_id,
                        expected.candidate_id,
                        art.artifact_id,
                        art.sha256,
                        expected.artifact_id,
                        expected.sha256
                    ),
                ));
            }
            let historical = item.diagnostic != "current"
                || matches!(
                    item.candidate_state.as_deref(),
                    Some("STALE" | "REJECTED" | "INVALID")
                );
            let segment = BodySegment {
                artifact_id: art.artifact_id,
                sha256: art.sha256,
                first_offset: 0,
                len: art.bytes,
                text: expected.text,
            };
            return Ok(ResolvedEvidence {
                item,
                segment,
                historical,
            });
        }
        match page.next_cursor {
            Some(next) => {
                if cursor.as_ref() == Some(&next) || seen_cursors.contains(&next) {
                    return Err(ArtifactFailure::new(
                        ReaderErrorKind::UnexpectedResponse,
                        "evidence cursor did not advance",
                    ));
                }
                if let Some(current) = cursor.take() {
                    seen_cursors.insert(current);
                }
                seen_cursors.insert(next.clone());
                cursor = Some(next);
            }
            None => {
                return Err(ArtifactFailure::new(
                    ReaderErrorKind::NotFound,
                    format!(
                        "evidence {} not found for candidate {}",
                        expected.evidence_id, expected.candidate_id
                    ),
                ));
            }
        }
    }
    Err(ArtifactFailure::new(
        ReaderErrorKind::UnexpectedResponse,
        "evidence cursor did not end",
    ))
}
