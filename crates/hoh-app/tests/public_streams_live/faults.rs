//! ADR-045 decision 6's raw-frame rule table and allowed-terminal table as the live driver's code (DC-S2-EVIDENCE rev 3
//! items (1)-(2); DC-S2-VERDICT (V3)). Test code: it depends on serde_json and std only, so the adapter test binaries of
//! hoh-agents carry a byte-identical copy (crates/hoh-agents/tests/faults/mod.rs; the persistence scan refuses `#[path]`)
//! to replay every cited recording through the product's adapters and pin each row of the allowed-terminal table
//! (S2D-F-202). claude_adapter.rs's `s2c_rule_table_copy_is_the_drivers` and tests/bundle/test_live_adapter.py keep the
//! two files equal.
//!
//! Every rule is pinned by a recording under `tests/fixtures/protocol/_provider-faults/` ([`CITED`]); a shape with no
//! recording is no rule (S2B2-R-202: codex's `unauthorized` and `responseTooManyFailedAttempts{5xx}`, the spend-limit
//! `CodexErrorInfo` values, claude's `overloaded` and codex's `rateLimitExceeded` match nothing here). The trigger is the
//! frame where the agent gives up retrying (S2D-R-556): claude's `assistant` error or `result`, codex app-server's
//! `error` with `willRetry:false`, codex exec's `error` that is not a `Reconnecting...`, pi's `agent_end` with
//! `willRetry:false`.
#![allow(dead_code, unused_imports, unused_mut, unused_variables)] // red: stubbed bodies
#![allow(dead_code)]

use serde_json::Value;

/// A native family whose frames the table reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Family {
    Claude,
    CodexAppServer,
    CodexExec,
    Pi,
}

impl Family {
    pub fn agent(self) -> &'static str {
        match self {
            Family::Claude => "claude",
            Family::CodexAppServer | Family::CodexExec => "codex",
            Family::Pi => "pi",
        }
    }

    /// The family of an attempt's raw log by its file name (`crates/hoh-core/src/layout.rs`; claude.rs:589, pi.rs:699,
    /// codex/app_server.rs:1040, codex.rs:485), given the agent.
    pub fn of_log(agent: &str, file: &str) -> Option<Family> {
        match (agent, file) {
            ("claude", "stdout.jsonl") => Some(Family::Claude),
            ("pi", "stdout.jsonl") => Some(Family::Pi),
            ("codex", "app-server.stdout.jsonl") => Some(Family::CodexAppServer),
            ("codex", "exec.stdout.jsonl") => Some(Family::CodexExec),
            _ => None,
        }
    }
}

/// A rule's label (DC-S2-EVIDENCE (1)).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Tag {
    Auth,
    Quota,
    Service,
}

impl Tag {
    pub fn as_str(self) -> &'static str {
        match self {
            Tag::Auth => "auth",
            Tag::Quota => "quota",
            Tag::Service => "service",
        }
    }
}

/// One row of the rule table: its id and label.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rule {
    pub id: &'static str,
    pub tag: Tag,
}

const fn rule(id: &'static str, tag: Tag) -> Option<Rule> {
    Some(Rule { id, tag })
}

/// Rule ids whose allowed terminal states are frame-specific (allowed-terminal table).
pub const CODEX_TOO_MANY_429: &str = "codex.app.responseTooManyFailedAttempts.429";
pub const CODEX_INTERNAL: &str = "codex.app.internalServerError";
pub const CODEX_CONNECTION_5XX: &str = "codex.app.httpConnectionFailed.5xx";

/// The status code of a one-key object `{key: {"httpStatusCode": n}}` (the recorded object forms of `codexErrorInfo`).
fn status_of(info: &Value, key: &str) -> Option<i64> {
    let object = info.as_object()?;
    if object.len() != 1 {
        return None;
    }
    object.get(key)?.get("httpStatusCode")?.as_i64()
}

