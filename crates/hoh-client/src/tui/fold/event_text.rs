//! Payload text sources shared by the Workspace and the fold.
use super::{INLINE_BYTES, Value, visible, visible_until};

#[cfg(test)]
thread_local! {
    pub(in crate::tui) static DISPLAY_SITES: std::cell::RefCell<std::collections::BTreeSet<(&'static str,u32)>> =
        const { std::cell::RefCell::new(std::collections::BTreeSet::new()) };
}

/// One UTF-8 cut for displayed payload fields, including escaped strings
/// that grew beyond the budget. Never alter the committed payload or ids.
#[cfg_attr(test, track_caller)]
pub(in crate::tui) fn shown_text(text: &str, limit: usize) -> std::borrow::Cow<'_, str> {
    use std::borrow::Cow;
    #[cfg(test)]
    {
        let caller = std::panic::Location::caller();
        DISPLAY_SITES.with_borrow_mut(|sites| sites.insert((caller.file(), caller.line())));
    }
    if text.len() <= limit {
        return Cow::Borrowed(text);
    }
    let mut prefix = text[..text.floor_char_boundary(512.min(limit))].to_owned();
    prefix.push_str("…[摘要过长，仅显示前段]");
    Cow::Owned(prefix)
}

pub(in crate::tui) const DISPLAY_LIMIT: usize = crate::block_action::MAX_CACHED_BODY_BYTES - 1024;

/// Keep the inline/block distinction. An oversize summary uses one
/// projected copy and a reference from the row, even for unknown kinds.
pub(super) fn display_text(kind: &str, payload: &Value) -> (String, bool) {
    if kind == "public.message" {
        return (message_line(payload), false);
    }
    if let Some(summary) = payload["summary"].as_str() {
        let raw = shown_text(summary, DISPLAY_LIMIT);
        let text = visible_until(&raw, DISPLAY_LIMIT);
        let truncated = summary.len() > DISPLAY_LIMIT || text.len() > DISPLAY_LIMIT;
        return (shown_text(&text, DISPLAY_LIMIT).into_owned(), truncated);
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
        Some(text) if text.len() > DISPLAY_LIMIT => format!(
            "{} {}",
            block_reference(payload).unwrap_or_else(|| "块引用 无".to_owned()),
            visible(&shown_text(text, DISPLAY_LIMIT))
        ),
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
        .map(|id| format!("块引用 {}", visible(&shown_text(id, DISPLAY_LIMIT))))
}
