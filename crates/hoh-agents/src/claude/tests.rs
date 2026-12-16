//! The argv and verdict rules of the Claude adapter.

use super::*;

const HELP: &str = "Usage: claude [options]\n  -p, --print\n  --output-format <format>  text, json, stream-json\n  --verbose\n  --include-partial-messages\n  --resume [sessionId]\n  --dangerously-skip-permissions\n  --permission-mode <mode>\n";

fn launch() -> Launch {
    Launch {
        program: PathBuf::from("claude"),
        help: HELP.to_owned(),
        cwd: PathBuf::from("/tmp"),
        profile: crate::Profile::Yolo,
        partial: false,
        resume: None,
        model: None,
        root: false,
        // What the probe finds for HELP.
        capabilities: [
            ("structured_events", Some(true)),
            ("partial_messages", Some(true)),
            ("resume", Some(true)),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_owned(), v))
        .collect(),
    }
}

#[test]
fn the_argv_comes_from_the_help_and_never_maps_auto() {
    let a = argv(&launch()).expect("argv");
    assert_eq!(
        a.args,
        [
            "-p",
            "--output-format",
            "stream-json",
            "--verbose",
            YOLO_FLAG
        ]
    );
    assert_eq!(a.capabilities["partial_messages"], true);
    let mut l = launch();
    l.partial = true;
    l.resume = Some("9fcce4a1".to_owned());
    let a = argv(&l).expect("argv");
    assert_eq!(
        a.args,
        [
            "-p",
            "--output-format",
            "stream-json",
            "--verbose",
            PARTIAL_FLAG,
            YOLO_FLAG,
            "--resume",
            "9fcce4a1"
        ]
    );
    assert!(
        !a.args
            .iter()
            .any(|x| x == "--permission-mode" || x == "auto")
    );
    // Partial deltas only when offered; the capability says so.
    l.help = HELP.replace("  --include-partial-messages\n", "");
    let a = argv(&l).expect("argv");
    assert!(!a.args.iter().any(|x| x == PARTIAL_FLAG));
    assert_eq!(a.capabilities["partial_messages"], false);
}

#[test]
fn a_turn_that_cannot_run_as_asked_is_blocked() {
    let blocked = |edit: fn(&mut Launch)| {
        let mut l = launch();
        edit(&mut l);
        argv(&l).expect_err("blocked")
    };
    blocked(|l| l.help = HELP.replace("  --dangerously-skip-permissions\n", ""));
    blocked(|l| l.root = true);
    blocked(|l| l.help = HELP.replace("stream-json", "text, json"));
    blocked(|l| {
        l.help = HELP.replace("  --resume [sessionId]\n", "");
        l.resume = Some("x".to_owned());
    });
    // Without the YOLO profile the bypass flag is neither needed nor added.
    let mut l = launch();
    l.profile = crate::Profile::Plain;
    l.root = true;
    l.help = HELP.replace("  --dangerously-skip-permissions\n", "");
    assert!(!argv(&l).expect("argv").args.iter().any(|x| x == YOLO_FLAG));
}

#[test]
fn only_a_clean_success_settles_and_a_cancel_always_wins() {
    let success = ResultFrame {
        subtype: Some("success".to_owned()),
        is_error: Some(false),
        text: None,
    };
    let ok = Some(Termination::Code(0));
    let clean = Ending {
        result: Some(&success),
        exit: ok,
        ..Ending::default()
    };
    assert_eq!(verdict(&clean), (AttemptState::Settled, None));
    let failed = |reason: &str| (AttemptState::Failed, Some(reason.to_owned()));
    let max_turns = ResultFrame {
        subtype: Some("error_max_turns".to_owned()),
        is_error: Some(true),
        text: None,
    };
    assert_eq!(
        verdict(&Ending {
            result: Some(&max_turns),
            exit: Some(Termination::Code(1)),
            ..clean
        }),
        failed("error_max_turns")
    );
    let error = ResultFrame {
        subtype: Some("success".to_owned()),
        is_error: Some(true),
        text: None,
    };
    let errored = Ending {
        result: Some(&error),
        ..clean
    };
    assert_eq!(verdict(&errored), failed("is_error"));
    assert_eq!(
        verdict(&Ending {
            result: None,
            ..clean
        }),
        failed("PROTOCOL_INCOMPLETE")
    );
    assert_eq!(
        verdict(&Ending {
            exit: Some(Termination::Code(1)),
            ..clean
        }),
        failed("exit code 1")
    );
    assert_eq!(
        verdict(&Ending {
            too_large: true,
            ..clean
        }),
        failed("PROTOCOL_FRAME_TOO_LARGE")
    );
    // A turn stopped by its deadline, or whose raw logs are incomplete, is no success whatever it printed.
    assert_eq!(
        verdict(&Ending {
            deadline: true,
            ..clean
        }),
        failed("DEADLINE_EXCEEDED")
    );
    assert_eq!(
        verdict(&Ending {
            logs_incomplete: true,
            ..clean
        }),
        failed("RAW_LOG_INCOMPLETE")
    );
    // An undelivered prompt spoils a success but does not hide a failure the result names.
    assert_eq!(
        verdict(&Ending {
            prompt_undelivered: true,
            ..clean
        }),
        failed("PROMPT_NOT_DELIVERED")
    );
    assert_eq!(
        verdict(&Ending {
            prompt_undelivered: true,
            ..errored
        }),
        failed("is_error")
    );
    // Claude's own authentication error marker turns a failed turn into BLOCKED_AUTH (recorded case unauthenticated).
    assert_eq!(
        verdict(&Ending {
            auth_failed: true,
            exit: Some(Termination::Code(1)),
            ..errored
        }),
        failed("BLOCKED_AUTH")
    );
    // After SIGINT Claude still prints result(error_during_execution) and exits 0: cancelled all the same, and a cancel
    // wins over every other cause.
    let interrupted = ResultFrame {
        subtype: Some("error_during_execution".to_owned()),
        is_error: Some(true),
        text: None,
    };
    for ending in [
        Ending {
            result: Some(&interrupted),
            ..clean
        },
        clean,
        Ending {
            too_large: true,
            deadline: true,
            logs_incomplete: true,
            prompt_undelivered: true,
            auth_failed: true,
            result: None,
            exit: None,
            ..clean
        },
    ] {
        assert_eq!(
            verdict(&Ending {
                cancelled: true,
                ..ending
            }),
            (AttemptState::Cancelled, None)
        );
    }
}