/// The rule a codex `codexErrorInfo` of a given-up error matches.
fn codex_info(info: &Value) -> Option<Rule> {
    match info.as_str() {
        Some("usageLimitExceeded") => return rule("codex.app.usageLimitExceeded", Tag::Quota),
        Some("serverOverloaded") => return rule("codex.app.serverOverloaded", Tag::Service),
        Some("internalServerError") => return rule(CODEX_INTERNAL, Tag::Service),
        // `unauthorized`, `rateLimitExceeded` and every other string: no recording on the snapshot version, no rule.
        Some(_) => return None,
        None => {}
    }
    if status_of(info, "responseTooManyFailedAttempts") == Some(429) {
        return rule(CODEX_TOO_MANY_429, Tag::Quota);
    }
    // responseTooManyFailedAttempts{5xx}: unrecorded, no rule (S2B2-R-202).
    match status_of(info, "httpConnectionFailed") {
        Some(401 | 403) => rule("codex.app.httpConnectionFailed.401_403", Tag::Auth),
        Some(500..=599) => rule(CODEX_CONNECTION_5XX, Tag::Service),
        _ => None,
    }
}

/// The last assistant message (`message_end`/`turn_end`, role assistant) before frame `i`.
fn pi_last_assistant(frames: &[Value], i: usize) -> Option<&Value> {
    frames[..i].iter().rev().find_map(|f| {
        let kind = f["type"].as_str()?;
        (matches!(kind, "message_end" | "turn_end") && f["message"]["role"] == "assistant")
            .then_some(&f["message"])
    })
}

/// `^(?<code>\d{3}) (?<body>\{.*\})$` of an error text: the code and the parsed body.
fn pi_status(text: &str) -> Option<(u16, Value)> {
    let (code, body) = text.split_at_checked(3)?;
    if !code.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let body = body.strip_prefix(' ')?;
    if !(body.starts_with('{') && body.ends_with('}')) {
        return None;
    }
    Some((code.parse().ok()?, serde_json::from_str(body).ok()?))
}

/// The rule frame `i` of `frames` (one attempt's raw log, in order) matches, if any.
pub fn rule_of(family: Family, frames: &[Value], i: usize) -> Option<Rule> {
    let _ = (family, frames, i);
    None
}

/// An attempt's end as the product records it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Terminal<'a> {
    Settled,
    Cancelled,
    Failed(&'a str),
}

/// The allowed-terminal table (decision 6): whether the product's `terminal` for a turn whose cited fault frame matched
/// `rule` of `family` is one the family's fault handling gives. `Cancelled` (the run cancelled by the driver first) is
/// always allowed; `Settled` never is.
pub fn allowed(family: Family, rule: Rule, terminal: Terminal<'_>) -> bool {
    let _ = (family, rule, terminal);
    false
}

/// A recording a positive row of the rule table cites: family, `<agent>/<version>/<case>` under `_provider-faults`, its
/// raw log, the cited physical line (1-based) and the row's label.
#[derive(Debug, Clone, Copy)]
pub struct Cited {
    pub family: Family,
    pub case: &'static str,
    pub file: &'static str,
    pub line: usize,
    pub tag: Tag,
}

const fn cited(
    family: Family,
    case: &'static str,
    file: &'static str,
    line: usize,
    tag: Tag,
) -> Cited {
    Cited {
        family,
        case,
        file,
        line,
        tag,
    }
}

const CL: Family = Family::Claude;
const CA: Family = Family::CodexAppServer;
const CE: Family = Family::CodexExec;
const PI: Family = Family::Pi;
const OUT: &str = "stdout.jsonl";

