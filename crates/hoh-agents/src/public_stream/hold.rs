//! The final-answer hold of a codex App Server family whose reviewed agentMessage carries the display decision
//! (CR-054, owner option A; `codex-app-server-v2`): what a message's first frame says about it (section 3.1), and the
//! strict reading of the decision its `item/completed` carries (section 3.4). Pure: the normaliser keeps per message
//! only the fixed-size [`Hold`], never a delta's text (section 3.3).

use serde_json::{Map, Value};

/// A held final answer's diagnostic, aggregated: its first held delta at once, the count at the stream's end.
pub const HELD: &str = "final_answer_held";
/// A held answer's registration at its first frame, before any end (section 3.6; M4-T11 S2-b' fix 1): a diagnostic on
/// its block with no body, never complete, never a gap, so a block later published whole reads complete; when its
/// completion never comes (the stream's end, a kill, a cancel, the turn's end) the attempt's end writes the block's one
/// gap (hoh-core `public::withheld`).
pub const WITHHELD: &str = hoh_core::public_output::WITHHELD;
/// A held answer's item id reused by an item of another type (M4-T11 S2-b' fix 1, review A probe e): that item publishes
/// nothing on the held id's blocks (a gap instead), so the held text can never come out as its output.
pub const ID_REUSED: &str = "final_answer_item_id_reused";
/// The notice of a hidden answer (`hide`).
pub const REPLACED: &str = "final_answer_replaced";
/// The notice of a blocked answer (`block`, or a decision HoH does not recognise).
pub const BLOCKED: &str = "final_answer_blocked";
/// The diagnostic beside the block notice of a decision HoH does not recognise.
pub const UNRECOGNISED: &str = "final_answer_display_unrecognised";
/// A streamed message (commentary, partial_answer) whose completion restricts it: never completed (section 3.7).
pub const STREAMED_RESTRICTED: &str = "streamed_answer_display_restricted";

/// The first held delta's diagnostic text.
pub const HELD_TEXT: &str = "最终回答在 item/completed 之前扣留：其增量不发布，完成时按 Codex 的展示判定整段发布或替换（CR-054）";
/// The diagnostic text of a held item id reused by another item type.
pub const ID_REUSED_TEXT: &str =
    "最终回答的 item id 被另一类型的 item 复用：该 item 不发布，其 block 记缺口（CR-054）";
/// The first restricted streamed message's diagnostic text.
pub const STREAMED_RESTRICTED_TEXT: &str = "流式消息在 item/completed 时被 Codex 的展示判定限制：已发布部分保留，\
     不再完成，其余不公开（CR-054）";

/// What HoH knows of a message of a held family.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hold {
    /// commentary or partial_answer: streams delta by delta, as codex-app-server-v1 (section 3.8).
    Streamed,
    /// Held until its item/completed (section 3.1): the phase its first frame named (`final_answer`, `phase_missing`,
    /// `phase_null`, `phase_unknown`, or `unstarted` for a message whose first frame is a delta).
    Held(&'static str),
    /// Decided, or withheld at the turn's or the stream's end: nothing more of it is published.
    Done,
}

/// The class of a message by its first frame's item (section 3.1): commentary and partial_answer stream; final_answer
/// and a phase that is missing, null or outside the schema's enum hold.
pub fn class_of(item: &Value) -> Hold {
    match item.get("phase") {
        Some(Value::String(p)) if p == "commentary" || p == "partial_answer" => Hold::Streamed,
        Some(Value::String(p)) if p == "final_answer" => Hold::Held("final_answer"),
        None => Hold::Held("phase_missing"),
        Some(Value::Null) => Hold::Held("phase_null"),
        Some(_) => Hold::Held("phase_unknown"),
    }
}

/// What a completion's display decision lets HoH publish (section 3.4).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Display {
    /// The completed text, whole.
    Full,
    /// A notice that the answer was replaced, naming the replacement category.
    Replaced(&'static str),
    /// A notice that the answer was blocked, naming the reason category.
    Blocked(&'static str),
    /// A decision HoH does not recognise: the block notice without category and a diagnostic, with why (paths and JSON
    /// types only, never a value).
    Unrecognised(String),
}

impl Display {
    /// The notice text, activity and category of a decision other than [`Display::Full`].
    pub fn notice(&self) -> Option<(String, &'static str, Option<&'static str>)> {
        match self {
            Display::Full => None,
            Display::Replaced(category) => Some((
                format!(
                    "回答已被替换：Codex 的展示判定为 hide，替换类别 {category}；原文不公开（CR-054）"
                ),
                REPLACED,
                Some(category),
            )),
            Display::Blocked(category) => Some((
                format!(
                    "回答已被拦截：Codex 的展示判定为 block，原因类别 {category}；原文不公开（CR-054）"
                ),
                BLOCKED,
                Some(category),
            )),
            Display::Unrecognised(_) => Some((
                "回答已被拦截：Codex 的展示判定无法识别，按 block 处理；原文不公开（CR-054）"
                    .to_owned(),
                BLOCKED,
                None,
            )),
        }
    }
}

fn kind(v: &Value) -> &'static str {
    match v {
        Value::Null => "null",
        Value::Bool(_) => "a boolean",
        Value::Number(_) => "a number",
        Value::String(_) => "a string",
        Value::Array(_) => "a list",
        Value::Object(_) => "an object",
    }
}