#[test]
fn a_chosen_model_is_passed_only_where_the_help_offers_it() {
    // docs/adr/ADR-022.md decision 14 (REQ-018: a binding's model): `--model` from the help, never assumed.
    let mut l = launch();
    l.help = format!("{HELP}  --model <model>\n");
    l.model = Some("m-test".to_owned());
    let args = argv(&l).expect("argv").args;
    assert_eq!(args[args.len() - 2..], ["--model", "m-test"]);
    l.help = HELP.to_owned();
    assert_eq!(
        argv(&l).expect_err("blocked"),
        Blocked("claude --help offers no --model".to_owned())
    );
    l.model = None;
    assert!(!argv(&l).expect("argv").args.iter().any(|x| x == "--model"));
}

#[test]
fn a_sessions_capabilities_are_those_its_argv_gives() {
    // docs/adr/ADR-022.md decision 9: the binder records what a turn of this launch would have.
    let l = launch();
    assert_eq!(
        session_capabilities(&l),
        Ok(argv(&l).expect("argv").capabilities)
    );
    let mut blocked = launch();
    blocked.help = HELP.replace("stream-json", "text, json");
    assert!(session_capabilities(&blocked).is_err());
}

#[test]
fn a_yolo_session_runs_commands_where_the_probe_found_it() {
    // docs/adr/ADR-030.md decision 12: the adapter runs commands under the YOLO profile only, and the session has
    // what the probe found (left out where it could not tell).
    for (probed, profile, expected) in [
        (Some(true), crate::Profile::Yolo, Some(true)),
        (Some(false), crate::Profile::Yolo, Some(false)),
        (None, crate::Profile::Yolo, None),
        (Some(true), crate::Profile::Plain, Some(false)),
    ] {
        let mut l = launch();
        l.capabilities
            .insert("command_execution".to_owned(), probed);
        l.profile = profile;
        let caps = session_capabilities(&l).expect("capabilities");
        assert_eq!(
            caps.get("command_execution").and_then(Value::as_bool),
            expected,
            "probed {probed:?}, profile {profile:?}: {caps}"
        );
    }
}

/// The frames of a turn as Claude's stdout.
fn stdout(frames: &[Value]) -> Vec<u8> {
    frames
        .iter()
        .flat_map(|f| format!("{f}\n").into_bytes())
        .collect()
}

/// When a turn of `frames` says the limit it failed on lifts: its replay's [`Driven::retry_at`].
fn retry_at(frames: &[Value]) -> Option<std::time::SystemTime> {
    judged(&stdout(frames)).ok()?.0.retry_at()
}

fn at(secs: u64) -> Option<std::time::SystemTime> {
    Some(std::time::UNIX_EPOCH + Duration::from_secs(secs))
}

const INIT: &str = r#"{"type":"system","subtype":"init","session_id":"sid","model":"m"}"#;

fn init() -> Value {
    serde_json::from_str(INIT).expect("init")
}

fn limit_event(status: &str, resets_at: Value) -> Value {
    json!({"type": "rate_limit_event", "rate_limit_info": {"status": status, "resetsAt": resets_at,
           "rateLimitType": "five_hour"}, "session_id": "sid"})
}

/// The API-error assistant frame of a 429: `typed` adds the @internal typed kind and its parameters.
fn limit_error(error: &str, typed: Option<(&str, Value)>) -> Value {
    let mut frame = json!({"type": "assistant", "parent_tool_use_id": null, "session_id": "sid", "error": error,
                           "is_api_error_message": true, "api_error_status": 429,
                           "message": {"role": "assistant", "content": [{"type": "text", "text": "API Error"}]}});
    if let Some((kind, resets_at)) = typed {
        frame["api_error"] = json!(kind);
        frame["api_error_params"] =
            json!({"rate_limit_info": {"status": "rejected", "resetsAt": resets_at}});
    }
    frame
}

fn failed_result() -> Value {
    json!({"type": "result", "subtype": "success", "is_error": true, "api_error_status": 429,
           "terminal_reason": "api_error", "result": "API Error", "session_id": "sid"})
}

fn settled_result() -> Value {
    json!({"type": "result", "subtype": "success", "is_error": false, "result": "ok", "session_id": "sid"})
}

#[test]
fn a_failed_turns_usage_limit_says_when_it_lifts() {
    // M2T07R-256 (REQ-042 behaviour 1): the error frame's own record of a usage limit (@internal fields) gives the
    // reset; without a typed kind the turn's last rejected rate_limit_event (public) does.
    let typed = limit_error("rate_limit", Some(("usage_limit_reached", json!(2_000))));
    let event = limit_event("rejected", json!(1_000));
    assert_eq!(
        retry_at(&[init(), event.clone(), typed.clone(), failed_result()]),
        at(2_000)
    );
    assert_eq!(retry_at(&[init(), typed, failed_result()]), at(2_000));
    let untyped = limit_error("rate_limit", None);
    assert_eq!(
        retry_at(&[init(), event.clone(), untyped.clone(), failed_result()]),
        at(1_000)
    );
    // A plain 429 (an API key, a throttle): nothing says when.
    assert_eq!(retry_at(&[init(), untyped.clone(), failed_result()]), None);
    // A limit that was lifted again, by a later event, no longer says when.
    assert_eq!(
        retry_at(&[
            init(),
            event.clone(),
            limit_event("allowed", json!(1_000)),
            untyped.clone(),
            failed_result()
        ]),
        None
    );
    // A typed kind that is not a usage limit (credits, an entitlement) is not lifted by time.
    let credits = limit_error(
        "rate_limit",
        Some(("model_requires_usage_credits", json!(2_000))),
    );
    assert_eq!(
        retry_at(&[init(), event.clone(), credits, failed_result()]),
        None
    );
    // Another error (a 503) is no limit.
    assert_eq!(
        retry_at(&[
            init(),
            event,
            limit_error("server_error", None),
            failed_result()
        ]),
        None
    );
}