/// Every recording the positive rows cite on the snapshot versions (C' `snap-20261205-ac36c23c147a`: claude 2.1.333,
/// codex 0.174.0, pi 1.8.0), at the frame the row names; the backup lines (claude's `result`, codex's `turn/completed`)
/// with it.
pub const CITED: &[Cited] = &[
    cited(
        CL,
        "claude/2.1.333/fault-429-retry-after-long",
        OUT,
        2,
        Tag::Quota,
    ),
    cited(
        CL,
        "claude/2.1.333/fault-429-retry-after-long",
        OUT,
        3,
        Tag::Quota,
    ),
    cited(
        CL,
        "claude/2.1.333/fault-429-retry-after-short",
        OUT,
        4,
        Tag::Quota,
    ),
    cited(
        CL,
        "claude/2.1.333/fault-429-retry-after-short",
        OUT,
        5,
        Tag::Quota,
    ),
    cited(CL, "claude/2.1.333/fault-usage-limit", OUT, 3, Tag::Quota),
    cited(CL, "claude/2.1.333/fault-usage-limit", OUT, 4, Tag::Quota),
    cited(
        CL,
        "claude/2.1.333/fault-503-retry-after-long",
        OUT,
        2,
        Tag::Service,
    ),
    cited(
        CL,
        "claude/2.1.333/fault-503-retry-after-long",
        OUT,
        3,
        Tag::Service,
    ),
    cited(
        CL,
        "claude/2.1.333/fault-unauthenticated",
        OUT,
        2,
        Tag::Auth,
    ),
    cited(
        CL,
        "claude/2.1.333/fault-401-authentication",
        OUT,
        4,
        Tag::Auth,
    ),
    cited(
        CL,
        "claude/2.1.333/fault-401-authentication",
        OUT,
        5,
        Tag::Auth,
    ),
    cited(CL, "claude/2.1.333/fault-403-permission", OUT, 2, Tag::Auth),
    cited(CL, "claude/2.1.333/fault-403-permission", OUT, 3, Tag::Auth),
    cited(
        CA,
        "codex/0.174.0/app-server-fault-usage-limit",
        OUT,
        13,
        Tag::Quota,
    ),
    cited(
        CA,
        "codex/0.174.0/app-server-fault-usage-limit",
        OUT,
        14,
        Tag::Quota,
    ),
    cited(
        CA,
        "codex/0.174.0/app-server-fault-503-retry-after",
        OUT,
        17,
        Tag::Service,
    ),
    cited(
        CA,
        "codex/0.174.0/app-server-fault-503-retry-after",
        OUT,
        18,
        Tag::Service,
    ),
    cited(
        CA,
        "codex/0.174.0/app-server-fault-429-retry-after",
        OUT,
        17,
        Tag::Quota,
    ),
    cited(
        CA,
        "codex/0.174.0/app-server-fault-429-retry-after",
        OUT,
        18,
        Tag::Quota,
    ),
    cited(
        CA,
        "codex/0.174.0/app-server-fault-500-retry-after",
        OUT,
        17,
        Tag::Service,
    ),
    cited(
        CA,
        "codex/0.174.0/app-server-fault-500-retry-after",
        OUT,
        18,
        Tag::Service,
    ),
    cited(
        CA,
        "codex/0.174.0/app-server-fault-502-retry-after",
        OUT,
        17,
        Tag::Service,
    ),
    cited(
        CA,
        "codex/0.174.0/app-server-fault-502-retry-after",
        OUT,
        18,
        Tag::Service,
    ),
    cited(
        CA,
        "codex/0.174.0/app-server-fault-401-invalid-key",
        OUT,
        17,
        Tag::Auth,
    ),
    cited(
        CA,
        "codex/0.174.0/app-server-fault-401-invalid-key",
        OUT,
        18,
        Tag::Auth,
    ),
    cited(
        CA,
        "codex/0.174.0/app-server-fault-unauthenticated",
        OUT,
        21,
        Tag::Auth,
    ),
    cited(
        CA,
        "codex/0.174.0/app-server-fault-unauthenticated",
        OUT,
        22,
        Tag::Auth,
    ),
    cited(
        CE,
        "codex/0.174.0/exec-fault-usage-limit",
        OUT,
        4,
        Tag::Quota,
    ),
    cited(
        CE,
        "codex/0.174.0/exec-fault-unauthenticated",
        OUT,
        13,
        Tag::Auth,
    ),
    cited(PI, "pi/1.8.0/rpc-fault-no-api-key", OUT, 2, Tag::Auth),
    cited(
        PI,
        "pi/1.8.0/rpc-fault-429-retry-after",
        OUT,
        36,
        Tag::Quota,
    ),
    cited(PI, "pi/1.8.0/rpc-fault-usage-limit", OUT, 36, Tag::Quota),
    cited(
        PI,
        "pi/1.8.0/rpc-fault-billing-no-retry",
        OUT,
        12,
        Tag::Quota,
    ),
    cited(
        PI,
        "pi/1.8.0/rpc-fault-503-retry-after",
        OUT,
        36,
        Tag::Service,
    ),
    cited(
        PI,
        "pi/1.8.0/rpc-fault-401-authentication",
        OUT,
        12,
        Tag::Auth,
    ),
    cited(PI, "pi/1.8.0/rpc-fault-403-permission", OUT, 12, Tag::Auth),
    cited(PI, "pi/1.8.0/rpc-fault-402-payment", OUT, 12, Tag::Quota),
];

