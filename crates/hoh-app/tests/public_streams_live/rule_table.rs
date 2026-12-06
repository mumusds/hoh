//! The rule table against its recordings (decision 6, DC-S2-EVIDENCE (1)): every cited frame of a positive row
//! matches with the row's label, the cited negative and record-only frames match nothing, the driver's trigger is
//! the frame where the agent gives up, and synthetic frames serve only as negatives (the unrecorded codex shapes).

use super::faults::{
    CITED, Family, NEGATIVE, Rule, Tag, Terminal, allowed, first_fault, frames_of, rule_of,
};
use serde_json::json;

const PROTOCOL: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../tests/fixtures/protocol");

fn read(rel: &str) -> String {
    std::fs::read_to_string(format!("{PROTOCOL}/{rel}")).unwrap_or_else(|e| panic!("{rel}: {e}"))
}

#[test]
fn rule_table_every_cited_positive_frame_matches_with_its_rows_label() {
    assert!(!CITED.is_empty());
    for c in CITED {
        let frames = frames_of(&read(&format!("_provider-faults/{}/{}", c.case, c.file)));
        let got = rule_of(c.family, &frames, c.line - 1);
        assert_eq!(
            got.map(|r| r.tag),
            Some(c.tag),
            "{}:{} {got:?}",
            c.case,
            c.line
        );
    }
}

#[test]
fn rule_table_negative_and_record_only_frames_match_nothing() {
    for (family, dir, lines) in NEGATIVE {
        let frames = frames_of(&read(&format!("{dir}/stdout.jsonl")));
        for line in *lines {
            assert_eq!(rule_of(*family, &frames, line - 1), None, "{dir}:{line}");
        }
    }
}

#[test]
fn rule_table_the_trigger_is_the_frame_where_the_agent_gives_up() {
    // The first fault frame of each snapshot recording is the cited trigger (S2D-R-556): claude's retries, codex's
    // reconnects and pi's own retries before it match nothing.
    for (family, case, line) in [
        (Family::Claude, "claude/2.1.333/fault-401-authentication", 4),
        (
            Family::Claude,
            "claude/2.1.333/fault-429-retry-after-short",
            4,
        ),
        (
            Family::CodexAppServer,
            "codex/0.174.0/app-server-fault-429-retry-after",
            17,
        ),
        (
            Family::CodexAppServer,
            "codex/0.174.0/app-server-fault-unauthenticated",
            21,
        ),
        (
            Family::CodexExec,
            "codex/0.174.0/exec-fault-unauthenticated",
            13,
        ),
        (Family::Pi, "pi/1.8.0/rpc-fault-429-retry-after", 36),
        (Family::Pi, "pi/1.8.0/rpc-fault-503-retry-after", 36),
    ] {
        let frames = frames_of(&read(&format!("_provider-faults/{case}/stdout.jsonl")));
        assert_eq!(
            first_fault(family, &frames).map(|(i, _)| i + 1),
            Some(line),
            "{case}"
        );
    }
}