#[test]
fn only_a_turn_that_failed_on_the_limit_carries_its_reset() {
    let typed = limit_error("rate_limit", Some(("usage_limit_reached", json!(2_000))));
    // Settled after all (a fallback model, a retry that worked).
    assert_eq!(retry_at(&[init(), typed.clone(), settled_result()]), None);
    // The conversation went on after the limit: a later main-thread message without an error.
    let reply = json!({"type": "assistant", "parent_tool_use_id": null, "session_id": "sid", "message": {"role": "assistant"}});
    assert_eq!(
        retry_at(&[init(), typed.clone(), reply, failed_result()]),
        None
    );
    // A subagent's frame is not the turn's.
    let mut sub = typed.clone();
    sub["parent_tool_use_id"] = json!("toolu_1");
    assert_eq!(retry_at(&[init(), sub, failed_result()]), None);
    // A stream cut short before the result, and a cancel, end otherwise.
    assert_eq!(retry_at(&[init(), typed.clone()]), None);
    let mut cancelled = stdout(&[init(), typed]);
    cancelled.extend_from_slice(format!("{}\n", crate::adapter::REPLAY_CANCEL).as_bytes());
    cancelled.extend_from_slice(&stdout(&[failed_result()]));
    assert_eq!(
        judged(&cancelled).ok().and_then(|(d, _)| d.retry_at()),
        None
    );
}

#[test]
fn a_rejected_event_counts_only_for_the_failure_it_came_with() {
    // RA-04 (M2T07R-256 review): a successful main-thread message after a rejected account-wide rate_limit_event (five
    // hours) shows the limit no longer held; a later untyped 429 is a new failure that event says nothing about
    // (Codex's replay: rejected, success, untyped 429, failed result). A rejected event after the success does count.
    let event = limit_event("rejected", json!(1_000));
    let untyped = limit_error("rate_limit", None);
    let reply = json!({"type": "assistant", "parent_tool_use_id": null, "session_id": "sid",
                       "message": {"role": "assistant", "model": "m", "content": [{"type": "text", "text": "ok"}]}});
    assert_eq!(
        retry_at(&[
            init(),
            event.clone(),
            reply.clone(),
            untyped.clone(),
            failed_result()
        ]),
        None
    );
    assert_eq!(
        retry_at(&[init(), reply, event, untyped, failed_result()]),
        at(1_000)
    );
}

#[test]
fn only_a_success_of_the_same_thread_and_limit_clears_a_rejected_event() {
    // RA-103 (M2T07R-256 review round 2; design correction rule 4): a subagent's success never clears the main
    // thread's evidence (it may run another model: Codex's replay, seven_day_opus rejected, a Sonnet subagent's
    // success, an untyped 429); a model limit is cleared only by a main-thread success of the model it was recorded
    // under. RA-04's "a subagent's success clears it" was the wrong expectation.
    let opus = json!({"type": "system", "subtype": "init", "session_id": "sid", "model": "claude-opus-5-5"});
    let weekly_opus = json!({"type": "rate_limit_event", "rate_limit_info": {"status": "rejected",
                             "resetsAt": 1_000, "rateLimitType": "seven_day_opus"}, "session_id": "sid"});
    let success = |parent: Value, model: &str| {
        json!({"type": "assistant", "parent_tool_use_id": parent, "session_id": "sid",
               "message": {"role": "assistant", "model": model, "content": [{"type": "text", "text": "ok"}]}})
    };
    let untyped = limit_error("rate_limit", None);
    for (frame, kept) in [
        (success(json!("toolu_1"), "claude-sonnet-5-5"), true),
        (success(json!("toolu_1"), "claude-opus-5-5"), true),
        (success(Value::Null, "claude-sonnet-5-5"), true),
        (success(Value::Null, "claude-opus-5-5"), false),
    ] {
        assert_eq!(
            retry_at(&[
                opus.clone(),
                weekly_opus.clone(),
                frame.clone(),
                untyped.clone(),
                failed_result()
            ]),
            if kept { at(1_000) } else { None },
            "{frame}"
        );
    }
    // An account-wide limit (five hours) is cleared by any main-thread success, but not by a subagent's.
    let five_hours = limit_event("rejected", json!(1_000));
    assert_eq!(
        retry_at(&[
            opus.clone(),
            five_hours.clone(),
            success(json!("toolu_1"), "claude-opus-5-5"),
            untyped.clone(),
            failed_result()
        ]),
        at(1_000)
    );
    assert_eq!(
        retry_at(&[
            opus,
            five_hours,
            success(Value::Null, "claude-sonnet-5-5"),
            untyped,
            failed_result()
        ]),
        None
    );
}

#[test]
fn a_reset_that_is_no_instant_is_none() {
    for resets_at in [
        json!(0),
        json!(-5),
        json!(1.5),
        json!("2000"),
        json!(null),
        json!(u64::MAX),
    ] {
        let typed = limit_error(
            "rate_limit",
            Some(("usage_limit_reached", resets_at.clone())),
        );
        assert_eq!(
            retry_at(&[init(), typed, failed_result()]),
            None,
            "{resets_at}"
        );
        let untyped = limit_error("rate_limit", None);
        assert_eq!(
            retry_at(&[
                init(),
                limit_event("rejected", resets_at.clone()),
                untyped,
                failed_result()
            ]),
            None,
            "{resets_at}"
        );
    }
}

