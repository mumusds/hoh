//! Payload text sources shared by the Workspace and the fold.
use super::{INLINE_BYTES, Value, visible, visible_until};

/// What the Workspace may show. `public.message` uses `text` when that field is present and at
/// most [`INLINE_BYTES`]; otherwise the line names `block_id` and leaves the body for a later read.
/// Any other kind prefers `summary`, then a short `text`/`message`/`body`.
pub(super) fn shown_text(kind: &str, payload: &Value) -> (String, bool) {
    if kind == "public.message" {
        return (message_line(payload), false);
    }
    if let Some(summary) = payload["summary"].as_str() {
        // E and SSE admit one oversize event. Reserve room for the row
        // heading and bound even the escaped form of a hostile summary.
        const LIMIT: usize = crate::block_action::MAX_CACHED_BODY_BYTES - 1024;
        if summary.len() <= LIMIT {
            let mut text = visible_until(summary, LIMIT);
            if text.len() <= LIMIT {
                text.shrink_to_fit();
                return (text, false);
            }
        }
        let mut prefix = visible(&summary[..summary.floor_char_boundary(512)]);
        prefix.push_str("…[摘要过长，仅显示前段]");
        return (prefix, true);
    }
    if let Some(text) = payload_body(payload)
        && text.len() <= INLINE_BYTES
    {
        return (visible(text), false);
    }
    (
        block_reference(payload).unwrap_or_else(|| kind.to_owned()),
        false,
    )
}

fn message_line(payload: &Value) -> String {
    match payload["text"].as_str() {
        Some(text) if text.len() <= INLINE_BYTES => visible(text),
        _ => block_reference(payload).unwrap_or_else(|| "块引用 无".to_owned()),
    }
}

fn payload_body(payload: &Value) -> Option<&str> {
    payload["text"]
        .as_str()
        .or_else(|| payload["message"].as_str())
        .or_else(|| payload["body"].as_str())
}

fn block_reference(payload: &Value) -> Option<String> {
    payload["block_id"]
        .as_str()
        .filter(|id| !id.is_empty())
        .map(|id| format!("块引用 {}", visible(id)))
}

pub(in crate::tui) fn plan_line(task: &Value, dot: &str) -> String {
    format!(
        "  任务 {} {dot} {} {dot} {}",
        crate::tui::fold::visible(task["task_id"].as_str().unwrap_or_default()),
        crate::tui::fold::visible(task["title"].as_str().unwrap_or_default()),
        crate::tui::style::marked(&crate::tui::fold::visible(
            task["state"].as_str().unwrap_or_default()
        ))
    )
}