/// Recorded frames the table's negative and record-only rows cite: none of them is a fault frame (`<dir>` relative to
/// `tests/fixtures/protocol/`).
pub const NEGATIVE: &[(Family, &str, &[usize])] = &[
    (CL, "claude/2.1.318/sigint-cancel", &[3, 8]),
    (
        CL,
        "_provider-faults/claude/2.1.333/fault-usage-limit",
        &[2],
    ),
    (
        CL,
        "_provider-faults/claude/2.1.333/fault-401-authentication",
        &[2, 3],
    ),
    (
        CL,
        "_provider-faults/claude/2.1.333/fault-429-retry-after-short",
        &[2, 3],
    ),
    (
        CA,
        "_provider-faults/codex/0.174.0/app-server-fault-429-retry-after",
        &[11, 12, 13, 14, 15],
    ),
    (
        CA,
        "_provider-faults/codex/0.174.0/app-server-fault-503-retry-after",
        &[11, 12, 13, 14, 15],
    ),
    (
        CA,
        "_provider-faults/codex/0.174.0/app-server-fault-401-invalid-key",
        &[11, 12, 13, 14, 15],
    ),
    (
        CA,
        "_provider-faults/codex/0.174.0/app-server-fault-unauthenticated",
        &[10, 11, 12, 13, 15, 16, 17, 18, 19],
    ),
    (
        CE,
        "_provider-faults/codex/0.174.0/exec-fault-unauthenticated",
        &[3, 4, 5, 6, 7, 8, 9, 10, 11, 12],
    ),
    (
        CE,
        "_provider-faults/codex/0.174.0/exec-fault-usage-limit",
        &[2],
    ),
    (PI, "pi/1.6.0/rpc-abort", &[15, 18, 20]),
    (PI, "pi/1.6.0/rpc-invalid-model", &[5]),
    (
        PI,
        "_provider-faults/pi/1.8.0/rpc-fault-429-retry-after",
        &[10, 11, 12, 13, 20, 21, 28, 29, 34, 35, 37],
    ),
];

/// The frames of a raw log by physical line (the table's numbering); a line that is not JSON reads as `null`.
pub fn frames_of(text: &str) -> Vec<Value> {
    text.strip_suffix('\n')
        .unwrap_or(text)
        .split('\n')
        .map(|line| serde_json::from_str(line).unwrap_or(Value::Null))
        .collect()
}

/// The first fault frame of `frames` (0-based index and rule), scanning in order as the driver tails a log.
pub fn first_fault(family: Family, frames: &[Value]) -> Option<(usize, Rule)> {
    let _ = (family, frames);
    None
}