/// The provider-fault recordings of claude 2.1.325 (tests/fixtures/protocol/_provider-faults, record_faults.py).
fn fault(case: &str) -> (Vec<u8>, Value) {
    let dir = format!(
        "{}/../../tests/fixtures/protocol/_provider-faults/claude/2.1.325/{case}",
        env!("CARGO_MANIFEST_DIR")
    );
    let stdout = std::fs::read(format!("{dir}/stdout.jsonl")).expect("stdout.jsonl");
    let meta = serde_json::from_slice(&std::fs::read(format!("{dir}/meta.json")).expect("meta"))
        .expect("meta.json");
    (stdout, meta)
}

#[test]
fn the_recorded_usage_limit_says_when_it_lifts_and_a_recorded_retry_after_does_not() {
    // M2T07R-256: a subscriber's 5-hour limit carries the reset the fake provider sent; a 429 or 503 with a Retry-After
    // reaches the stream with no value at all (Claude waits a short one itself and drops a long one).
    let (bytes, meta) = fault("fault-usage-limit");
    let sent = meta["provider"]["requests"][0]["headers"]["anthropic-ratelimit-unified-reset"]
        .as_str()
        .and_then(|s| s.parse::<u64>().ok())
        .expect("the reset sent");
    let (driven, _) = judged(&bytes).expect("judged");
    assert_eq!(driven.verdict().0, AttemptState::Failed);
    assert_eq!(driven.retry_at(), at(sent));
    for case in [
        "fault-429-retry-after-long",
        "fault-429-retry-after-short",
        "fault-503-retry-after-long",
    ] {
        let (driven, _) = judged(&fault(case).0).expect("judged");
        assert_eq!(driven.verdict().0, AttemptState::Failed, "{case}");
        assert_eq!(driven.retry_at(), None, "{case}");
    }
}

/// The recorded claude 2.1.318 help (the read-only profile's declarations, docs/adr/ADR-032.md decision 3).
const RECORDED_HELP: &str =
    include_str!("../../../../tests/fixtures/protocol/claude/2.1.318/help.txt");

fn read_only_launch() -> Launch {
    Launch {
        help: RECORDED_HELP.to_owned(),
        profile: crate::Profile::ReadOnly,
        ..launch()
    }
}

/// `help` without the declaration line of `flag` (its description lines stay, as another option's text).
fn without_declaration(help: &str, flag: &str) -> String {
    help.lines()
        .filter(|line| crate::adapter::declared(line).is_none_or(|names| !names.contains(&flag)))
        .map(|line| format!("{line}\n"))
        .collect()
}

#[test]
fn the_read_only_argv_is_decision_3s_row() {
    // ADR-032 decision 3: the read-only profile replaces only where the YOLO flag stands; the rest is today's rules.
    let a = argv(&read_only_launch()).expect("argv");
    assert_eq!(
        a.args,
        [
            "-p",
            "--output-format",
            "stream-json",
            "--verbose",
            "--tools",
            "Read,Grep,Glob",
            "--allowedTools",
            "Read,Grep,Glob",
            "--permission-mode",
            "dontAsk",
            "--strict-mcp-config"
        ]
    );
    let mut l = read_only_launch();
    l.partial = true;
    l.resume = Some("9fcce4a1".to_owned());
    l.model = Some("opus".to_owned());
    assert_eq!(
        argv(&l).expect("argv").args,
        [
            "-p",
            "--output-format",
            "stream-json",
            "--verbose",
            PARTIAL_FLAG,
            "--tools",
            "Read,Grep,Glob",
            "--allowedTools",
            "Read,Grep,Glob",
            "--permission-mode",
            "dontAsk",
            "--strict-mcp-config",
            "--resume",
            "9fcce4a1",
            "--model",
            "opus"
        ]
    );
    assert!(!argv(&l).expect("argv").args.iter().any(|x| x == YOLO_FLAG));
}

#[test]
fn the_read_only_profile_is_blocked_without_any_of_its_options() {
    // ADR-032 decision 2: no fallback; each missing declaration (one change to the recorded help) blocks, naming it.
    for (help, missing) in [
        (without_declaration(RECORDED_HELP, "--tools"), "--tools"),
        (
            without_declaration(RECORDED_HELP, "--allowedTools"),
            "--allowedTools",
        ),
        (
            without_declaration(RECORDED_HELP, "--strict-mcp-config"),
            "--strict-mcp-config",
        ),
        (
            without_declaration(RECORDED_HELP, "--permission-mode"),
            "--permission-mode",
        ),
        (RECORDED_HELP.replace("\"dontAsk\", ", ""), "dontAsk"),
    ] {
        let l = Launch {
            help,
            ..read_only_launch()
        };
        assert!(
            matches!(argv(&l), Err(Blocked(ref why)) if why.contains(missing)),
            "{missing}: {:?}",
            argv(&l)
        );
    }
}

#[test]
fn the_read_only_profile_runs_as_root_and_the_yolo_profile_does_not() {
    let l = Launch {
        root: true,
        ..read_only_launch()
    };
    assert!(argv(&l).is_ok());
    let l = Launch {
        profile: crate::Profile::Yolo,
        ..l
    };
    assert!(matches!(argv(&l), Err(Blocked(why)) if why.contains("root")));
}