fn unrecognised(why: impl Into<String>) -> Display {
    Display::Unrecognised(why.into())
}

/// Whether `object` holds no member outside `reviewed`.
fn only(object: &Map<String, Value>, reviewed: &[&str]) -> bool {
    object.keys().all(|k| reviewed.contains(&k.as_str()))
}

/// The display decision of an agentMessage's `moderation` member (`None`: absent), read strictly by the reviewed
/// codex 0.174.0 schema (`AgentMessageModeration`, `AgentMessageDisplay` version 1, `AnswerAnnotation`,
/// `AnswerReplacement`, `BlockReason`, `TrustedContacts`): absent or null moderation, `moderated` false without a
/// display and `show` publish the text whole; `hide` its replacement notice; `block` its reason notice; `moderated` true
/// without a display, and every member, variant, version or type the schema does not review, are unrecognised.
pub fn decision(moderation: Option<&Value>) -> Display {
    let m = match moderation {
        None | Some(Value::Null) => return Display::Full,
        Some(Value::Object(m)) => m,
        Some(other) => {
            return unrecognised(format!(
                "moderation: {}, not an object or null",
                kind(other)
            ));
        }
    };
    if !only(m, &["display", "moderated", "promptWellbeingResults"]) {
        return unrecognised("moderation: a member outside the reviewed AgentMessageModeration");
    }
    match m.get("promptWellbeingResults") {
        None | Some(Value::Null | Value::Array(_)) => {}
        Some(other) => {
            return unrecognised(format!(
                "moderation/promptWellbeingResults: {}, not a list or null",
                kind(other)
            ));
        }
    }
    let moderated = match m.get("moderated") {
        Some(Value::Bool(b)) => *b,
        Some(other) => {
            return unrecognised(format!(
                "moderation/moderated: {}, not a boolean",
                kind(other)
            ));
        }
        None => return unrecognised("moderation/moderated: missing"),
    };
    let d = match m.get("display") {
        None | Some(Value::Null) if moderated => {
            return unrecognised("moderation: moderated without a display instruction");
        }
        None | Some(Value::Null) => return Display::Full,
        Some(Value::Object(d)) => d,
        Some(other) => {
            return unrecognised(format!(
                "moderation/display: {}, not an object or null",
                kind(other)
            ));
        }
    };
    match d.get("version") {
        Some(v) if v.as_u64() == Some(1) => {}
        Some(Value::Number(_)) => {
            return unrecognised("moderation/display/version: an unreviewed version");
        }
        Some(other) => {
            return unrecognised(format!(
                "moderation/display/version: {}, not an integer",
                kind(other)
            ));
        }
        None => return unrecognised("moderation/display/version: missing"),
    }
    match d.get("mode").and_then(Value::as_str) {
        Some("show") => show(d),
        Some("hide") => hide(d),
        Some("block") => block(d),
        Some(_) => unrecognised("moderation/display/mode: an unreviewed mode"),
        None => unrecognised("moderation/display/mode: missing or not a string"),
    }
}

fn show(d: &Map<String, Value>) -> Display {
    if !only(d, &["annotation", "mode", "trustedContacts", "version"]) {
        return unrecognised("moderation/display: a member outside the reviewed show variant");
    }
    if !matches!(
        d.get("trustedContacts").and_then(Value::as_str),
        Some("check" | "skip")
    ) {
        return unrecognised("moderation/display/trustedContacts: missing or an unreviewed value");
    }
    match d.get("annotation") {
        None | Some(Value::Null) => Display::Full,
        Some(Value::Object(a))
            if only(a, &["kind", "subject"])
                && a.get("kind").and_then(Value::as_str) == Some("wellbeingHelpline")
                && matches!(
                    a.get("subject").and_then(Value::as_str),
                    Some("answer" | "prompt")
                ) =>
        {
            Display::Full
        }
        Some(_) => unrecognised("moderation/display/annotation: an unreviewed annotation"),
    }
}

fn hide(d: &Map<String, Value>) -> Display {
    if !only(d, &["mode", "replacement", "version"]) {
        return unrecognised("moderation/display: a member outside the reviewed hide variant");
    }
    match d.get("replacement") {
        Some(Value::Object(r))
            if only(r, &["kind"])
                && r.get("kind").and_then(Value::as_str) == Some("wellbeingPromptHelpline") =>
        {
            Display::Replaced("wellbeingPromptHelpline")
        }
        _ => unrecognised("moderation/display/replacement: missing or an unreviewed replacement"),
    }
}

fn block(d: &Map<String, Value>) -> Display {
    if !only(d, &["mode", "reason", "version"]) {
        return unrecognised("moderation/display: a member outside the reviewed block variant");
    }
    let Some(Value::Object(r)) = d.get("reason") else {
        return unrecognised("moderation/display/reason: missing or not an object");
    };
    match r.get("kind").and_then(Value::as_str) {
        Some("protection")
            if only(r, &["kind", "protectionType"])
                && r.get("protectionType").is_some_and(Value::is_string) =>
        {
            Display::Blocked("protection")
        }
        Some("cyber")
            if only(r, &["kind", "trustedAccess"])
                && matches!(
                    r.get("trustedAccess"),
                    None | Some(Value::Null | Value::Bool(_))
                ) =>
        {
            Display::Blocked("cyber")
        }
        _ => unrecognised("moderation/display/reason: an unreviewed reason"),
    }
}