#[test]
fn rule_table_unrecorded_shapes_are_no_rule() {
    // S2B2-R-202 and the brief: codex's `unauthorized`, `responseTooManyFailedAttempts{5xx}`, `rateLimitExceeded` and the
    // spend-limit CodexErrorInfo values have no recording on the snapshot version: synthetic frames, negatives only.
    let error = |info: serde_json::Value| json!({"method": "error", "params": {"error": {"message": "x", "codexErrorInfo": info}, "willRetry": false}});
    for info in [
        json!("unauthorized"),
        json!("rateLimitExceeded"),
        json!("spendLimitExceeded"),
        json!("workspaceSpendLimitExceeded"),
        json!({"responseTooManyFailedAttempts": {"httpStatusCode": 503}}),
        json!({"responseTooManyFailedAttempts": {"httpStatusCode": 429}, "other": {}}),
        json!({"httpConnectionFailed": {"httpStatusCode": 429}}),
    ] {
        assert_eq!(
            rule_of(Family::CodexAppServer, &[error(info.clone())], 0),
            None,
            "{info}"
        );
    }
    // codex's own reconnect, and a given-up error with willRetry absent, are not fault frames.
    let mut retry = error(json!("usageLimitExceeded"));
    retry["params"]["willRetry"] = json!(true);
    assert_eq!(rule_of(Family::CodexAppServer, &[retry.clone()], 0), None);
    if let Some(params) = retry["params"].as_object_mut() {
        params.remove("willRetry");
    }
    assert_eq!(rule_of(Family::CodexAppServer, &[retry], 0), None);
    // claude's result by its subtype alone, and claude's `overloaded` (unrecorded), are no rule.
    let result = json!({"type": "result", "subtype": "error_during_execution", "is_error": true});
    assert_eq!(rule_of(Family::Claude, &[result], 0), None);
    let overloaded = json!({"type": "assistant", "error": "overloaded"});
    assert_eq!(rule_of(Family::Claude, &[overloaded], 0), None);
    // pi's 429 of another error type, and an agent_end that will retry.
    let pi = |error: &str, retry: bool| {
        vec![
            json!({"type": "message_end", "message": {"role": "assistant", "stopReason": "error", "errorMessage": error}}),
            json!({"type": "agent_end", "willRetry": retry}),
        ]
    };
    assert_eq!(
        rule_of(
            Family::Pi,
            &pi(r#"429 {"error":{"type":"other"}}"#, false),
            1
        ),
        None
    );
    assert_eq!(
        rule_of(
            Family::Pi,
            &pi(r#"429 {"error":{"type":"rate_limit_error"}}"#, true),
            1
        ),
        None
    );
    assert_eq!(
        rule_of(
            Family::Pi,
            &pi(r#"429 {"error":{"type":"rate_limit_error"}}"#, false),
            1
        )
        .map(|r| r.tag),
        Some(Tag::Quota)
    );
}

#[test]
fn rule_table_allowed_terminals_follow_the_table() {
    let r = |id, tag| Rule { id, tag };
    let too_many = r("codex.app.responseTooManyFailedAttempts.429", Tag::Quota);
    let usage = r("codex.app.usageLimitExceeded", Tag::Quota);
    // `turn failed` only for the recorded object form (rules 501/551).
    assert!(allowed(
        Family::CodexAppServer,
        too_many,
        Terminal::Failed("turn failed")
    ));
    assert!(!allowed(
        Family::CodexAppServer,
        usage,
        Terminal::Failed("turn failed")
    ));
    assert!(!allowed(
        Family::CodexAppServer,
        too_many,
        Terminal::Failed("responseTooManyFailedAttempts")
    ));
    assert!(allowed(
        Family::CodexAppServer,
        usage,
        Terminal::Failed("usageLimitExceeded")
    ));
    // Cancelled is always allowed, Settled never.
    for family in [
        Family::Claude,
        Family::CodexAppServer,
        Family::CodexExec,
        Family::Pi,
    ] {
        assert!(allowed(family, usage, Terminal::Cancelled));
        assert!(!allowed(family, usage, Terminal::Settled));
        assert!(!allowed(
            family,
            usage,
            Terminal::Failed("PROTOCOL_INCOMPLETE")
        ));
        assert!(!allowed(
            family,
            usage,
            Terminal::Failed("DEADLINE_EXCEEDED")
        ));
    }
    let auth = r("claude.assistant.authentication_failed", Tag::Auth);
    assert!(allowed(
        Family::Claude,
        auth,
        Terminal::Failed("BLOCKED_AUTH")
    ));
    assert!(!allowed(Family::Claude, auth, Terminal::Failed("is_error")));
    let quota = r("pi.agent_end.429", Tag::Quota);
    assert!(allowed(
        Family::Pi,
        quota,
        Terminal::Failed("PERMANENT_EXTERNAL")
    ));
}