#[test]
fn a_read_only_turn_records_the_session_a_yolo_turn_records() {
    // ADR-032 decision 4: the session row says which profiles the session can start in, whatever the turn's profile,
    // so a Commander's session stays fresh; read_only_workspace is what the probe found, where the read-only argv
    // builds for this help.
    let probed: crate::capabilities::Probed = [
        ("structured_events", Some(true)),
        ("resume", Some(true)),
        ("command_execution", Some(true)),
        ("read_only_workspace", Some(true)),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_owned(), v))
    .collect();
    let read_only = Launch {
        capabilities: probed.clone(),
        ..read_only_launch()
    };
    let yolo = Launch {
        profile: crate::Profile::Yolo,
        ..read_only.clone()
    };
    let caps = session_capabilities(&read_only).expect("capabilities");
    assert_eq!(caps, session_capabilities(&yolo).expect("capabilities"));
    assert_eq!(caps["read_only_workspace"], true, "{caps}");
    assert_eq!(caps["command_execution"], true, "{caps}");
    let without = Launch {
        help: without_declaration(RECORDED_HELP, "--strict-mcp-config"),
        ..yolo
    };
    let caps = session_capabilities(&without).expect("capabilities");
    assert_eq!(caps["read_only_workspace"], false, "{caps}");
}

/// A committed S0 excerpt (docs/adr/ADR-032.md): its stdout without the header line, and its observations.
fn excerpt(case: &str) -> (Vec<u8>, Value) {
    let base = format!(
        "{}/../../tests/fixtures/commander-readonly/excerpts/claude/{case}",
        env!("CARGO_MANIFEST_DIR")
    );
    let stdout = std::fs::read_to_string(format!("{base}.stdout.excerpt.jsonl")).expect("excerpt");
    let meta: Value =
        serde_json::from_str(&std::fs::read_to_string(format!("{base}.meta.json")).expect("meta"))
            .expect("JSON");
    let frames: String = stdout.lines().skip(1).map(|l| format!("{l}\n")).collect();
    (frames.into_bytes(), meta["observations"].clone())
}

#[test]
fn the_replay_of_a_recorded_read_only_turn_settles_with_its_decision_block() {
    // ADR-032 design correction 7: the judge's facts are this adapter's replay of the recording, with the observations
    // recorded with it.
    for case in ["ro-new", "ro-resumed", "control"] {
        let (stdout, observed) = excerpt(case);
        let facts = replay_facts(&stdout, &observed);
        assert_eq!(
            facts.state,
            AttemptState::Settled,
            "{case}: {:?}",
            facts.failure
        );
        assert!(
            facts
                .final_text
                .as_deref()
                .is_some_and(|t| t.contains("```hoh-decisions")),
            "{case}"
        );
        assert!(facts.native_session.is_some(), "{case}");
        assert_eq!(facts.sent, None);
    }
    let (stdout, observed) = excerpt("ro-new");
    let mut changed = observed.clone();
    changed["prompt_fed"] = json!(false);
    let facts = replay_facts(&stdout, &changed);
    assert_eq!(
        (facts.state, facts.failure.as_deref()),
        (AttemptState::Failed, Some("PROMPT_NOT_DELIVERED"))
    );
    let mut changed = observed.clone();
    changed["logs_complete"] = json!(false);
    assert_eq!(
        replay_facts(&stdout, &changed).failure.as_deref(),
        Some("RAW_LOG_INCOMPLETE")
    );
    let mut changed = observed.clone();
    changed["exit"]["returncode"] = json!(1);
    assert_eq!(replay_facts(&stdout, &changed).state, AttemptState::Failed);
    let mut changed = observed;
    changed.as_object_mut().expect("object").remove("version");
    let facts = replay_facts(&stdout, &changed);
    assert!(
        facts
            .failure
            .as_deref()
            .is_some_and(|f| f.starts_with(crate::observed::NOT_OBSERVED))
    );
}

fn frames(values: &[Value]) -> Vec<u8> {
    values
        .iter()
        .map(|frame| format!("{frame}\n"))
        .collect::<String>()
        .into_bytes()
}

/// The tokens `tokens()` (hoh-core `consult::bounds`) counts of a usage: the totals-only shape, or Claude's four fields.
/// The expected constants below are derived in the comments, not by calling this on the adapter's output before the
/// assertion.
fn claude_fields(usage: &Value) -> f64 {
    if let Some(total) = usage.pointer("/total/totalTokens") {
        return total.as_f64().unwrap_or(-1.0);
    }
    [
        "input_tokens",
        "output_tokens",
        "cache_creation_input_tokens",
        "cache_read_input_tokens",
    ]
    .iter()
    .map(|key| usage.get(*key).and_then(Value::as_f64).unwrap_or(0.0))
    .sum()
}

/// BNTK-R-100. Recorded process b554e323 (claude -p, two results, sub-agent). The adapter keeps
/// the last `result.usage`. Hand sum of that object:
/// 4 + 1560 + 5228 + 600930 = 607722.
/// The invocation's cumulative is the last result's modelUsage total, recorded as 153407819.
/// The per-model split was not in the evidence; the four fields below are the field-wise sum of
/// the two recorded result.usage objects, which equals that total:
/// input 764+4 = 768, output 265719+1560 = 267279,
/// cache_creation 587366+5228 = 592594, cache_read 151946248+600930 = 152547178,
/// 768 + 267279 + 592594 + 152547178 = 153407819.
#[test]
fn a_multi_result_process_counts_the_invocation_not_the_last_turn() {
    let bytes = frames(&[
        json!({"type": "system", "subtype": "init", "session_id": "s", "model": "m"}),
        json!({"type": "result", "subtype": "success", "is_error": false, "result": "one",
               "session_id": "s", "total_cost_usd": 1.0,
               "usage": {"input_tokens": 764, "output_tokens": 265719,
                         "cache_creation_input_tokens": 587366,
                         "cache_read_input_tokens": 151946248}}),
        json!({"type": "result", "subtype": "success", "is_error": false, "result": "two",
        "session_id": "s", "total_cost_usd": 1.1,
        "usage": {"input_tokens": 4, "output_tokens": 1560,
                  "cache_creation_input_tokens": 5228,
                  "cache_read_input_tokens": 600930},
        "modelUsage": {"claude": {
            "inputTokens": 768, "outputTokens": 267279,
            "cacheCreationInputTokens": 592594, "cacheReadInputTokens": 152547178
        }}}),
    ]);
    let (driven, _) = judged(&bytes).expect("judged");
    let kept = driven.usage.expect("usage");
    assert_eq!(
        claude_fields(&kept),
        153_407_819.0,
        "kept the last turn {kept}; the invocation cumulative is 153407819"
    );
}

/// BNTK-R-100. One result whose modelUsage exceeds result.usage (recorded process c7581c02:
/// result.usage total 44020937, modelUsage total 76651944). The per-field split was not recorded;
/// each total is placed in the input field so the four-field sum equals the recorded total.
#[test]
fn a_single_result_with_a_subagent_counts_model_usage() {
    let bytes = frames(&[
        json!({"type": "system", "subtype": "init", "session_id": "s", "model": "m"}),
        json!({"type": "result", "subtype": "success", "is_error": false, "result": "ok",
        "session_id": "s", "total_cost_usd": 1.0,
        "usage": {"input_tokens": 44020937, "output_tokens": 0,
                  "cache_creation_input_tokens": 0, "cache_read_input_tokens": 0},
        "modelUsage": {"claude": {
            "inputTokens": 76651944, "outputTokens": 0,
            "cacheCreationInputTokens": 0, "cacheReadInputTokens": 0
        }}}),
    ]);
    let (driven, _) = judged(&bytes).expect("judged");
    let kept = driven.usage.expect("usage");
    assert_eq!(
        claude_fields(&kept),
        76_651_944.0,
        "kept result.usage {kept}; modelUsage of this invocation is 76651944"
    );
}

/// BNTK-R-100. A last result that is an error with all-zero usage must not replace an earlier
/// cumulative, and must not count as 0. The earlier cumulative is the first result.usage of the
/// recorded two-result process (the zero-result processes' earlier field splits were not in the
/// evidence). Hand sum: 764 + 265719 + 587366 + 151946248 = 152800097.
/// The zero object is the shape claude-zero-result.txt records (kept 0, modelUsage models 0).
#[test]
fn a_zero_usage_error_keeps_the_earlier_cumulative() {
    let bytes = frames(&[
        json!({"type": "system", "subtype": "init", "session_id": "s", "model": "m"}),
        json!({"type": "result", "subtype": "success", "is_error": false, "result": "one",
        "session_id": "s", "total_cost_usd": 1.0,
        "usage": {"input_tokens": 764, "output_tokens": 265719,
                  "cache_creation_input_tokens": 587366,
                  "cache_read_input_tokens": 151946248},
        "modelUsage": {"claude": {
            "inputTokens": 764, "outputTokens": 265719,
            "cacheCreationInputTokens": 587366, "cacheReadInputTokens": 151946248
        }}}),
        json!({"type": "result", "subtype": "error_during_execution", "is_error": true,
               "session_id": "s", "total_cost_usd": 0,
               "usage": {"input_tokens": 0, "output_tokens": 0,
                         "cache_creation_input_tokens": 0, "cache_read_input_tokens": 0},
               "modelUsage": {}}),
    ]);
    let (driven, _) = judged(&bytes).expect("judged");
    let kept = driven.usage.expect("usage");
    assert_eq!(
        claude_fields(&kept),
        152_800_097.0,
        "a zero-usage last result counted {kept}; the earlier cumulative is 152800097"
    );
}

/// BNTK-R-100 / T3. A result with no cumulative usage at all is unknown, not zero. Counting 0
/// admits the next attempt (ADR-037).
#[test]
fn a_result_with_no_cumulative_usage_stays_unknown() {
    let bytes = frames(&[
        json!({"type": "system", "subtype": "init", "session_id": "s", "model": "m"}),
        json!({"type": "result", "subtype": "error_during_execution", "is_error": true,
               "session_id": "s", "total_cost_usd": 0,
               "usage": {"input_tokens": 0, "output_tokens": 0,
                         "cache_creation_input_tokens": 0, "cache_read_input_tokens": 0},
               "modelUsage": {}}),
    ]);
    let (driven, _) = judged(&bytes).expect("judged");
    assert!(
        driven.usage.is_none(),
        "an all-zero result counted as usage {:?}; no cumulative usage is unknown",
        driven.usage
    );
}

/// T3, BNTK-R-207. The recorded `resume` of claude 2.1.318, verbatim: modelUsage is 6 + 30 + 24675 + 9504 = 34215 and
/// total_cost_usd 0.081591, both including the first turn. The adapter hands the session's totals to the store to reduce;
/// a fresh process with the same frames used them all.
#[test]
fn a_resumed_claude_session_marks_the_session_cumulative() {
    const SESSION: &str = "45cc4ead-f19d-499e-bc42-a8a5074d49c0";
    let bytes =
        include_bytes!("../../../../tests/fixtures/protocol/claude/2.1.318/resume/stdout.jsonl");
    let (driven, _) = judged(bytes).expect("judged");
    let native = |baseline: &str| {
        json!({"id": SESSION, "scale": "claude_model_usage", "total_tokens": 34_215, "total_cost_usd": 0.081591,
               "clean_exit": true, "baseline": baseline})
    };
    assert_eq!(
        super::usage_for_attempt(&driven, Some(SESSION), "2.1.318"),
        Some(json!({"native": native("predecessor")}))
    );
    assert_eq!(
        super::usage_for_attempt(&driven, None, "2.1.318"),
        Some(json!({
            "total": {"totalTokens": 34_215}, "reported_cost_usd": 0.081591, "native": native("none"),
        }))
    );
}

// DC-TOKACCT Amendment 1 (BNTK-R-203, R-205, R-207).

/// What `tokens()` reads of a process's usage (`None`: unknown).
fn counted(usage: Option<&Value>) -> Option<f64> {
    usage.map(claude_fields)
}

/// The stdout of a recorded provider fault, `<claude version>/<case>`.
fn recorded_fault(case: &str) -> Vec<u8> {
    std::fs::read(format!(
        "{}/../../tests/fixtures/protocol/_provider-faults/claude/{case}/stdout.jsonl",
        env!("CARGO_MANIFEST_DIR")
    ))
    .expect("stdout.jsonl")
}

/// BNTK-R-205, T12. A request the provider refused used nothing, and the adapter types it: the recorded 429 and usage
/// limit processes print one result, an error, with `modelUsage: {}`, every usage counter 0 and `total_cost_usd: 0`,
/// after a main-thread assistant frame `error: "rate_limit"`. That is a measured 0, so that the wait for the reset
/// (owner, 2026-11-16) is not replaced by a stop of the consult for an unknown consumption.
#[test]
fn a_rejected_request_that_used_nothing_counts_zero() {
    for version in ["2.1.325", "2.1.333"] {
        for fault in [
            "fault-429-retry-after-long",
            "fault-429-retry-after-short",
            "fault-usage-limit",
        ] {
            let case = format!("{version}/{fault}");
            let (driven, _) = judged(&recorded_fault(&case)).expect("judged");
            assert_eq!(counted(driven.usage.as_ref()), Some(0.0), "{case}");
            assert_eq!(driven.cost, Some(0.0), "{case} prints total_cost_usd 0");
        }
    }
}

/// T12. A failure the adapter has no rejection type for stays unknown, though it printed the same zeros: a 503 (recorded
/// as `error: "server_error"`), a refused or a missing login.
#[test]
fn an_all_zero_error_without_a_rejection_type_stays_unknown() {
    for case in [
        "2.1.325/fault-503-retry-after-long",
        "2.1.333/fault-503-retry-after-long",
        "2.1.333/fault-401-authentication",
        "2.1.333/fault-403-permission",
        "2.1.333/fault-unauthenticated",
    ] {
        let (driven, _) = judged(&recorded_fault(case)).expect("judged");
        assert_eq!(counted(driven.usage.as_ref()), None, "{case}");
    }
}

/// T12. A rejection is a measured 0 only for a process that used nothing. Synthetic: the recorded 429 process with one
/// more frame. After an assistant message that used 3 + 5 = 8 tokens, the rejected turn's zeros say nothing of them;
/// after a result whose modelUsage is 10 + 20 + 30 + 40 = 100, the 100 stand.
#[test]
fn a_rejection_after_real_usage_is_no_zero() {
    let recorded = recorded_fault("2.1.325/fault-429-retry-after-long");
    let init = recorded
        .split_inclusive(|b| *b == b'\n')
        .position(|line| {
            serde_json::from_slice::<Value>(line)
                .is_ok_and(|f| f["type"] == "system" && f["subtype"] == "init")
        })
        .expect("an init frame");
    let with = |extra: Value| {
        let mut bytes = Vec::new();
        for (at, line) in recorded.split_inclusive(|b| *b == b'\n').enumerate() {
            bytes.extend_from_slice(line);
            if at == init {
                bytes.extend(format!("{extra}\n").into_bytes());
            }
        }
        judged(&bytes).expect("judged").0
    };
    let used = with(json!({
        "type": "assistant", "parent_tool_use_id": null,
        "message": {"model": "m", "content": [], "usage": {"input_tokens": 3, "output_tokens": 5}}
    }));
    assert_eq!(counted(used.usage.as_ref()), None, "8 tokens were used");
    let settled = with(json!({
        "type": "result", "subtype": "success", "is_error": false, "result": "ok", "total_cost_usd": 0.5,
        "modelUsage": {"m": {"inputTokens": 10, "outputTokens": 20,
                             "cacheReadInputTokens": 30, "cacheCreationInputTokens": 40}}
    }));
    assert_eq!(counted(settled.usage.as_ref()), Some(100.0));
}

/// T12. A rejected `rate_limit_event` types the failure it came with too, unless the turn's last error says it failed on
/// something else. Synthetic: the recorded usage-limit process without its assistant error frame, then with that frame's
/// `error` changed to the recorded 503's `server_error`.
#[test]
fn a_rejected_limit_event_counts_zero_unless_the_turn_failed_otherwise() {
    let recorded = recorded_fault("2.1.333/fault-usage-limit");
    let mut lines: Vec<Value> = recorded
        .split(|b| *b == b'\n')
        .filter(|line| !line.is_empty())
        .map(|line| serde_json::from_slice(line).expect("a frame"))
        .collect();
    let error = lines
        .iter()
        .position(|frame| frame["type"] == "assistant" && frame["error"] == "rate_limit")
        .expect("the error frame");
    lines[error]["error"] = json!("server_error");
    let (otherwise, _) = judged(&frames(&lines)).expect("judged");
    assert_eq!(counted(otherwise.usage.as_ref()), None, "a server error");
    lines.remove(error);
    let (event, _) = judged(&frames(&lines)).expect("judged");
    assert_eq!(counted(event.usage.as_ref()), Some(0.0), "the event alone");
}

/// BNTK-R-203, T3. Every model's tokens count, and the ephemeral fields, which repeat the cache creation, do not.
/// Synthetic (no recording has two models); the fields are those of the recorded 2.1.318 results.
/// big: 2 + 15 + 11269 + 5800 = 17086; small: 100 + 20 + 3 + 4 = 127; together 17213. Adding the ephemeral fields
/// would give 17213 + 5800 + 4 = 23017.
#[test]
fn every_models_tokens_count_once() {
    let bytes = frames(&[
        json!({"type": "system", "subtype": "init", "session_id": "s", "model": "big"}),
        json!({"type": "result", "subtype": "success", "is_error": false, "result": "ok",
        "session_id": "s", "total_cost_usd": 0.05,
        "modelUsage": {
            "big": {"inputTokens": 2, "outputTokens": 15, "cacheReadInputTokens": 11269,
                    "cacheCreationInputTokens": 5800, "cacheCreationEphemeral1hInputTokens": 5800,
                    "cacheCreationEphemeral5mInputTokens": 0},
            "small": {"inputTokens": 100, "outputTokens": 20, "cacheReadInputTokens": 3,
                      "cacheCreationInputTokens": 4, "cacheCreationEphemeral1hInputTokens": 0,
                      "cacheCreationEphemeral5mInputTokens": 4}
        }}),
    ]);
    let (driven, _) = judged(&bytes).expect("judged");
    assert_eq!(counted(driven.usage.as_ref()), Some(17_213.0));
}

// DC-TOKACCT Amendment 3 (BNTK-R-302, R-303): the measured 0 of refused requests.

/// The frames of a recorded provider fault, and where its assistant error frame is.
fn fault_frames(case: &str) -> (Vec<Value>, usize) {
    let lines: Vec<Value> = recorded_fault(case)
        .split(|b| *b == b'\n')
        .filter(|line| !line.is_empty())
        .map(|line| serde_json::from_slice(line).expect("a frame"))
        .collect();
    let error = lines
        .iter()
        .position(|frame| frame["type"] == "assistant" && frame["error"] == "rate_limit")
        .expect("the error frame");
    (lines, error)
}

/// BNTK-R-302 (the reviewer's rv3_stale_rejection), T21. Each error result needs its own evidence that the provider
/// refused it. Synthetic: the recorded 429 and usage-limit processes, then a second result of the same session, an error
/// `error_during_execution` of which no frame says why. It printed no usage, so what it used is not known. With the
/// turn's refusal before that result too, both are refused: 0.
#[test]
fn a_refusal_types_only_the_result_it_came_before() {
    let mut counts = Vec::new();
    for case in [
        "2.1.325/fault-429-retry-after-long",
        "2.1.333/fault-usage-limit",
    ] {
        let (lines, error) = fault_frames(case);
        let result = lines.last().expect("a frame").clone();
        assert_eq!(result["type"], "result", "{case}");
        let local = json!({"type": "result", "subtype": "error_during_execution", "is_error": true,
                           "session_id": result["session_id"], "errors": ["local failure"]});
        let zero = |extra: &[Value]| {
            let mut lines = lines.clone();
            lines.extend_from_slice(extra);
            counted(judged(&frames(&lines)).expect("judged").0.usage.as_ref())
        };
        counts.push((case, "refused", zero(&[])));
        counts.push((
            case,
            "then a local failure",
            zero(std::slice::from_ref(&local)),
        ));
        counts.push((
            case,
            "then refused again",
            zero(&[lines[error].clone(), result]),
        ));
    }
    // A rejected `rate_limit_event` alone is evidence for one result too.
    let (mut lines, error) = fault_frames("2.1.333/fault-usage-limit");
    lines.remove(error);
    let result = lines.last().expect("a frame").clone();
    lines.push(result);
    let (driven, _) = judged(&frames(&lines)).expect("judged");
    counts.push((
        "the event alone",
        "two results",
        counted(driven.usage.as_ref()),
    ));
    let wrong: Vec<_> = counts
        .into_iter()
        .filter(|(_, what, count)| {
            let refused = ["refused", "then refused again"].contains(what);
            *count != refused.then_some(0.0)
        })
        .collect();
    assert!(wrong.is_empty(), "{wrong:?}");
}

/// What `usage_for_attempt` makes of the recorded 429 process, asked to resume `resume` on claude `version`: whether it
/// is the measured 0.
fn refused_zero(resume: Option<&str>, version: &str) -> bool {
    let bytes = recorded_fault("2.1.325/fault-429-retry-after-long");
    let (driven, _) = judged(&bytes).expect("judged");
    let usage = super::usage_for_attempt(&driven, resume, version).expect("a native block");
    assert_eq!(usage["native"]["total_tokens"], Value::Null, "{usage}");
    let own = (&usage["total"], &usage["reported_cost_usd"]);
    if own == (&Value::Null, &Value::Null) {
        return false;
    }
    assert_eq!(own, (&json!({"totalTokens": 0}), &json!(0.0)), "{usage}");
    true
}

/// BNTK-R-303 (the reviewer's rv3_mismatch), T22. A refused process that was to resume one session and whose frames name
/// another is unknown, like any other on the wrong session, not a 0 the next resume passes over.
#[test]
fn a_refused_resume_on_another_session_is_no_zero() {
    let (lines, _) = fault_frames("2.1.325/fault-429-retry-after-long");
    let ran_on = lines[0]["session_id"].as_str().expect("an init frame");
    assert!(refused_zero(Some(ran_on), "2.1.325"));
    assert!(!refused_zero(Some("another-session"), "2.1.325"));
}

/// BNTK-R-303, T22, T10. So is one whose Claude is below 2.1.277, where a resume started the session's totals again, or
/// of no known version. A process that resumed nothing used 0 on any version.
#[test]
fn a_refused_resume_below_the_version_floor_is_no_zero() {
    let (lines, _) = fault_frames("2.1.325/fault-429-retry-after-long");
    let session = lines[0]["session_id"].as_str().expect("an init frame");
    let versions = [
        "2.1.276 (Claude Code)",
        "unknown",
        "",
        "2.1.277 (Claude Code)",
    ];
    assert_eq!(
        versions.map(|version| (version, refused_zero(Some(session), version))),
        [
            ("2.1.276 (Claude Code)", false),
            ("unknown", false),
            ("", false),
            ("2.1.277 (Claude Code)", true)
        ]
    );
    assert!(refused_zero(None, "2.1.276 (Claude Code)"));
}
