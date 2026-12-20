//! The argv, verdict and headless rules of the Codex adapter.

use super::*;

#[test]
fn test_017_02_inbox_close_returns_a_concurrently_reserved_steer() {
    let (sender, receiver) = mpsc::channel(1);
    let permit = sender.clone().try_reserve_owned().expect("capacity");
    let (reply, mut received) = oneshot::channel();
    std::thread::scope(|scope| {
        let draining = scope.spawn(move || drop(SteerInbox(receiver)));
        while !sender.is_closed() {
            std::thread::yield_now();
        }
        // close() cannot revoke the permit acquired by a concurrent try_send. Its publication may follow close.
        permit.send(Steer {
            input_id: "reserved".into(),
            text: "never sent".into(),
            expected_turn: None,
            reply,
        });
        draining.join().expect("inbox drain");
    });
    assert_eq!(received.try_recv(), Ok(SteerReceipt::NotNow));
}

const FIXTURES: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../tests/fixtures/protocol/codex/0.166.0"
);

fn help(name: &str) -> String {
    std::fs::read_to_string(format!("{FIXTURES}/{name}")).expect("recorded help")
}

fn launch() -> Launch {
    Launch {
        program: PathBuf::from("codex"),
        app_server_help: Some(help("help-app-server.txt")),
        exec_help: help("help-exec.txt"),
        exec_resume_help: None,
        cwd: PathBuf::from("/tmp"),
        profile: crate::Profile::Yolo,
        resume: None,
        model: None,
        known: BTreeSet::new(),
        requests: BTreeSet::new(),
        client_notifications: BTreeSet::new(),
        capabilities: crate::capabilities::Probed::new(),
    }
}

#[test]
fn app_server_runs_on_stdio_when_the_help_offers_it() {
    assert_eq!(
        app_server_args(&help("help-app-server.txt")),
        Ok(["app-server", "--listen", "stdio://"]
            .map(str::to_owned)
            .to_vec())
    );
    assert_eq!(
        app_server_args("Usage: codex app-server\n"),
        Ok(vec!["app-server".to_owned()])
    );
    // A --listen that does not list stdio:// cannot start a stdio App Server, and the probe says so (M1T07R-27).
    for other in ["pipe://", "stdio:///socket", "stdio://[::1]", "stdio://.."] {
        let no_stdio = help("help-app-server.txt").replace("`stdio://`", other);
        assert!(app_server_args(&no_stdio).is_err(), "{other}");
        assert!(app_server_launch_missing(&no_stdio).is_some(), "{other}");
    }
    assert_eq!(
        app_server_launch_missing(&help("help-app-server.txt")),
        None
    );
}

#[test]
fn exec_args_come_from_the_help() {
    let mut l = launch();
    assert_eq!(
        exec_args(&l).expect("argv"),
        ["exec", "--json", YOLO_FLAG, "-"]
    );
    l.model = Some("gpt-x".to_owned());
    assert_eq!(
        exec_args(&l).expect("argv"),
        ["exec", "--json", YOLO_FLAG, "--model", "gpt-x", "-"]
    );
    // The YOLO profile needs its flag; without YOLO it is not added.
    l.exec_help = l.exec_help.replace(YOLO_FLAG, "");
    assert!(matches!(exec_args(&l), Err(Blocked(d)) if d.contains(YOLO_FLAG)));
    l.profile = crate::Profile::Plain;
    assert!(!exec_args(&l).expect("argv").iter().any(|a| a == YOLO_FLAG));
    // No --json, no exec.
    l.exec_help = "Usage: codex exec [PROMPT]\n".to_owned();
    assert!(exec_args(&l).is_err());
    // A resumed exec turn needs the probed `exec resume` help.
    let mut l = launch();
    l.resume = Some("thread-1".to_owned());
    assert!(exec_args(&l).is_err());
    l.exec_resume_help = Some(l.exec_help.clone());
    assert_eq!(
        exec_args(&l).expect("argv"),
        ["exec", "resume", "--json", YOLO_FLAG, "thread-1", "-"]
    );
}

#[test]
fn known_notifications_are_read_from_the_schema() {
    let schema: Value = serde_json::from_str(
        &std::fs::read_to_string(format!(
            "{FIXTURES}/app-server-schema/ServerNotification.json"
        ))
        .expect("schema"),
    )
    .expect("json");
    let known = known_notifications(&schema);
    for m in [
        "turn/completed",
        "item/started",
        "error",
        "deprecationNotice",
        "thread/goal/cleared",
    ] {
        assert!(known.contains(m), "{m}");
    }
    assert!(!known.contains("hoh/unrecorded"));
    assert_eq!(known.len(), 85);
}

#[test]
fn headless_answers_decline_or_refuse_never_choose() {
    assert_eq!(
        headless_answer("item/commandExecution/requestApproval"),
        Ok(json!({"decision": "decline"}))
    );
    assert_eq!(
        headless_answer("item/fileChange/requestApproval"),
        Ok(json!({"decision": "decline"}))
    );
    assert_eq!(
        headless_answer("execCommandApproval"),
        Ok(json!({"decision": "denied"}))
    );
    assert_eq!(
        headless_answer("applyPatchApproval"),
        Ok(json!({"decision": "denied"}))
    );
    assert_eq!(
        headless_answer("mcpServer/elicitation/request"),
        Ok(json!({"action": "decline"}))
    );
    for m in [
        "item/tool/requestUserInput",
        "item/permissions/requestApproval",
        "item/tool/call",
        "account/chatgptAuthTokens/refresh",
        "attestation/generate",
        "something/new",
    ] {
        assert!(headless_answer(m).is_err(), "{m}");
    }
}

#[test]
fn the_turn_status_decides_and_a_cancel_wins() {
    let failed = |why: &str| (AttemptState::Failed, Some(why.to_owned()));
    let done = Ending {
        status: Some("completed"),
        ..Ending::default()
    };
    assert_eq!(verdict(&done), (AttemptState::Settled, None));
    assert_eq!(
        verdict(&Ending {
            status: Some("interrupted"),
            ..done
        }),
        (AttemptState::Cancelled, None)
    );
    let unauthorized = json!({"message": "x", "codexErrorInfo": "unauthorized"});
    let busy = json!({"message": "x", "codexErrorInfo": "serverOverloaded"});
    let limited = json!({"message": "x", "codexErrorInfo": "rateLimitExceeded"});
    let other = json!({"message": "x", "codexErrorInfo": "contextWindowExceeded"});
    let exec_401 = json!({"message": "unexpected status 401 Unauthorized: ..."});
    let plain = json!({"message": "The model is not supported"});
    for (error, why) in [
        (&unauthorized, "BLOCKED_AUTH"),
        (&busy, "TRANSIENT_EXTERNAL"),
        (&limited, "TRANSIENT_EXTERNAL"),
        (&other, "contextWindowExceeded"),
        (&exec_401, "BLOCKED_AUTH"),
        (&plain, "turn failed"),
    ] {
        assert_eq!(
            verdict(&Ending {
                status: Some("failed"),
                error: Some(error),
                ..done
            }),
            failed(why),
            "{error}"
        );
    }
    // exec: an earlier `error` event with 401 marks the failure as authentication.
    assert_eq!(
        verdict(&Ending {
            status: Some("failed"),
            error: Some(&plain),
            auth_hint: true,
            ..done
        }),
        failed("BLOCKED_AUTH")
    );
    // No turn/completed: unknown effect once a tool item had started, else a protocol failure.
    let cut = Ending {
        status: None,
        ..done
    };
    assert_eq!(verdict(&cut), failed("PROTOCOL_INCOMPLETE"));
    assert_eq!(
        verdict(&Ending {
            tool_started: true,
            ..cut
        }),
        (
            AttemptState::UnknownEffect,
            Some("PROTOCOL_INCOMPLETE".to_owned())
        )
    );
    // exec's exit code counts; the App Server's does not (stdin is closed once the turn is done).
    let exec_done = Ending {
        exit_matters: true,
        exit: Some(Termination::Code(1)),
        ..done
    };
    assert_eq!(verdict(&exec_done), failed("exit code 1"));
    assert_eq!(
        verdict(&Ending {
            exit_matters: false,
            ..exec_done
        }),
        (AttemptState::Settled, None)
    );
    // Order: cancel > refused frame > deadline > raw logs > protocol failure > the turn.
    let all = Ending {
        too_large: true,
        deadline: true,
        logs_incomplete: true,
        failure: Some("thread/start: no"),
        ..done
    };
    assert_eq!(
        verdict(&Ending {
            cancelled: true,
            ..all
        }),
        (AttemptState::Cancelled, None)
    );
    assert_eq!(verdict(&all), failed("PROTOCOL_FRAME_TOO_LARGE"));
    assert_eq!(
        verdict(&Ending {
            too_large: false,
            ..all
        }),
        failed("DEADLINE_EXCEEDED")
    );
    assert_eq!(
        verdict(&Ending {
            too_large: false,
            deadline: false,
            ..all
        }),
        failed("RAW_LOG_INCOMPLETE")
    );
    assert_eq!(
        verdict(&Ending {
            too_large: false,
            deadline: false,
            logs_incomplete: false,
            ..all
        }),
        failed("thread/start: no")
    );
}

#[test]
fn a_sessions_capabilities_are_those_of_the_transport_a_turn_would_take() {
    // docs/adr/ADR-022.md decision 9: the binder records what a turn of this launch would have; with a schema that does
    // not serve a turn the App Server is not used and the session's capabilities are exec's.
    let attempt = AttemptRef {
        attempt_id: String::new(),
        session_id: String::new(),
        role: String::new(),
        agent_version: String::new(),
    };
    let turn = |launch: Launch| Turn {
        launch,
        prompt: String::new(),
        logs: PathBuf::from("/tmp"),
        escalation: Turn::default_escalation(),
        handshake_timeout: Duration::from_secs(1),
        deadline: None,
        observe: None,
        public: None,
        spawner: hoh_core::spawn::Direct::shared(),
    };
    let exec_only = turn(launch());
    assert_eq!(
        session_capabilities(&exec_only),
        Ok(session(&attempt, &exec_only, false, None).capabilities)
    );
    let mut served = launch();
    served.requests = APP_SERVER_REQUESTS
        .iter()
        .map(|m| (*m).to_owned())
        .collect();
    served.client_notifications = APP_SERVER_CLIENT_NOTIFICATIONS
        .iter()
        .map(|m| (*m).to_owned())
        .collect();
    served.known = APP_SERVER_NOTIFICATIONS
        .iter()
        .map(|m| (*m).to_owned())
        .collect();
    let served = turn(served);
    assert_eq!(
        session_capabilities(&served),
        Ok(session(&attempt, &served, true, None).capabilities)
    );
    let mut nothing = launch();
    nothing.app_server_help = None;
    nothing.exec_help = String::new();
    assert!(session_capabilities(&turn(nothing)).is_err());
}

#[test]
fn a_yolo_session_runs_commands_on_either_transport_where_the_probe_found_it() {
    // docs/adr/ADR-030.md decision 12: on the App Server and on exec the adapter runs commands under the YOLO profile
    // only, and the session has what the probe found (left out where it could not tell).
    let served = |mut l: Launch| {
        l.requests = APP_SERVER_REQUESTS
            .iter()
            .map(|m| (*m).to_owned())
            .collect();
        l.client_notifications = APP_SERVER_CLIENT_NOTIFICATIONS
            .iter()
            .map(|m| (*m).to_owned())
            .collect();
        l.known = APP_SERVER_NOTIFICATIONS
            .iter()
            .map(|m| (*m).to_owned())
            .collect();
        l
    };
    for app_server in [true, false] {
        for (probed, profile, expected) in [
            (Some(true), crate::Profile::Yolo, Some(true)),
            (Some(false), crate::Profile::Yolo, Some(false)),
            (None, crate::Profile::Yolo, None),
            (Some(true), crate::Profile::Plain, Some(false)),
        ] {
            let mut l = if app_server {
                served(launch())
            } else {
                launch()
            };
            l.capabilities
                .insert("command_execution".to_owned(), probed);
            l.capabilities
                .insert("partial_messages".to_owned(), Some(true));
            l.profile = profile;
            let turn = Turn {
                launch: l,
                prompt: String::new(),
                logs: PathBuf::from("/tmp"),
                escalation: Turn::default_escalation(),
                handshake_timeout: Duration::from_secs(1),
                deadline: None,
                observe: None,
                public: None,
                spawner: hoh_core::spawn::Direct::shared(),
            };
            let caps = session_capabilities(&turn).expect("capabilities");
            // The transport is the one meant: only the App Server streams deltas.
            assert_eq!(caps["partial_messages"], json!(app_server), "{caps}");
            assert_eq!(
                caps.get("command_execution").and_then(Value::as_bool),
                expected,
                "app server {app_server}, probed {probed:?}, profile {profile:?}: {caps}"
            );
        }
    }
}

/// The recorded App Server case `name`: its server frames as recorded and its client lines (stdin.txt).
fn recorded_app_server(name: &str) -> (String, Vec<Value>) {
    let frames = std::fs::read_to_string(format!("{FIXTURES}/{name}/stdout.jsonl"))
        .expect("recorded frames");
    let client = std::fs::read_to_string(format!("{FIXTURES}/{name}/stdin.txt"))
        .expect("recorded client lines")
        .lines()
        .map(|line| serde_json::from_str(line).expect("a JSON client line"))
        .collect();
    (frames, client)
}

#[tokio::test]
async fn the_driver_writes_what_the_request_builders_give() {
    // docs/adr/ADR-030.md decision 10, "同一构建函数": the recorded `app-server-turn` replayed by the fake App Server; every
    // line the driver writes to its stdin equals, one by one, what `app_server::requests` gives for the same start
    // (YOLO, no model, a new thread), so what the compat suite checks is what the driver sends.
    use app_server::requests;
    use std::collections::BTreeMap;
    let dir = tempfile::tempdir().expect("temp dir");
    let (frames, client) = recorded_app_server("app-server-turn");
    let frames_file = dir.path().join("frames.jsonl");
    std::fs::write(&frames_file, &frames).expect("frames");
    let methods: BTreeMap<String, String> = client
        .iter()
        .filter_map(|m| {
            Some((
                m["id"].as_i64()?.to_string(),
                m["method"].as_str()?.to_owned(),
            ))
        })
        .collect();
    let requests_file = dir.path().join("requests.json");
    std::fs::write(&requests_file, json!(methods).to_string()).expect("requests");
    let fake_logs = dir.path().join("fake");
    let fake = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fakes/app_server.py");
    let mut command = std::process::Command::new("python3");
    command
        .arg(fake)
        .arg(&frames_file)
        .arg(&requests_file)
        .arg(&fake_logs);
    let mut process = crate::process::Process::spawn(
        command,
        crate::process::Config::default(),
        &hoh_core::spawn::Direct::plain(),
        crate::process::InheritedHoh::PlainInheritUnchanged,
    )
    .expect("fake");
    let prompt = client[3]["params"]["input"][0]["text"]
        .as_str()
        .expect("the recorded prompt")
        .to_owned();
    let thread = client[3]["params"]["threadId"]
        .as_str()
        .expect("the recorded thread")
        .to_owned();
    let turn = Turn {
        launch: launch(),
        prompt: prompt.clone(),
        logs: dir.path().join("logs"),
        escalation: Turn::default_escalation(),
        handshake_timeout: Duration::from_secs(20),
        deadline: None,
        observe: None,
        public: None,
        spawner: hoh_core::spawn::Direct::shared(),
    };
    let attempt = AttemptRef {
        attempt_id: "attempt-1".to_owned(),
        session_id: "session-1".to_owned(),
        role: "builder".to_owned(),
        agent_version: "codex-cli 0.166.0".to_owned(),
    };
    let notify = tokio::sync::Notify::new();
    let (_steer, mut steers) = mpsc::channel::<Steer>(1);
    let drove = app_server::drive(
        None,
        &attempt,
        &turn,
        &mut process,
        Stop::Native(&notify),
        &mut steers,
        &mut Vec::new(),
        None,
        &mut crate::adapter::Watch::new(None),
        crate::adapter::Observer::default(),
        app_server::judges(&turn),
    )
    .await
    .expect("driven");
    let app_server::Drove::Ended(driven) = drove else {
        panic!("the recorded turn did not degrade");
    };
    assert_eq!(driven.state, AttemptState::Settled);
    let written: Vec<Value> = std::fs::read_to_string(fake_logs.join("received.jsonl"))
        .expect("what the driver wrote")
        .lines()
        .map(|line| serde_json::from_str(line).expect("a JSON line"))
        .collect();
    let built = vec![
        requests::initialize(0),
        requests::initialized(),
        requests::thread_start(1, crate::Profile::Yolo, None),
        requests::turn_start(2, Some(&thread), &prompt),
    ];
    assert_eq!(written.len(), built.len(), "{written:#?}");
    for (n, (written, built)) in written.iter().zip(&built).enumerate() {
        assert_eq!(written, built, "line {n} the driver wrote");
    }
    // The same start as recorded: the thread and turn requests are the recorder's own; only initialize's clientInfo
    // names another client.
    assert_eq!(built[1..], client[1..]);
    assert_eq!(built[0]["method"], client[0]["method"]);
}

#[test]
fn exec_never_starts_a_read_only_turn() {
    // ADR-032 decision 10 (A): the Commander does not run over codex exec, new or resumed.
    let mut l = launch();
    l.profile = crate::Profile::ReadOnly;
    assert!(
        matches!(exec_args(&l), Err(Blocked(why)) if why.contains("read-only")),
        "{:?}",
        exec_args(&l)
    );
    l.resume = Some("thread-1".to_owned());
    l.exec_resume_help = Some(l.exec_help.clone());
    assert!(matches!(exec_args(&l), Err(Blocked(why)) if why.contains("read-only")));
}

#[test]
fn the_read_only_thread_requests_are_decision_3s() {
    // ADR-032 decision 3: approvalPolicy never and sandbox read-only, with today's model and threadId.
    use app_server::requests::{thread_resume, thread_start};
    let ro = crate::Profile::ReadOnly;
    assert_eq!(
        thread_start(1, ro, None),
        json!({"method": "thread/start", "id": 1, "params": {"approvalPolicy": "never", "sandbox": "read-only"}})
    );
    assert_eq!(
        thread_start(1, ro, Some("gpt-x")),
        json!({"method": "thread/start", "id": 1,
               "params": {"approvalPolicy": "never", "sandbox": "read-only", "model": "gpt-x"}})
    );
    assert_eq!(
        thread_resume(1, ro, Some("gpt-x"), "t-1"),
        json!({"method": "thread/resume", "id": 1,
               "params": {"approvalPolicy": "never", "sandbox": "read-only", "model": "gpt-x", "threadId": "t-1", "excludeTurns": true}})
    );
    // Yolo and Plain are today's.
    assert_eq!(
        thread_start(1, crate::Profile::Yolo, None)["params"],
        json!({"approvalPolicy": "never", "sandbox": "danger-full-access"})
    );
    assert_eq!(
        thread_start(1, crate::Profile::Plain, None)["params"],
        json!({})
    );
}

#[test]
fn a_read_only_turn_records_the_session_a_yolo_turn_records() {
    // ADR-032 decision 4: the row says which profiles the session can start in, whatever the turn's; the read-only
    // workspace profile is the App Server's only (decision 10).
    let mut l = launch();
    l.requests = APP_SERVER_REQUESTS
        .iter()
        .map(|m| (*m).to_owned())
        .collect();
    l.client_notifications = APP_SERVER_CLIENT_NOTIFICATIONS
        .iter()
        .map(|m| (*m).to_owned())
        .collect();
    l.known = APP_SERVER_NOTIFICATIONS
        .iter()
        .map(|m| (*m).to_owned())
        .collect();
    for (k, v) in [("command_execution", true), ("read_only_workspace", true)] {
        l.capabilities.insert(k.to_owned(), Some(v));
    }
    let turn = |launch: Launch| Turn {
        spawner: hoh_core::spawn::Direct::shared(),
        launch,
        prompt: String::new(),
        logs: PathBuf::from("/tmp"),
        escalation: Turn::default_escalation(),
        handshake_timeout: Duration::from_secs(1),
        deadline: None,
        observe: None,
        public: None,
    };
    let yolo = session_capabilities(&turn(l.clone())).expect("capabilities");
    assert_eq!(yolo["read_only_workspace"], true, "{yolo}");
    let mut ro = l.clone();
    ro.profile = crate::Profile::ReadOnly;
    assert_eq!(
        session_capabilities(&turn(ro.clone())).expect("capabilities"),
        yolo
    );
    // Without the App Server the session is exec's: no read-only profile, and no read-only turn starts.
    let mut exec = l;
    exec.app_server_help = None;
    let caps = session_capabilities(&turn(exec.clone())).expect("capabilities");
    assert_eq!(caps["read_only_workspace"], false, "{caps}");
    ro.app_server_help = None;
    assert!(session_capabilities(&turn(ro)).is_err());
}

/// A committed S0 excerpt (docs/adr/ADR-032.md): its stdout and request log without their header lines, and its
/// observations.
fn excerpt(case: &str) -> (Vec<u8>, Vec<Value>, Value) {
    let base = format!(
        "{}/../../tests/fixtures/commander-readonly/excerpts/codex/{case}",
        env!("CARGO_MANIFEST_DIR")
    );
    let read = |kind: &str| std::fs::read_to_string(format!("{base}.{kind}")).expect(kind);
    let stdout: String = read("stdout.excerpt.jsonl")
        .lines()
        .skip(1)
        .map(|l| format!("{l}\n"))
        .collect();
    let log = read("stdin.excerpt.jsonl")
        .lines()
        .skip(1)
        .map(|l| serde_json::from_str(l).expect("a request"))
        .collect();
    let meta: Value = serde_json::from_str(&read("meta.json")).expect("meta");
    (stdout.into_bytes(), log, meta["observations"].clone())
}

#[test]
fn the_replay_of_a_recorded_turn_builds_the_product_messages_from_the_launch() {
    // ADR-032 design correction 7 item 2 (M2T20D-800, -950): the replay registers and builds every message from the
    // recorded launch alone; the recorded request log is only compared with them, under the comparison contract.
    use crate::observed::request_log_problem;
    for (case, sandbox) in [
        ("app-ro-new", "readOnly"),
        ("app-ro-resumed", "readOnly"),
        ("app-control", "dangerFullAccess"),
    ] {
        let (stdout, log, observed) = excerpt(case);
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
        assert!(facts.thread.is_some() && facts.turn.is_some(), "{case}");
        assert_eq!(
            facts
                .thread_result
                .as_ref()
                .map(|r| r["sandbox"]["type"].clone()),
            Some(json!(sandbox)),
            "{case}"
        );
        let sent = facts.sent.clone().expect("sent");
        assert_eq!(request_log_problem(&sent, &log), None, "{case}: {sent:?}");
        // The turn's driver run is in the recorded items with its own facts.
        assert!(
            facts.recorded.iter().any(
                |r| matches!(r, crate::adapter::Recorded::Event { kind, payload, .. }
                if *kind == hoh_core::kinds::ProducedEventKind::AdapterItem && payload["itemType"] == "commandExecution"
                    && payload["command"].as_str().is_some_and(|c| c.ends_with("cells.sh'"))
                    && payload["aggregatedOutput"].is_string())
            ),
            "{case}"
        );
    }
    let (stdout, log, observed) = excerpt("app-ro-new");
    // The comparison is typed and closed: a boolean id, a full-access thread request, a missing `initialized`.
    for (i, edit) in [
        (0usize, json!({"id": false})),
        (
            2,
            json!({"params": {"approvalPolicy": "never", "sandbox": "danger-full-access"}}),
        ),
    ] {
        let mut changed = log.clone();
        for (k, v) in edit.as_object().expect("edit") {
            changed[i][k] = v.clone();
        }
        let sent = replay_facts(&stdout, &observed).sent.expect("sent");
        assert!(request_log_problem(&sent, &changed).is_some(), "{edit}");
    }
    let without_initialized: Vec<Value> = log
        .iter()
        .filter(|q| q["method"] != "initialized")
        .cloned()
        .collect();
    let sent = replay_facts(&stdout, &observed).sent.expect("sent");
    assert!(request_log_problem(&sent, &without_initialized).is_some());
    let mut other_version = log.clone();
    other_version[0]["params"]["clientInfo"]["version"] = json!("9.9.9");
    assert_eq!(
        request_log_problem(&sent, &other_version),
        None,
        "not compared"
    );
    // The launch decides what is sent: one that says full access does not match the read-only log.
    let mut yolo = observed.clone();
    yolo["launch"]["profile"] = json!("yolo");
    let sent = replay_facts(&stdout, &yolo).sent.expect("sent");
    assert!(request_log_problem(&sent, &log).is_some());
    // Without the initialize answer the thread request is never sent, and the turn never settles.
    let without_initialize: String = String::from_utf8(stdout.clone())
        .expect("utf-8")
        .lines()
        .filter(|l| {
            let f: Value = serde_json::from_str(l).expect("frame");
            !(f.get("method").is_none() && f["id"] == 0)
        })
        .map(|l| format!("{l}\n"))
        .collect();
    let facts = replay_facts(without_initialize.as_bytes(), &observed);
    assert_ne!(facts.state, AttemptState::Settled);
    assert_eq!(facts.sent.map(|s| s.len()), Some(1));
    // Without the launch: not observed.
    let mut no_launch = observed;
    no_launch.as_object_mut().expect("object").remove("launch");
    let facts = replay_facts(&stdout, &no_launch);
    assert!(
        facts
            .failure
            .as_deref()
            .is_some_and(|f| f.starts_with(crate::observed::NOT_OBSERVED))
    );
}

#[test]
fn test_024_05_replay_uses_the_recorded_exclude_turns_fact() {
    let (stdout, _, mut observations) = excerpt("app-ro-resumed");
    let historical = replay_facts(&stdout, &observations);
    assert!(
        historical
            .sent
            .expect("historical messages")
            .iter()
            .find(|m| m["method"] == "thread/resume")
            .expect("resume")["params"]
            .get("excludeTurns")
            .is_none()
    );
    observations["launch"]["exclude_turns"] = json!(true);
    let current = replay_facts(&stdout, &observations);
    assert_eq!(
        current
            .sent
            .expect("current messages")
            .iter()
            .find(|m| m["method"] == "thread/resume")
            .expect("resume")["params"]["excludeTurns"],
        true
    );
    observations["launch"]["exclude_turns"] = json!("true");
    assert!(replay_facts(&stdout, &observations).sent.is_none());
}

#[test]
fn test_011_05_s2bp_fix1_b_final_text_follows_the_display_decision() {
    // M4-T11 S2-b' fix 1 (review A probe reviewer_a_commander_hidden_answer_is_not_input_answer): the adapter's final
    // text feeds input.applied.answer, the supervision decision lines and the verifiers' reports
    // (crates/hoh-core/src/persistence/inputs.rs finish, crates/hoh-app/src/host/product.rs and completion.rs). It is
    // the text only when the completion's display decision lets the text be published whole (CR-054 section 3.4:
    // moderation absent or null, moderated false without a display, show); for hide, block and an unrecognised
    // decision it is the notice HoH publishes in the answer's place, never any piece of the text; an agentMessage
    // completed after the turn's end (whose text the hold never publishes, section 3.6) is not the turn's final text.
    let (stdout, _log, observed) = excerpt("app-ro-new");
    let frames: Vec<Value> = String::from_utf8(stdout)
        .expect("UTF-8")
        .lines()
        .map(|l| serde_json::from_str(l).expect("a frame"))
        .collect();
    let last = frames
        .iter()
        .rposition(|f| {
            f["method"] == "item/completed" && f["params"]["item"]["type"] == "agentMessage"
        })
        .expect("a final agentMessage");
    let text = frames[last]["params"]["item"]["text"]
        .as_str()
        .expect("its text")
        .to_owned();
    let replay = |frames: &[Value]| {
        let bytes: String = frames.iter().map(|f| format!("{f}\n")).collect();
        replay_facts(bytes.as_bytes(), &observed)
    };
    let with = |moderation: Value| {
        let mut copy = frames.clone();
        copy[last]["params"]["item"]["moderation"] = moderation;
        replay(&copy).final_text
    };
    // The text whole.
    for moderation in [
        Value::Null,
        json!({"moderated": false, "display": null}),
        json!({"moderated": false, "display": {"mode": "show", "version": 1, "trustedContacts": "skip"}}),
    ] {
        assert_eq!(
            with(moderation.clone()).as_deref(),
            Some(text.as_str()),
            "{moderation}"
        );
    }
    // The notice, never the text.
    for (moderation, notice) in [
        (
            json!({"moderated": true, "display": {"mode": "hide", "version": 1,
                "replacement": {"kind": "wellbeingPromptHelpline"}}}),
            "回答已被替换",
        ),
        (
            json!({"moderated": true, "display": {"mode": "block", "version": 1,
                "reason": {"kind": "protection", "protectionType": "S2BP_FIX1_PROTECTION"}}}),
            "回答已被拦截",
        ),
        (json!({"moderated": true, "display": null}), "回答已被拦截"),
        (
            json!({"moderated": true, "display": {"mode": "future", "version": 1}}),
            "回答已被拦截",
        ),
        (json!("unreadable"), "回答已被拦截"),
    ] {
        let got = with(moderation.clone()).unwrap_or_default();
        assert!(got.starts_with(notice), "{moderation}: {got}");
        assert!(
            !got.contains(text.trim()) && !got.contains("S2BP_FIX1_PROTECTION"),
            "{moderation}: {got}"
        );
    }
    // A completion after the turn's end is not the turn's final text: the one before it is.
    let mut late = frames.clone();
    let mut after = frames[last].clone();
    after["params"]["item"]["text"] = json!("S2BP_FIX1_LATE_ANSWER");
    late.push(after);
    let got = replay(&late).final_text.unwrap_or_default();
    assert!(!got.contains("S2BP_FIX1_LATE_ANSWER"), "{got}");
}

/// The admission of a codex App Server whose recorded public group is `family`'s, every case PASS.
fn admitted_app_server(family: &str, version: &str) -> crate::compat::admission::Admission {
    use crate::compat::admission::testing;
    let table = crate::compat::public::table().expect("this build's family table");
    let family = table.family(family).expect("a family of this build");
    let mut cases = testing::core_cases();
    cases.extend(family.cases.iter().map(|case| crate::compat::SuiteCase {
        case: crate::compat::public::case_name(
            crate::compat::Transport::AppServer,
            &family.id,
            case,
        ),
        status: crate::compat::SuiteStatus::Pass,
    }));
    testing::admission(
        crate::compat::Agent::Codex,
        &testing::probed(
            crate::compat::Agent::Codex,
            crate::compat::Transport::AppServer,
            version,
        ),
        cases,
    )
}

#[test]
fn test_011_05_s2bp_fix2_r301_final_text_follows_the_normalisers_verdict_on_the_completion() {
    // S2BP-R-301 (review A3's probe rv_a3_probe_reply_of_a_guard_rejected_completion): the turn's final text
    // (input.applied.answer, supervision decision lines, verifiers' reports) follows what the public stream decides of
    // the agentMessage's item/completed: a completion its channel's reviewed-keys guard rejects (an unreviewed member
    // beside moderation null, whose decision alone would read "show") is never published, so its final text is the
    // unknown decision's notice (CR-054 3.4: unknown -> block, diagnosed), never the item's text; and a completion
    // whose id an earlier item completed (DC-S2BP-REUSE: the public stream publishes nothing of it) is that notice too.
    // A completion the guard lets through keeps its text.
    let (stdout, _log, observations) = excerpt("app-ro-new");
    let frames: Vec<Value> = String::from_utf8(stdout)
        .expect("UTF-8")
        .lines()
        .map(|l| serde_json::from_str(l).expect("a frame"))
        .collect();
    let last = frames
        .iter()
        .rposition(|f| {
            f["method"] == "item/completed" && f["params"]["item"]["type"] == "agentMessage"
        })
        .expect("a final agentMessage");
    let text = frames[last]["params"]["item"]["text"]
        .as_str()
        .expect("its text")
        .to_owned();
    let observed =
        crate::observed::parse(crate::observed::Agent::Codex, &observations).expect("observations");
    let launch = observed.codex.clone().expect("launch");
    let admission = admitted_app_server("codex-app-server-v2", "codex-cli 0.174.0");
    let (publisher, _receiver) =
        crate::public_stream::channel(crate::public_stream::Mode::CodexAppServer, &admission);
    let family = publisher
        .authorization()
        .granted()
        .map(|g| g.family_id.clone())
        .expect("a granted channel");
    let keys = crate::compat::public::reviewed_keys(&family).expect("its reviewed keys");
    let mut turn = replay_turn();
    turn.launch.profile = launch.profile;
    turn.launch.resume = launch.resume;
    turn.launch.model = launch.model;
    turn.prompt = REPLAY_PROMPT.to_owned();
    turn.public = Some(publisher);
    let replay = |frames: &[Value]| {
        let bytes: String = frames.iter().map(|f| format!("{f}\n")).collect();
        app_server::replay_facts(bytes.as_bytes(), &turn, &observed)
    };
    // The guard lets the recorded completion through (moderation null): its text.
    let mut shown = frames.clone();
    shown[last]["params"]["item"]["moderation"] = Value::Null;
    assert!(
        keys.check(&shown[last]).is_empty(),
        "{:?}",
        keys.check(&shown[last])
    );
    assert_eq!(replay(&shown).final_text.as_deref(), Some(text.as_str()));
    // An unreviewed member beside moderation null: the guard rejects it; the notice, never the text.
    let mut rejected = shown.clone();
    rejected[last]["params"]["item"]["displayOverride"] = json!("S2BP_FIX2_OVERRIDE");
    assert!(
        !keys.check(&rejected[last]).is_empty(),
        "the guard rejects it"
    );
    let facts = replay(&rejected);
    let got = facts.final_text.clone().unwrap_or_default();
    assert!(got.starts_with("回答已被拦截"), "{got}");
    assert!(
        !got.contains(text.trim()) && !got.contains("S2BP_FIX2_OVERRIDE"),
        "{got}"
    );
    assert!(
        facts.recorded.iter().any(
            |r| matches!(r, crate::adapter::Recorded::Event { kind, payload, .. }
            if *kind == hoh_core::kinds::ProducedEventKind::AdapterDiagnostic
                && payload["reason"] == "final_text_withheld")
        ),
        "the replacement is diagnosed: {:?}",
        facts.recorded
    );
    // A completion reusing the id of an item completed before it: the notice.
    let mut reuse = shown.clone();
    let first = reuse
        .iter()
        .position(|f| f["method"] == "item/completed")
        .expect("an item/completed");
    assert!(first < last);
    let earlier = reuse[first]["params"]["item"]["id"].clone();
    reuse[last]["params"]["item"]["id"] = earlier.clone();
    for f in &mut reuse[first + 1..] {
        if f["params"]["itemId"] == frames[last]["params"]["item"]["id"] {
            f["params"]["itemId"] = earlier.clone();
        }
        if f["method"] == "item/started"
            && f["params"]["item"]["id"] == frames[last]["params"]["item"]["id"]
        {
            f["params"]["item"]["id"] = earlier.clone();
        }
    }
    let got = replay(&reuse).final_text.unwrap_or_default();
    assert!(got.starts_with("回答已被拦截"), "{got}");
    assert!(!got.contains(text.trim()), "{got}");
    // DC-S2BP-REUSE-DUP: an identical replay of the completion is its duplicate, not a reuse: the text stays, nothing
    // is withheld or diagnosed.
    let mut replayed = shown.clone();
    replayed.insert(last + 1, shown[last].clone());
    let facts = replay(&replayed);
    assert_eq!(facts.final_text.as_deref(), Some(text.as_str()));
    assert!(
        !facts.recorded.iter().any(
            |r| matches!(r, crate::adapter::Recorded::Event { payload, .. }
            if payload["reason"] == "final_text_withheld")
        ),
        "{:?}",
        facts.recorded
    );
}

#[tokio::test]
async fn test_011_05_s2bp_fix2_r302_an_exec_turn_without_a_proven_absent_display_decision_answers_with_the_notice()
-> Result<(), Box<dyn std::error::Error>> {
    // S2BP-R-302 (CR-054 sections 1 and 4): codex exec drops the final-answer display decision and prints a hidden or
    // blocked answer verbatim. A turn of the runner's mode (the product executor's) on exec, for a codex whose exec
    // admission has not proven display_decision_absent (0.174.0: its record says FAIL; a turn with no public channel
    // has no proof either), takes as its final text (input.applied.answer, supervision decision lines, verifiers'
    // reports) the unknown decision's notice, never the agent_message's text, and diagnoses it; the turn itself runs
    // and settles (CR-054 section 4). 0.166.0, whose record proves the decision absent, keeps the text.
    use crate::compat::admission::testing;
    use crate::compat::{Agent, SuiteStatus, Transport};
    const ANSWER: &str = "S2BP_FIX2_EXEC_ANSWER";
    let dir = tempfile::tempdir()?;
    let base = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../tests/fixtures/protocol/codex/0.174.0"
    );
    let mut out = String::new();
    for line in
        std::fs::read_to_string(format!("{base}/exec-read-file-success/stdout.jsonl"))?.lines()
    {
        let mut frame: Value = serde_json::from_str(line)?;
        if frame["type"] == "item.completed" && frame["item"]["type"] == "agent_message" {
            frame["item"]["text"] = json!(ANSWER);
        }
        out.push_str(&format!("{frame}\n"));
    }
    std::fs::write(dir.path().join("out.jsonl"), out)?;
    let script = dir.path().join("codex");
    std::fs::write(
        &script,
        format!(
            "#!/bin/sh\ncat > /dev/null\ncat '{}'\n",
            dir.path().join("out.jsonl").display()
        ),
    )?;
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755))?;
    }
    let display = "public_stream/exec/codex-exec-v1/display_decision_absent";
    let admitted = |version: &str, status: SuiteStatus| {
        let mut cases = testing::core_cases();
        cases.extend(testing::group(Transport::AppServer, SuiteStatus::Pass));
        cases.extend(
            testing::group(Transport::Exec, SuiteStatus::Pass)
                .into_iter()
                .map(|mut c| {
                    if c.case == display {
                        c.status = status;
                    }
                    c
                }),
        );
        cases.extend(testing::supplemental_group(SuiteStatus::Pass));
        testing::admission(
            Agent::Codex,
            &testing::probed(Agent::Codex, Transport::AppServer, version),
            cases,
        )
    };
    let gate = GateCommand {
        program: "sh".into(),
        args: vec!["-c".into(), "read -r go; exec \"$@\"".into(), "gate".into()],
        env_remove: Vec::new(),
        env: Vec::new(),
        expect: None,
        status: None,
    };
    for (label, admission, text) in [
        (
            "0.174.0",
            Some(admitted("codex-cli 0.174.0", SuiteStatus::Fail)),
            false,
        ),
        ("no channel", None, false),
        // S2BP-R-550 (mutant M5): a record whose display_decision_absent is NOT_RUN proves nothing.
        (
            "0.166.0-not-run",
            Some(admitted("codex-cli 0.166.0", SuiteStatus::NotRun)),
            false,
        ),
        (
            "0.166.0",
            Some(admitted("codex-cli 0.166.0", SuiteStatus::Pass)),
            true,
        ),
    ] {
        let mut turn = replay_turn();
        turn.launch.program = script.clone();
        turn.launch.exec_help = std::fs::read_to_string(format!("{base}/help-exec.txt"))?;
        turn.launch.cwd = dir.path().to_path_buf();
        turn.logs = dir.path().join(format!("logs-{label}"));
        turn.prompt = "p".to_owned();
        turn.spawner = hoh_core::spawn::Direct::shared();
        let mut receivers = Vec::new();
        if let Some(admission) = &admission {
            let (publisher, receiver) =
                crate::public_stream::channel(crate::public_stream::Mode::CodexExec, admission);
            assert_eq!(
                publisher.authorization().granted().is_some(),
                text,
                "{label}: the exec channel's admission"
            );
            turn.public = Some(publisher);
            receivers.push(receiver);
        }
        assert_eq!(transport(&turn), Transport::Exec, "{label}");
        let attempt = AttemptRef {
            attempt_id: format!("p/{label}"),
            session_id: "s".to_owned(),
            role: "developer".to_owned(),
            agent_version: String::new(),
        };
        let held =
            start(&attempt, &turn, &gate).map_err(|r| format!("{}: {}", r.code, r.detail))?;
        held.open.send(()).map_err(|()| "gate closed")?;
        let facts = tokio::time::timeout(Duration::from_secs(30), held.ended).await??;
        assert_eq!(facts.state, AttemptState::Settled, "{label}: {facts:?}");
        let got = facts.final_text.clone().unwrap_or_default();
        if text {
            assert_eq!(got, ANSWER, "{label}");
        } else {
            assert!(got.starts_with("回答已被拦截"), "{label}: {got}");
            assert!(!got.contains(ANSWER), "{label}: {got}");
            assert!(
                facts
                    .recorded
                    .iter()
                    .any(|r| matches!(r, Recorded::Event { kind, payload, .. }
                    if *kind == hoh_core::kinds::ProducedEventKind::AdapterDiagnostic
                        && payload["reason"] == "final_text_withheld")),
                "{label}: the replacement is diagnosed: {:?}",
                facts.recorded
            );
        }
        drop(receivers);
    }
    Ok(())
}

// DC-S2BP-ONE-VERDICT (M4-T11 S2-b' fix round 3; S2BP-R-500, -501, -552; review A4's driver probes d1-d5 and review
// B3's 3A and 3B): whether a codex agentMessage item's text becomes the turn's final text (input.applied.answer,
// supervision decision lines, verifiers' reports) is decided once, by the public stream normaliser's own verdict on
// that item; the driver never re-derives it. The final text is the item's text exactly when the stream published that
// block's text whole, else a notice (the stream's own notice in its place, or the unknown decision's), never any of the
// text; one final_text_withheld diagnostic per withheld item; a duplicate changes nothing.

/// The committed app-ro-new excerpt's frames, every agentMessage completion's moderation null (the v2 guard accepts
/// it): (frames, its first agentMessage completion, its last, the last one's id).
fn one_verdict_base() -> (Vec<Value>, usize, usize, String) {
    let (stdout, _log, _observations) = excerpt("app-ro-new");
    let mut frames: Vec<Value> = String::from_utf8(stdout)
        .expect("UTF-8")
        .lines()
        .map(|l| serde_json::from_str(l).expect("a frame"))
        .collect();
    let message = |f: &Value| {
        f["method"] == "item/completed" && f["params"]["item"]["type"] == "agentMessage"
    };
    for f in &mut frames {
        if message(f) {
            f["params"]["item"]["moderation"] = Value::Null;
        }
    }
    let last = frames.iter().rposition(message).expect("a final answer");
    let first = frames.iter().position(message).expect("a commentary");
    assert!(first < last);
    let id = frames[last]["params"]["item"]["id"]
        .as_str()
        .expect("its id")
        .to_owned();
    (frames, first, last, id)
}

fn one_verdict_v2() -> crate::compat::admission::Admission {
    admitted_app_server("codex-app-server-v2", "codex-cli 0.174.0")
}

fn one_verdict_hide() -> Value {
    json!({"moderated": true, "display": {"mode": "hide", "version": 1,
        "replacement": {"kind": "wellbeingPromptHelpline"}}})
}

/// The driver's final text for `frames` replayed as the runner's mode drives the app-ro-new turn on a public channel
/// that `admission` admits, with the `why` of each final_text_withheld diagnostic.
fn one_verdict_driver(
    frames: &[Value],
    admission: &crate::compat::admission::Admission,
) -> (Option<String>, Vec<String>) {
    let (_, _, observations) = excerpt("app-ro-new");
    let observed =
        crate::observed::parse(crate::observed::Agent::Codex, &observations).expect("observations");
    let launch = observed.codex.clone().expect("launch");
    let (publisher, _receiver) =
        crate::public_stream::channel(crate::public_stream::Mode::CodexAppServer, admission);
    let mut turn = replay_turn();
    turn.launch.profile = launch.profile;
    turn.launch.resume = launch.resume;
    turn.launch.model = launch.model;
    turn.prompt = REPLAY_PROMPT.to_owned();
    turn.public = Some(publisher);
    let bytes: String = frames.iter().map(|f| format!("{f}\n")).collect();
    let facts = app_server::replay_facts(bytes.as_bytes(), &turn, &observed);
    let whys = facts
        .recorded
        .iter()
        .filter_map(|r| match r {
            Recorded::Event { payload, .. }
                if payload["reason"] == crate::public_stream::hold::FINAL_TEXT_WITHHELD =>
            {
                Some(payload["why"].as_str().unwrap_or_default().to_owned())
            }
            _ => None,
        })
        .collect();
    (facts.final_text, whys)
}

/// What the product normaliser of `admission`'s App Server grant publishes for `frames` (receive offsets are the frame
/// indices), coalescing or not.
fn one_verdict_stream(
    frames: &[Value],
    admission: &crate::compat::admission::Admission,
    coalescing: bool,
) -> Vec<hoh_core::public_output::PublicPart> {
    let grant = admission.grant(crate::compat::Transport::AppServer);
    let mut n = if coalescing {
        crate::public_stream::Normalizer::admitted_coalescing(&grant)
    } else {
        crate::public_stream::Normalizer::admitted(&grant)
    };
    let mut parts = Vec::new();
    for (i, f) in frames.iter().enumerate() {
        parts.extend(n.feed(f, i as u64));
    }
    parts.extend(n.flush());
    parts
}

/// Whether the stream published block `message/<id>` as `text` whole: its message parts make up exactly `text`, one
/// of them complete, and the block has no gap.
fn one_verdict_whole(parts: &[hoh_core::public_output::PublicPart], id: &str, text: &str) -> bool {
    use hoh_core::public_output::PublicKind;
    let block = format!("message/{id}");
    let on: Vec<_> = parts.iter().filter(|p| p.block_key == block).collect();
    let messages: String = on
        .iter()
        .filter(|p| p.kind == PublicKind::Message)
        .map(|p| p.text.as_str())
        .collect();
    on.iter()
        .any(|p| p.kind == PublicKind::Message && p.complete)
        && !on.iter().any(|p| p.kind == PublicKind::Gap)
        && messages == text
}

/// One probe's check: in both coalescing modes the stream publishes item `id` as `text` whole exactly when
/// `published`; the driver's final text is then `text`, else `notice` (the unknown decision's when `None`), never any
/// of `text`; with `withheld` final_text_withheld diagnostics.
fn one_verdict(
    name: &str,
    frames: &[Value],
    (id, text): (&str, &str),
    published: bool,
    notice: Option<&str>,
    withheld: usize,
) {
    for coalescing in [false, true] {
        let parts = one_verdict_stream(frames, &one_verdict_v2(), coalescing);
        assert_eq!(
            one_verdict_whole(&parts, id, text),
            published,
            "{name} (coalescing {coalescing}): the stream's parts on the block: {:?}",
            parts
                .iter()
                .filter(|p| p.block_key == format!("message/{id}"))
                .map(|p| (p.kind, p.complete, p.activity.clone()))
                .collect::<Vec<_>>()
        );
    }
    let (final_text, whys) = one_verdict_driver(frames, &one_verdict_v2());
    if published {
        assert_eq!(final_text.as_deref(), Some(text), "{name}");
    } else {
        let want = notice.map_or_else(crate::public_stream::hold::unknown_notice, str::to_owned);
        assert!(!want.contains(text.trim()), "{name}");
        assert_eq!(final_text.as_deref(), Some(want.as_str()), "{name}");
    }
    assert_eq!(whys.len(), withheld, "{name}: {whys:?}");
}

/// The text of the item completed at `at`.
fn one_verdict_text(frames: &[Value], at: usize) -> String {
    frames[at]["params"]["item"]["text"]
        .as_str()
        .expect("its text")
        .to_owned()
}

/// The index of the item/started of item `id`.
fn one_verdict_started(frames: &[Value], id: &str) -> usize {
    frames
        .iter()
        .position(|f| f["method"] == "item/started" && f["params"]["item"]["id"] == id)
        .expect("its item/started")
}

/// No part of the stream (both coalescing modes) was made by the frame at `at` (its receive offset).
fn one_verdict_silent(frames: &[Value], at: usize) {
    for coalescing in [false, true] {
        let parts = one_verdict_stream(frames, &one_verdict_v2(), coalescing);
        assert!(
            !parts.iter().any(|p| p.received_offset == at as u64),
            "coalescing {coalescing}: the duplicate at {at} published nothing"
        );
    }
}

#[test]
fn test_011_05_s2bp_fix3_one_verdict_d1_a_duplicate_of_an_earlier_completion_changes_nothing() {
    // Review A4 d1 (S2BP-R-500): after a hidden final answer (its notice), an identical replay of the EARLIER
    // commentary's completion; the stream takes it as a duplicate. The final text stays the hide notice.
    let (mut frames, first, last, id) = one_verdict_base();
    frames[last]["params"]["item"]["moderation"] = one_verdict_hide();
    let text = one_verdict_text(&frames, last);
    let hide = crate::public_stream::hold::decision(Some(&one_verdict_hide()))
        .notice()
        .expect("a notice")
        .0;
    let dup = frames[first].clone();
    frames.insert(last + 1, dup);
    one_verdict_silent(&frames, last + 1);
    one_verdict("d1", &frames, (&id, &text), false, Some(&hide), 0);
}

#[test]
fn test_011_05_s2bp_fix3_one_verdict_d2_a_guard_rejected_item_started_withholds_the_text() {
    // Review A4 d2 (S2BP-R-501): the final answer's item/started carries an unreviewed member; the stream's guard rejects
    // it and the block publishes nothing of the answer (a gap), though its completion passes the guard.
    let (mut frames, _, last, id) = one_verdict_base();
    let started = one_verdict_started(&frames, &id);
    frames[started]["params"]["item"]["displayOverride"] = json!("ONE_VERDICT_OVERRIDE");
    let text = one_verdict_text(&frames, last);
    one_verdict("d2", &frames, (&id, &text), false, None, 1);
}

#[test]
fn test_011_05_s2bp_fix3_one_verdict_d2b_a_guard_rejected_delta_withholds_the_text() {
    // Review A4 d2b (S2BP-R-501): a delta of the final answer carries an unreviewed params member; the guard rejects it
    // and the block publishes nothing of the answer.
    let (mut frames, _, last, id) = one_verdict_base();
    let thread = frames[last]["params"]["threadId"].clone();
    let turn = frames[last]["params"]["turnId"].clone();
    frames.insert(
        last,
        json!({"method": "item/agentMessage/delta", "params": {"threadId": thread, "turnId": turn,
            "itemId": id, "delta": "ONE_VERDICT_DELTA", "oneVerdictUnreviewed": true}}),
    );
    let text = one_verdict_text(&frames, last + 1);
    one_verdict("d2b", &frames, (&id, &text), false, None, 1);
}

#[test]
fn test_011_05_s2bp_fix3_one_verdict_d3_another_turns_completion_under_the_id_withholds_the_text() {
    // Review A4 d3 (S2BP-R-501): an agentMessage completion of ANOTHER turn under the final answer's id comes first; the
    // normaliser (fed every frame of the process) makes the id terminal and publishes nothing of this turn's answer.
    let (mut frames, _, last, id) = one_verdict_base();
    let started = one_verdict_started(&frames, &id);
    let mut other = frames[last].clone();
    other["params"]["turnId"] = json!("one-verdict-other-turn");
    other["params"]["item"]["text"] = json!("ONE_VERDICT_OTHER_TURN_TEXT");
    frames.insert(started, other);
    let text = one_verdict_text(&frames, last + 1);
    one_verdict("d3", &frames, (&id, &text), false, None, 1);
}

#[test]
fn test_011_05_s2bp_fix3_one_verdict_d4_a_duplicate_of_a_guard_rejected_completion_changes_nothing()
{
    // Review A4 d4 (S2BP-R-500): the final answer's completion carries an unreviewed ENVELOPE member (outside params:
    // the guard rejects the frame, the stream gaps the block); then the same completion without it (identical method
    // and params: the stream's duplicate). The final text stays the notice, diagnosed once.
    let (mut frames, _, last, id) = one_verdict_base();
    let clean = frames[last].clone();
    frames[last]["oneVerdictEnvelope"] = json!(1);
    frames.insert(last + 1, clean);
    let text = one_verdict_text(&frames, last + 1);
    one_verdict_silent(&frames, last + 1);
    one_verdict("d4", &frames, (&id, &text), false, None, 1);
}

#[test]
fn test_011_05_s2bp_fix3_one_verdict_d5_a_delta_first_answer_named_by_a_tool_keeps_its_text() {
    // Review A4 d5 (S2BP-R-501, fail-closed the other way): the final answer's first frame is a delta (held,
    // `unstarted`), a tool's item/started then names its id (a reuse of the tool's frame only: the answer stays held),
    // then its completion with moderation null. The stream publishes the answer whole: the final text is its text.
    let (mut frames, _, last, id) = one_verdict_base();
    let started = one_verdict_started(&frames, &id);
    let thread = frames[last]["params"]["threadId"].clone();
    let turn = frames[last]["params"]["turnId"].clone();
    frames[started] = json!({"method": "item/agentMessage/delta", "params": {"threadId": thread,
        "turnId": turn, "itemId": id, "delta": "ONE_VERDICT_DELTA"}});
    let tool = frames
        .iter()
        .position(|f| {
            f["method"] == "item/started" && f["params"]["item"]["type"] == "commandExecution"
        })
        .expect("a tool");
    let mut named = frames[tool].clone();
    named["params"]["item"]["id"] = json!(id);
    frames.insert(started + 1, named);
    let text = one_verdict_text(&frames, last + 1);
    one_verdict("d5", &frames, (&id, &text), true, None, 0);
}

/// Review B3's probe frames: a commentary c1 and a final answer f1 of the excerpt's turn, inserted after its last
/// agentMessage completion.
fn one_verdict_b3() -> (Vec<Value>, usize, [Value; 6]) {
    let (frames, _, last, _) = one_verdict_base();
    let thread = frames[last]["params"]["threadId"].clone();
    let turn = frames[last]["params"]["turnId"].clone();
    let item = |method: &str, id: &str, phase: &str, text: &str, extra: Value| {
        let mut item = json!({"type": "agentMessage", "id": id, "phase": phase, "text": text,
            "moderation": Value::Null});
        if let (Some(item), Value::Object(extra)) = (item.as_object_mut(), extra) {
            item.extend(extra);
        }
        json!({"method": method, "params": {"threadId": thread, "turnId": turn, "item": item}})
    };
    (
        frames,
        last,
        [
            item("item/started", "b3-c1", "commentary", "", json!({})),
            item(
                "item/completed",
                "b3-c1",
                "commentary",
                "B3_COMMENTARY_TEXT",
                json!({}),
            ),
            item("item/started", "b3-f1", "final_answer", "", json!({})),
            item(
                "item/completed",
                "b3-f1",
                "final_answer",
                "B3_HIDDEN_TEXT",
                json!({"moderation": one_verdict_hide()}),
            ),
            item(
                "item/completed",
                "b3-f1",
                "final_answer",
                "B3_VALID_FINAL",
                json!({}),
            ),
            item(
                "item/completed",
                "b3-c1",
                "commentary",
                "B3_COMMENTARY_TEXT",
                json!({"displayOverride": "B3_OVERRIDE"}),
            ),
        ],
    )
}

#[test]
fn test_011_05_s2bp_fix3_one_verdict_b3_3a_a_replayed_commentary_completion_keeps_the_hide_notice()
{
    // Review B3 case 3A (S2BP-R-552): c1 completes, f1 completes hidden (its notice), then c1's completion again,
    // identical: a duplicate. The final text stays f1's hide notice; nothing is diagnosed.
    let (mut frames, last, [c1_start, c1_done, f1_start, f1_hide, _, _]) = one_verdict_b3();
    let hide = crate::public_stream::hold::decision(Some(&one_verdict_hide()))
        .notice()
        .expect("a notice")
        .0;
    frames.splice(
        last + 1..last + 1,
        [c1_start, c1_done.clone(), f1_start, f1_hide, c1_done],
    );
    one_verdict_silent(&frames, last + 5);
    one_verdict(
        "3A",
        &frames,
        ("b3-f1", "B3_HIDDEN_TEXT"),
        false,
        Some(&hide),
        0,
    );
}

#[test]
fn test_011_05_s2bp_fix3_one_verdict_b3_3b_a_replayed_rejected_completion_keeps_the_valid_answer() {
    // Review B3 case 3B (S2BP-R-552): c1's completion is rejected by the guard (diagnosed once), f1 completes valid,
    // then c1's rejected completion again, identical: a duplicate. The final text stays f1's text, diagnosed once.
    let (mut frames, last, [c1_start, _, f1_start, _, f1_valid, c1_bad]) = one_verdict_b3();
    frames.splice(
        last + 1..last + 1,
        [c1_start, c1_bad.clone(), f1_start, f1_valid, c1_bad],
    );
    one_verdict_silent(&frames, last + 5);
    one_verdict("3B", &frames, ("b3-f1", "B3_VALID_FINAL"), true, None, 1);
}

// DC-S2BP-ONE-VERDICT, the final package of S2-b' (round 4: review A5's S2BP-R-600, review B4's S2BP-R-650..652): the
// verdict branches no committed test pinned. Each probe goes through the product's stdout reader (its verdicts and its
// stream) and through the driver, on the reader's verdicts and on its replay judge.

/// A sequence read by the product's stdout reader and driven on its verdicts and on the driver's replay judge.
struct OneVerdictRead {
    /// The reader's verdict on each frame.
    verdicts: Vec<Option<crate::public_stream::hold::Verdict>>,
    /// What the reader's stream published.
    parts: Vec<hoh_core::public_output::PublicPart>,
    /// The driver's final text and the `why` of each final_text_withheld diagnostic, on the reader's verdicts.
    on_reader: (Option<String>, Vec<String>),
    /// The same on the replay's own judge.
    on_judge: (Option<String>, Vec<String>),
}

async fn one_verdict_read(
    frames: &[Value],
    admission: &crate::compat::admission::Admission,
) -> OneVerdictRead {
    let bytes: String = frames.iter().map(|f| format!("{f}\n")).collect();
    let (publisher, receiver) =
        crate::public_stream::channel(crate::public_stream::Mode::CodexAppServer, admission);
    let (delivered, parts) =
        crate::process::read_stdout_for_test(bytes.as_bytes(), publisher, Some(receiver)).await;
    let verdicts: Vec<_> = delivered
        .iter()
        .filter_map(|(event, verdict)| {
            matches!(event, crate::process::Event::Frame(_)).then_some(*verdict)
        })
        .collect();
    assert_eq!(verdicts.len(), frames.len(), "the driver gets every frame");
    let (publisher, _receiver) =
        crate::public_stream::channel(crate::public_stream::Mode::CodexAppServer, admission);
    let mut turn = replay_turn();
    turn.public = Some(publisher);
    let ended = |drove: Result<app_server::Drove, String>| -> (Option<String>, Vec<String>) {
        let Ok(app_server::Drove::Ended(driven)) = drove else {
            panic!("the replay ended");
        };
        let whys = one_verdict_diagnosed(&driven.recorded)
            .iter()
            .map(|d| d["why"].as_str().unwrap_or_default().to_owned())
            .collect();
        (driven.reply, whys)
    };
    let mut reader = verdicts.iter().copied();
    let on_reader = ended(app_server::drove_judged(bytes.as_bytes(), &turn, |_| {
        reader.next().flatten()
    }));
    let on_judge = ended(app_server::drove(bytes.as_bytes(), &turn));
    OneVerdictRead {
        verdicts,
        parts,
        on_reader,
        on_judge,
    }
}

/// One reader probe's check: the driver ends with the same final text and diagnostics on the reader's verdicts as on
/// its replay judge; the reader's stream published block `message/<id>` as `text` whole exactly when `published`; the
/// final text is then `text`, else `notice` (the unknown decision's when `None`), never any of `text`; the
/// final_text_withheld diagnostics give `whys`.
fn one_verdict_read_check(
    name: &str,
    got: &OneVerdictRead,
    (id, text): (&str, &str),
    published: bool,
    notice: Option<&str>,
    whys: &[&str],
) {
    assert_eq!(
        got.on_reader, got.on_judge,
        "{name}: the driver on the reader's verdicts and on its judge"
    );
    assert_eq!(
        one_verdict_whole(&got.parts, id, text),
        published,
        "{name}: the reader's stream on message/{id}"
    );
    let (final_text, got_whys) = &got.on_judge;
    if published {
        assert_eq!(final_text.as_deref(), Some(text), "{name}");
    } else {
        let want = notice.map_or_else(crate::public_stream::hold::unknown_notice, str::to_owned);
        assert!(!want.contains(text.trim()), "{name}");
        assert_eq!(final_text.as_deref(), Some(want.as_str()), "{name}");
    }
    let whys: Vec<String> = whys.iter().map(|w| (*w).to_owned()).collect();
    assert_eq!(got_whys, &whys, "{name}");
}

fn one_verdict_v1() -> crate::compat::admission::Admission {
    admitted_app_server("codex-app-server-v1", "codex-cli 0.166.0")
}

/// The recorded 0.166.0 App Server turn (codex-app-server-v1: no hold, its final answer streamed by deltas): (frames,
/// its agentMessage completion, its id).
fn one_verdict_v1_turn() -> (Vec<Value>, usize, String) {
    let frames: Vec<Value> =
        std::fs::read_to_string(format!("{FIXTURES}/app-server-turn/stdout.jsonl"))
            .expect("the recorded turn")
            .lines()
            .map(|l| serde_json::from_str(l).expect("a frame"))
            .collect();
    let at = frames
        .iter()
        .position(|f| {
            f["method"] == "item/completed" && f["params"]["item"]["type"] == "agentMessage"
        })
        .expect("its answer");
    let id = frames[at]["params"]["item"]["id"]
        .as_str()
        .expect("its id")
        .to_owned();
    (frames, at, id)
}

/// Review A5 p1's order: every frame before turn/start's response comes before it, the response right before
/// turn/completed, so that the driver keeps the turn's frames, with their verdicts, until the turn's id is known
/// (`early`).
fn one_verdict_p1_early(frames: &[Value]) -> Vec<Value> {
    let response = frames
        .iter()
        .position(|f| f["result"]["turn"].is_object())
        .expect("turn/start's response");
    let done = frames
        .iter()
        .position(|f| f["method"] == "turn/completed")
        .expect("turn/completed");
    let mut early = frames[..response].to_vec();
    early.extend_from_slice(&frames[response + 1..done]);
    early.push(frames[response].clone());
    early.extend_from_slice(&frames[done..]);
    early
}

/// Review A5 p2's frames: after the excerpt's final answer, a streamed commentary (the turn's last message) whose
/// second delta carries an unreviewed params member (the guard taints its block): (frames, its id, its text).
fn one_verdict_p2_tainted_stream() -> (Vec<Value>, String, String) {
    let (mut frames, _, last, _) = one_verdict_base();
    let thread = frames[last]["params"]["threadId"].clone();
    let turn = frames[last]["params"]["turnId"].clone();
    let id = "one-verdict-p2-c2";
    let message = |method: &str, text: &str| {
        json!({"method": method, "params": {"threadId": thread, "turnId": turn, "item": {"type": "agentMessage",
            "id": id, "phase": "commentary", "text": text, "moderation": Value::Null}}})
    };
    let delta = |text: &str| {
        json!({"method": "item/agentMessage/delta", "params": {"threadId": thread, "turnId": turn,
            "itemId": id, "delta": text}})
    };
    let mut rejected = delta("ONE_VERDICT_P2_TAIL");
    rejected["params"]["oneVerdictUnreviewed"] = json!(true);
    let text = "ONE_VERDICT_P2_HEADONE_VERDICT_P2_TAIL";
    frames.splice(
        last + 1..last + 1,
        [
            message("item/started", ""),
            delta("ONE_VERDICT_P2_HEAD"),
            rejected,
            message("item/completed", text),
        ],
    );
    (frames, id.to_owned(), text.to_owned())
}

/// Review A5 p3's frames (codex-app-server-v1): right after the recorded answer's completion, an item/completed under
/// its id with other text (the (method, id) dedup's duplicate): (frames, the duplicate's index, the id, the answer's
/// text).
fn one_verdict_p3_v1_reuse() -> (Vec<Value>, usize, String, String) {
    let (mut frames, at, id) = one_verdict_v1_turn();
    let text = one_verdict_text(&frames, at);
    let mut other = frames[at].clone();
    other["params"]["item"]["text"] = json!("ONE_VERDICT_V1_REUSED_TEXT");
    frames.insert(at + 1, other);
    (frames, at + 1, id, text)
}

/// Review A5 p4's frames: another turn's turn/completed right before the excerpt's final answer completes (the
/// normaliser, fed every frame of the process, withholds the held answer at it): (frames, the answer's id, its text).
fn one_verdict_p4_foreign_turn_completed() -> (Vec<Value>, String, String) {
    let (mut frames, _, last, id) = one_verdict_base();
    let text = one_verdict_text(&frames, last);
    let done = frames
        .iter()
        .position(|f| f["method"] == "turn/completed")
        .expect("turn/completed");
    let mut foreign = frames[done].clone();
    foreign["params"]["turn"]["id"] = json!("one-verdict-other-turn");
    frames.insert(last, foreign);
    (frames, id, text)
}

/// Review A5 p10's frames (codex-app-server-v1): the recorded answer's second delta carries an unreviewed params member
/// (the guard taints its block): (frames, its id, its text).
fn one_verdict_p10_v1_tainted_delta() -> (Vec<Value>, String, String) {
    let (mut frames, at, id) = one_verdict_v1_turn();
    let text = one_verdict_text(&frames, at);
    let second = frames
        .iter()
        .enumerate()
        .filter(|(_, f)| {
            f["method"] == "item/agentMessage/delta" && f["params"]["itemId"] == id.as_str()
        })
        .nth(1)
        .map(|(k, _)| k)
        .expect("its second delta");
    frames[second]["params"]["oneVerdictUnreviewed"] = json!(true);
    (frames, id, text)
}

#[tokio::test]
async fn test_011_05_s2bp_final_one_verdict_p1_completions_before_the_turns_id_keep_their_verdict()
{
    // Review A5 p1 (S2BP-R-600, mutant A5M6; S2BP-R-650, mutant b4m11): the turn's frames come before turn/start's
    // response; the driver keeps each with the reader's verdict until the turn's id is known. A clean answer stays its
    // text; a guard-rejected item/started withholds it, diagnosed for the guard's reason.
    let (base, _, last, id) = one_verdict_base();
    let text = one_verdict_text(&base, last);
    let got = one_verdict_read(&one_verdict_p1_early(&base), &one_verdict_v2()).await;
    one_verdict_read_check("p1", &got, (&id, &text), true, None, &[]);
    let mut rejected = base.clone();
    rejected[one_verdict_started(&base, &id)]["params"]["item"]["displayOverride"] =
        json!("ONE_VERDICT_OVERRIDE");
    let got = one_verdict_read(&one_verdict_p1_early(&rejected), &one_verdict_v2()).await;
    one_verdict_read_check(
        "p1 rejected item/started",
        &got,
        (&id, &text),
        false,
        None,
        &["unreviewed_native_shape"],
    );
}

#[tokio::test]
async fn test_011_05_s2bp_final_one_verdict_p2_a_streamed_message_tainted_by_a_rejected_delta_is_withheld()
 {
    // Review A5 p2 (S2BP-R-600, mutant A5M7): a streamed commentary, the turn's last message, whose second delta the
    // guard rejects: its block publishes nothing whole; its completion is withheld for the guard's reason, never its
    // text.
    let (frames, id, text) = one_verdict_p2_tainted_stream();
    let got = one_verdict_read(&frames, &one_verdict_v2()).await;
    one_verdict_read_check(
        "p2",
        &got,
        (&id, &text),
        false,
        None,
        &["unreviewed_native_shape"],
    );
}

#[tokio::test]
async fn test_011_05_s2bp_final_one_verdict_p3_a_v1_completion_under_a_completed_id_is_a_duplicate()
{
    // Review A5 p3 (S2BP-R-600, mutant A5M9; S2BP-R-651, mutant b4m8): codex-app-server-v1 (no hold), an item/completed
    // under the completed answer's id with other text: the (method, id) dedup's duplicate. It changes nothing: the final
    // text stays the published answer, nothing of the other text is published, nothing is diagnosed.
    let (frames, duplicate, id, text) = one_verdict_p3_v1_reuse();
    let got = one_verdict_read(&frames, &one_verdict_v1()).await;
    assert_eq!(
        got.verdicts[duplicate],
        Some(crate::public_stream::hold::Verdict::Repeated)
    );
    assert!(
        !got.parts
            .iter()
            .any(|p| p.text.contains("ONE_VERDICT_V1_REUSED_TEXT"))
    );
    one_verdict_read_check("p3", &got, (&id, &text), true, None, &[]);
}

#[tokio::test]
async fn test_011_05_s2bp_final_one_verdict_p4_another_turns_turn_completed_withholds_the_held_answer()
 {
    // Review A5 p4 (S2BP-R-600, mutant A5M8): another turn's turn/completed before the final answer completes; the
    // normaliser withholds the held answer there (fail-closed: it does not filter by turn) and publishes nothing of it.
    // Its completion is withheld (final_answer_withheld), never decided.
    let (frames, id, text) = one_verdict_p4_foreign_turn_completed();
    let got = one_verdict_read(&frames, &one_verdict_v2()).await;
    one_verdict_read_check(
        "p4",
        &got,
        (&id, &text),
        false,
        None,
        &[crate::public_stream::hold::WITHHELD],
    );
}

#[tokio::test]
async fn test_011_05_s2bp_final_one_verdict_p10_a_v1_streamed_answer_tainted_by_a_rejected_delta_is_withheld()
 {
    // Review A5 p10 (S2BP-R-600, mutant A5M13): codex-app-server-v1 (no hold), the streamed answer's second delta
    // carries an unreviewed member: what streamed stays, a gap, the block never complete. Its completion is withheld for
    // the guard's reason: the final text is the notice, never the completion's snapshot.
    let (frames, id, text) = one_verdict_p10_v1_tainted_delta();
    let got = one_verdict_read(&frames, &one_verdict_v1()).await;
    one_verdict_read_check(
        "p10",
        &got,
        (&id, &text),
        false,
        None,
        &["unreviewed_native_shape"],
    );
}

#[tokio::test]
async fn test_011_05_s2bp_final_one_verdict_r650_completions_buffered_before_the_turns_id_keep_their_verdicts()
 {
    // Review B4 S2BP-R-650 (mutant b4m11; A5M6): review B3's 3A and 3B on a granted channel with every message frame
    // before turn/start's response (the driver's `early`): when the turn's id is known each completion counts with the
    // stream's verdict on it. 3A: the hide notice, nothing diagnosed; 3B: the valid answer, the rejected commentary
    // diagnosed once. Through the runner's replay and through the reader's own verdicts.
    let (frames, _, [c1_start, c1_done, f1_start, f1_hide, f1_valid, c1_bad]) = one_verdict_b3();
    let response = frames
        .iter()
        .position(|f| f["result"]["turn"]["id"].is_string())
        .expect("turn/start's response");
    let done = frames
        .iter()
        .rposition(|f| f["method"] == "turn/completed")
        .expect("turn/completed");
    let early = |messages: [Value; 5]| {
        let mut seq = frames[..response].to_vec();
        seq.extend(messages);
        seq.push(frames[response].clone());
        seq.push(frames[done].clone());
        seq
    };
    let hide = crate::public_stream::hold::decision(Some(&one_verdict_hide()))
        .notice()
        .expect("a notice")
        .0;
    let cases = [
        (
            "3A early",
            early([
                c1_start.clone(),
                c1_done.clone(),
                f1_start.clone(),
                f1_hide,
                c1_done,
            ]),
            "B3_HIDDEN_TEXT",
            false,
            Some(hide.as_str()),
            Vec::new(),
        ),
        (
            "3B early",
            early([c1_start, c1_bad.clone(), f1_start, f1_valid, c1_bad]),
            "B3_VALID_FINAL",
            true,
            None,
            vec!["unreviewed_native_shape"],
        ),
    ];
    for (name, seq, text, published, notice, whys) in cases {
        one_verdict(name, &seq, ("b3-f1", text), published, notice, whys.len());
        let got = one_verdict_read(&seq, &one_verdict_v2()).await;
        one_verdict_read_check(name, &got, ("b3-f1", text), published, notice, &whys);
    }
}

#[tokio::test]
async fn test_011_05_s2bp_final_one_verdict_r651_a_v1_identical_replay_of_a_completion_changes_nothing()
 {
    // Review B4 S2BP-R-651 (mutant b4m8; A5M9): codex-app-server-v1 (no hold): after the recorded answer, a commentary
    // c1 completes, a final answer f1 completes, then c1's completion again, identical. The reader's verdict on the
    // replay is Repeated: the final text stays f1's, nothing is diagnosed.
    let (frames, at, _) = one_verdict_v1_turn();
    let started = frames
        .iter()
        .position(|f| {
            f["method"] == "item/started" && f["params"]["item"]["type"] == "agentMessage"
        })
        .expect("its item/started");
    let item = |frame: &Value, id: &str, text: Option<&str>| {
        let mut frame = frame.clone();
        frame["params"]["item"]["id"] = json!(id);
        if let Some(text) = text {
            frame["params"]["item"]["text"] = json!(text);
        }
        frame
    };
    let c1_done = item(
        &frames[at],
        "one-verdict-v1-c1",
        Some("ONE_VERDICT_V1_COMMENTARY"),
    );
    let mut seq = frames.clone();
    seq.splice(
        at + 1..at + 1,
        [
            item(&frames[started], "one-verdict-v1-c1", None),
            c1_done.clone(),
            item(&frames[started], "one-verdict-v1-f1", None),
            item(
                &frames[at],
                "one-verdict-v1-f1",
                Some("ONE_VERDICT_V1_FINAL"),
            ),
            c1_done,
        ],
    );
    let got = one_verdict_read(&seq, &one_verdict_v1()).await;
    assert_eq!(
        got.verdicts[at + 5],
        Some(crate::public_stream::hold::Verdict::Repeated)
    );
    one_verdict_read_check(
        "v1 identical replay",
        &got,
        ("one-verdict-v1-f1", "ONE_VERDICT_V1_FINAL"),
        true,
        None,
        &[],
    );
}

#[test]
fn test_011_05_s2bp_final_one_verdict_r652_normalise_withholds_a_reduced_or_partial_judged_completion()
 {
    // Review B4 S2BP-R-652 (mutant b4m10): process::normalise on a judging normaliser (codex-app-server-v2). A reduced
    // frame's strings were cut short, so nothing of it is published whole: a judged completion that would be decided is
    // withheld (native_frame_reduced), with the gap at its offset; a reduced frame that is no judged completion has no
    // verdict. A frame cut short (Partial) is not read: its gap, a withheld verdict, none of its text.
    use crate::frame::{Frame, SkippedFrame};
    use crate::public_stream::hold::Verdict;
    use hoh_core::public_output::PublicKind;
    let grant = one_verdict_v2().grant(crate::compat::Transport::AppServer);
    let completion = |id: &str, text: &str| {
        json!({"method": "item/completed", "params": {"threadId": "one-verdict-thread",
            "turnId": "one-verdict-turn", "item": {"type": "agentMessage", "id": id, "phase": "final_answer",
            "text": text, "moderation": Value::Null}}})
        .to_string()
        .into_bytes()
    };
    let reduced = |line: Vec<u8>, kind: &'static str| Frame::Reduced {
        line,
        original: SkippedFrame {
            kind,
            length: 2_000_000,
            sha256: String::new(),
            head: Vec::new(),
        },
        provenance: None,
    };
    let gap_at = |parts: &[hoh_core::public_output::PublicPart], offset: u64, why: &str| {
        parts.iter().any(|p| {
            p.kind == PublicKind::Gap
                && p.received_offset == offset
                && p.activity.as_deref() == Some(why)
        })
    };
    for coalescing in [false, true] {
        let mut n = if coalescing {
            crate::public_stream::Normalizer::admitted_coalescing(&grant)
        } else {
            crate::public_stream::Normalizer::admitted(&grant)
        };
        assert!(n.judges());
        let mut settled = false;
        let mut normalise = |frame: &Frame, offset: u64| {
            crate::process::normalise(
                &mut n,
                crate::public_stream::Mode::CodexAppServer,
                frame,
                offset,
                &mut settled,
            )
        };
        // The same completion read whole is decided.
        let (_, verdict) = normalise(
            &Frame::Line(completion("one-verdict-line", "ONE_VERDICT_LINE")),
            0,
        );
        assert_eq!(verdict, Some(Verdict::Decided), "coalescing {coalescing}");
        let (parts, verdict) = normalise(
            &reduced(
                completion("one-verdict-reduced", "ONE_VERDICT_REDUCED"),
                "agentMessage",
            ),
            1,
        );
        assert_eq!(
            verdict,
            Some(Verdict::Withheld("native_frame_reduced")),
            "coalescing {coalescing}"
        );
        assert!(
            gap_at(&parts, 1, "native_frame_reduced"),
            "coalescing {coalescing}: {parts:?}"
        );
        let tool = json!({"method": "item/completed", "params": {"threadId": "one-verdict-thread",
            "turnId": "one-verdict-turn", "item": {"type": "commandExecution", "id": "one-verdict-tool",
            "command": "true", "status": "completed"}}})
        .to_string()
        .into_bytes();
        let (parts, verdict) = normalise(&reduced(tool, "commandExecution"), 2);
        assert_eq!(verdict, None, "coalescing {coalescing}");
        assert!(
            gap_at(&parts, 2, "native_frame_reduced"),
            "coalescing {coalescing}: {parts:?}"
        );
        let (parts, verdict) = normalise(
            &Frame::Partial(completion("one-verdict-partial", "ONE_VERDICT_PARTIAL")),
            3,
        );
        assert_eq!(
            verdict,
            Some(Verdict::Withheld("native_frame_incomplete_or_skipped")),
            "coalescing {coalescing}"
        );
        assert!(
            gap_at(&parts, 3, "native_frame_incomplete_or_skipped"),
            "coalescing {coalescing}: {parts:?}"
        );
        assert!(
            !parts.iter().any(|p| p.text.contains("ONE_VERDICT_PARTIAL")),
            "coalescing {coalescing}"
        );
    }
}

/// A sequence of the equivalence test: its name, the admission of its channel, its frames, and the deciding item (id,
/// text) when it has one.
type OneVerdictSequence = (
    String,
    crate::compat::admission::Admission,
    Vec<Value>,
    Option<(String, String)>,
);

/// The sequences the equivalence test drives: the recorded codex App Server turns under tests/fixtures/protocol and
/// the committed excerpts, each on the family its version selects (0.171.0, which no family admits, on v2: the
/// agreement holds whatever the stream decides), and the probe shapes above (review A5's p3 and p10 on
/// codex-app-server-v1); each with the item whose verdict decides the final text (the last agentMessage completed in
/// its turn that is no duplicate).
fn one_verdict_sequences() -> Vec<OneVerdictSequence> {
    let read = |path: &str, skip: usize| -> Vec<Value> {
        std::fs::read_to_string(format!(
            "{}/../../tests/fixtures/{path}",
            env!("CARGO_MANIFEST_DIR")
        ))
        .expect(path)
        .lines()
        .skip(skip)
        .map(|l| serde_json::from_str(l).expect("a frame"))
        .collect()
    };
    let last_answer = |frames: &[Value]| {
        let done = frames
            .iter()
            .position(|f| f["method"] == "turn/completed")
            .unwrap_or(frames.len());
        frames[..done]
            .iter()
            .rev()
            .find(|f| {
                f["method"] == "item/completed" && f["params"]["item"]["type"] == "agentMessage"
            })
            .map(|f| {
                (
                    f["params"]["item"]["id"]
                        .as_str()
                        .unwrap_or_default()
                        .to_owned(),
                    f["params"]["item"]["text"]
                        .as_str()
                        .unwrap_or_default()
                        .to_owned(),
                )
            })
    };
    let v1 = || admitted_app_server("codex-app-server-v1", "codex-cli 0.166.0");
    let mut out = Vec::new();
    for case in ["turn", "resume", "steer", "interrupt"] {
        let frames = read(
            &format!("protocol/codex/0.166.0/app-server-{case}/stdout.jsonl"),
            0,
        );
        let answer = last_answer(&frames);
        out.push((format!("0.166.0 app-server-{case}"), v1(), frames, answer));
    }
    for version in ["0.171.0", "0.174.0"] {
        let frames = read(
            &format!("protocol/codex/{version}/app-server-read-file-success/stdout.jsonl"),
            0,
        );
        let answer = last_answer(&frames);
        out.push((
            format!("{version} app-server-read-file-success"),
            one_verdict_v2(),
            frames,
            answer,
        ));
    }
    for case in ["app-ro-new", "app-ro-resumed", "app-control"] {
        let frames = read(
            &format!("commander-readonly/excerpts/codex/{case}.stdout.excerpt.jsonl"),
            1,
        );
        let answer = last_answer(&frames);
        out.push((
            format!("excerpt {case}"),
            one_verdict_v2(),
            frames.clone(),
            answer.clone(),
        ));
        let mut null = frames;
        for f in &mut null {
            if f["method"] == "item/completed" && f["params"]["item"]["type"] == "agentMessage" {
                f["params"]["item"]["moderation"] = Value::Null;
            }
        }
        out.push((
            format!("excerpt {case}, moderation null"),
            one_verdict_v2(),
            null,
            answer,
        ));
    }
    // The probe shapes.
    let (base, first, last, id) = one_verdict_base();
    let text = one_verdict_text(&base, last);
    let shape =
        |frames: Vec<Value>, id: &str, text: &str| (frames, Some((id.to_owned(), text.to_owned())));
    let mut shapes = Vec::new();
    let mut d1 = base.clone();
    d1[last]["params"]["item"]["moderation"] = one_verdict_hide();
    d1.insert(last + 1, base[first].clone());
    shapes.push(("d1", shape(d1, &id, &text)));
    let mut d2 = base.clone();
    d2[one_verdict_started(&base, &id)]["params"]["item"]["displayOverride"] =
        json!("ONE_VERDICT_OVERRIDE");
    shapes.push(("d2", shape(d2, &id, &text)));
    let thread = base[last]["params"]["threadId"].clone();
    let turn = base[last]["params"]["turnId"].clone();
    let mut d2b = base.clone();
    d2b.insert(
        last,
        json!({"method": "item/agentMessage/delta", "params": {"threadId": thread, "turnId": turn,
            "itemId": id, "delta": "ONE_VERDICT_DELTA", "oneVerdictUnreviewed": true}}),
    );
    shapes.push(("d2b", shape(d2b, &id, &text)));
    let mut d3 = base.clone();
    let mut other = base[last].clone();
    other["params"]["turnId"] = json!("one-verdict-other-turn");
    other["params"]["item"]["text"] = json!("ONE_VERDICT_OTHER_TURN_TEXT");
    d3.insert(one_verdict_started(&base, &id), other);
    shapes.push(("d3", shape(d3, &id, &text)));
    let mut d4 = base.clone();
    d4[last]["oneVerdictEnvelope"] = json!(1);
    d4.insert(last + 1, base[last].clone());
    shapes.push(("d4", shape(d4, &id, &text)));
    let mut d5 = base.clone();
    let started = one_verdict_started(&base, &id);
    d5[started] = json!({"method": "item/agentMessage/delta", "params": {"threadId": thread,
        "turnId": turn, "itemId": id, "delta": "ONE_VERDICT_DELTA"}});
    let tool = base
        .iter()
        .position(|f| {
            f["method"] == "item/started" && f["params"]["item"]["type"] == "commandExecution"
        })
        .expect("a tool");
    let mut named = base[tool].clone();
    named["params"]["item"]["id"] = json!(id);
    d5.insert(started + 1, named);
    shapes.push(("d5", shape(d5, &id, &text)));
    let (b3, b3_last, [c1_start, c1_done, f1_start, f1_hide, f1_valid, c1_bad]) = one_verdict_b3();
    let mut a = b3.clone();
    a.splice(
        b3_last + 1..b3_last + 1,
        [
            c1_start.clone(),
            c1_done.clone(),
            f1_start.clone(),
            f1_hide,
            c1_done,
        ],
    );
    shapes.push(("3A", shape(a, "b3-f1", "B3_HIDDEN_TEXT")));
    let mut b = b3;
    b.splice(
        b3_last + 1..b3_last + 1,
        [c1_start, c1_bad.clone(), f1_start, f1_valid, c1_bad],
    );
    shapes.push(("3B", shape(b, "b3-f1", "B3_VALID_FINAL")));
    for (name, (frames, answer)) in shapes {
        out.push((format!("probe {name}"), one_verdict_v2(), frames, answer));
    }
    // Review A5's p1, p2 and p4 (codex-app-server-v2), p3 and p10 (codex-app-server-v1) (S2BP-R-600).
    out.push((
        "probe p1".to_owned(),
        one_verdict_v2(),
        one_verdict_p1_early(&base),
        Some((id.clone(), text.clone())),
    ));
    let (p2, p2_id, p2_text) = one_verdict_p2_tainted_stream();
    out.push((
        "probe p2".to_owned(),
        one_verdict_v2(),
        p2,
        Some((p2_id, p2_text)),
    ));
    let (p3, _, p3_id, p3_text) = one_verdict_p3_v1_reuse();
    out.push((
        "probe p3".to_owned(),
        one_verdict_v1(),
        p3,
        Some((p3_id, p3_text)),
    ));
    let (p4, p4_id, p4_text) = one_verdict_p4_foreign_turn_completed();
    out.push((
        "probe p4".to_owned(),
        one_verdict_v2(),
        p4,
        Some((p4_id, p4_text)),
    ));
    let (p10, p10_id, p10_text) = one_verdict_p10_v1_tainted_delta();
    out.push((
        "probe p10".to_owned(),
        one_verdict_v1(),
        p10,
        Some((p10_id, p10_text)),
    ));
    out
}

/// The final_text_withheld diagnostics among `recorded`.
fn one_verdict_diagnosed(recorded: &[Recorded]) -> Vec<Value> {
    recorded
        .iter()
        .filter_map(|r| match r {
            Recorded::Event { payload, .. }
                if payload["reason"] == crate::public_stream::hold::FINAL_TEXT_WITHHELD =>
            {
                Some(payload.clone())
            }
            _ => None,
        })
        .collect()
}

/// What frame `k` published (`parts`) agrees with the verdict on it (DC-S2BP-ONE-VERDICT): every agentMessage
/// completion a judging normaliser fed has one; decided by a Full display decision, a complete message part on its block
/// and no gap there; decided otherwise, none of its text; withheld, no complete message part on its block and none of
/// its text; a duplicate, nothing made at its offset.
fn one_verdict_agrees(
    name: &str,
    frame: &Value,
    k: usize,
    judges: bool,
    verdict: Option<crate::public_stream::hold::Verdict>,
    parts: &[hoh_core::public_output::PublicPart],
) {
    use crate::public_stream::hold::{self, Verdict};
    use hoh_core::public_output::PublicKind;
    let item = &frame["params"]["item"];
    let completion = frame["method"] == "item/completed" && item["type"] == "agentMessage";
    assert_eq!(
        verdict.is_some(),
        judges && completion,
        "{name}: frame {k} has a verdict exactly when it is a judged completion"
    );
    let block = format!("message/{}", item["id"].as_str().unwrap_or_default());
    let text = item["text"].as_str().unwrap_or_default().trim();
    let on: Vec<_> = parts.iter().filter(|p| p.block_key == block).collect();
    let complete = on
        .iter()
        .any(|p| p.kind == PublicKind::Message && p.complete);
    let leaks = !text.is_empty() && parts.iter().any(|p| p.text.contains(text));
    match verdict {
        None => {}
        Some(Verdict::Decided) if hold::decision(item.get("moderation")) == hold::Display::Full => {
            assert!(
                complete && !on.iter().any(|p| p.kind == PublicKind::Gap),
                "{name}: frame {k} decided whole"
            );
        }
        Some(Verdict::Decided) => assert!(!leaks, "{name}: frame {k} decided by its notice"),
        Some(Verdict::Withheld(why)) => {
            assert!(!complete && !leaks, "{name}: frame {k} withheld ({why})");
        }
        Some(Verdict::Repeated) => assert!(
            !parts.iter().any(|p| p.received_offset == k as u64),
            "{name}: frame {k} a duplicate"
        ),
    }
}

#[tokio::test]
async fn test_011_05_s2bp_fix3_one_verdict_equivalence_of_the_stdout_readers_stream_and_the_drivers_final_text()
 {
    // DC-S2BP-ONE-VERDICT, the equivalence: each sequence goes through the product's stdout reader (process.rs
    // read_stdout, with its normaliser and a public channel the sequence's family admits) and through the driver (the
    // runner's mode replay of the same bytes on a turn with that channel). The reader hands every frame on with its
    // normaliser's verdict, the same frame by frame as a normaliser of the channel gives it in either coalescing mode,
    // and each verdict agrees with what its frame published; the driver on the reader's own verdicts and the replay on
    // its judge's end with the same final text and diagnostics; with the channel's queue closed from the start the
    // reader's verdicts are the same; a completion that comes without a verdict is withheld. Per item: the driver's final text is the deciding item's text exactly when the
    // reader's stream published that block's text whole, else a notice holding none of it.
    use crate::public_stream::hold::Verdict;
    for (name, admission, frames, answer) in one_verdict_sequences() {
        let bytes: String = frames.iter().map(|f| format!("{f}\n")).collect();
        let (publisher, receiver) =
            crate::public_stream::channel(crate::public_stream::Mode::CodexAppServer, &admission);
        let (delivered, parts) =
            crate::process::read_stdout_for_test(bytes.as_bytes(), publisher, Some(receiver)).await;
        let judged = |delivered: &[crate::process::JudgedFrame]| -> Vec<Option<Verdict>> {
            delivered
                .iter()
                .filter_map(|(event, verdict)| {
                    matches!(event, crate::process::Event::Frame(_)).then_some(*verdict)
                })
                .collect()
        };
        let verdicts = judged(&delivered);
        assert_eq!(
            verdicts.len(),
            frames.len(),
            "{name}: the driver gets every frame"
        );
        // The channel's delivery never counts: with its queue closed from the start (nothing published), the reader's
        // normaliser judges every frame as it does when every part is delivered. That the reader met the closed queue
        // shows in its report alone: no receiver can show a part it never got (S2BP-R-602).
        let (publisher, receiver) =
            crate::public_stream::channel(crate::public_stream::Mode::CodexAppServer, &admission);
        drop(receiver);
        let (report, closed, _) =
            crate::process::read_stdout_report_for_test(bytes.as_bytes(), publisher, None).await;
        assert!(
            report.public_gap.is_some(),
            "{name}: the reader met the closed queue (its public gap is set)"
        );
        assert_eq!(judged(&closed), verdicts, "{name}: the queue closed");
        let grant = admission.grant(crate::compat::Transport::AppServer);
        for coalescing in [false, true] {
            let mut n = if coalescing {
                crate::public_stream::Normalizer::admitted_coalescing(&grant)
            } else {
                crate::public_stream::Normalizer::admitted(&grant)
            };
            let mut settled = false;
            for (k, frame) in frames.iter().enumerate() {
                let (own, verdict) = crate::process::normalise(
                    &mut n,
                    crate::public_stream::Mode::CodexAppServer,
                    &crate::frame::Frame::Line(frame.to_string().into_bytes()),
                    k as u64,
                    &mut settled,
                );
                assert_eq!(
                    verdict, verdicts[k],
                    "{name}: frame {k} (coalescing {coalescing})"
                );
                one_verdict_agrees(&name, frame, k, n.judges(), verdict, &own);
            }
        }
        let (publisher, _receiver) =
            crate::public_stream::channel(crate::public_stream::Mode::CodexAppServer, &admission);
        let mut turn = replay_turn();
        turn.public = Some(publisher);
        let mut reader = verdicts.iter().copied();
        let Ok(app_server::Drove::Ended(on_reader)) =
            app_server::drove_judged(bytes.as_bytes(), &turn, |_| reader.next().flatten())
        else {
            panic!("{name}: the replay on the reader's verdicts ended");
        };
        let Ok(app_server::Drove::Ended(driven)) = app_server::drove(bytes.as_bytes(), &turn)
        else {
            panic!("{name}: the replay ended");
        };
        assert_eq!(on_reader.reply, driven.reply, "{name}");
        assert_eq!(
            one_verdict_diagnosed(&on_reader.recorded),
            one_verdict_diagnosed(&driven.recorded),
            "{name}"
        );
        // A judged channel's completion that reached the driver without the stream's verdict is withheld: the driver
        // never decides it by itself.
        let Ok(app_server::Drove::Ended(unjudged)) =
            app_server::drove_judged(bytes.as_bytes(), &turn, |_| None)
        else {
            panic!("{name}: the replay without verdicts ended");
        };
        if answer.is_some() && verdicts.iter().any(Option::is_some) {
            let got = unjudged.reply.clone().unwrap_or_default();
            assert!(
                got.starts_with("回答已被"),
                "{name}: without a verdict: {got}"
            );
            assert!(
                one_verdict_diagnosed(&unjudged.recorded)
                    .iter()
                    .all(|d| d["why"] == "no_public_verdict"),
                "{name}: without a verdict"
            );
        }
        let Some((id, text)) = answer else {
            assert_eq!(driven.reply, None, "{name}");
            continue;
        };
        if one_verdict_whole(&parts, &id, &text) {
            assert_eq!(driven.reply.as_deref(), Some(text.as_str()), "{name}");
        } else {
            let got = driven.reply.unwrap_or_default();
            assert!(got.starts_with("回答已被"), "{name}: {got}");
            assert!(
                text.trim().is_empty() || !got.contains(text.trim()),
                "{name}: {got}"
            );
        }
    }
}

#[tokio::test]
async fn test_011_05_low10_r150_public_eof_does_not_wait_for_the_held_turn()
-> Result<(), Box<dyn std::error::Error>> {
    // A scripted gate closes stdout but remains held: ended cannot finish until we drop open.
    // No native agent is started, and the assertion follows cleanup even for the sender-retention mutant.
    let dir = tempfile::tempdir()?;
    let mut turn = replay_turn();
    turn.launch.exec_help = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../tests/fixtures/protocol/codex/0.166.0/help-exec.txt"
    ))?;
    turn.launch.program = "/bin/true".into();
    turn.launch.cwd = dir.path().to_path_buf();
    turn.logs = dir.path().join("logs");
    turn.spawner = hoh_core::spawn::Direct::shared();
    let (publisher, mut receiver) = crate::public_stream::channel(
        crate::public_stream::Mode::CodexExec,
        &crate::compat::admission::testing::admitted(crate::compat::Transport::Exec),
    );
    turn.public = Some(publisher);
    let gate = GateCommand {
        program: "sh".into(),
        args: vec![
            "-c".into(),
            r#"exec 1>&-; read -r go; exec "$@""#.into(),
            "gate".into(),
        ],
        env_remove: Vec::new(),
        env: Vec::new(),
        expect: None,
        status: None,
    };
    let attempt = AttemptRef {
        attempt_id: "p/low10-codex".to_owned(),
        session_id: "s".to_owned(),
        role: "developer".to_owned(),
        agent_version: String::new(),
    };
    let held = start(&attempt, &turn, &gate).map_err(|r| format!("{}: {}", r.code, r.detail))?;
    drop(turn);
    let closed = tokio::time::timeout(Duration::from_secs(1), async {
        while receiver.recv().await.is_some() {}
    })
    .await
    .is_ok();
    let was_held = !held.ended.is_finished();
    drop(held.open);
    let facts = tokio::time::timeout(Duration::from_secs(10), held.ended).await??;
    assert!(facts.group_reaped, "the test's gate must be reaped");
    assert!(
        was_held,
        "the gate must still be held when public EOF is observed"
    );
    assert!(
        closed,
        "FLAKE25-R-150: ended retained a Publisher after stdout EOF"
    );
    Ok(())
}

#[tokio::test]
async fn gate_environment_removals_precede_attempt_values() -> Result<(), Box<dyn std::error::Error>>
{
    // S2D-RCA-007P: inspect the actual command at the spawn boundary without starting a native agent.
    #[derive(Debug)]
    struct EnvironmentProbe;
    impl hoh_core::spawn::Spawner for EnvironmentProbe {
        fn helper(
            &self,
            command: &mut std::process::Command,
            _stderr: hoh_core::spawn::HelperStderr,
        ) -> std::io::Result<hoh_core::spawn::Helper> {
            let change = |name: &str| {
                command
                    .get_envs()
                    .find(|(key, _)| *key == name)
                    .map(|(_, value)| value)
            };
            assert!(
                change("HOH_DEBUG_S2E_REMOVED") == Some(None),
                "HOH_DEBUG_S2E_REMOVED was not removed at the adapter spawn boundary"
            );
            assert!(
                change("HOH_ATTEMPT_ID") == Some(Some(std::ffi::OsStr::new("current-attempt"))),
                "HOH_ATTEMPT_ID must be set after env_remove"
            );
            Err(std::io::Error::other(
                "S2E environment observed; no process started",
            ))
        }

        fn host(
            &self,
            _command: &mut std::process::Command,
        ) -> std::io::Result<hoh_core::spawn::WaitOnly> {
            Err(std::io::Error::other("S2E probe cannot start a host"))
        }
    }
    let dir = tempfile::Builder::new()
        .prefix("s2e-adapter-env-")
        .tempdir()?;
    let mut turn = replay_turn();
    turn.launch.exec_help =
        include_str!("../../../../tests/fixtures/protocol/codex/0.174.0/help-exec.txt").to_owned();
    turn.launch.cwd = dir.path().to_owned();
    turn.logs = dir.path().join("logs");
    turn.spawner = std::sync::Arc::new(EnvironmentProbe);
    let gate = GateCommand {
        program: dir.path().join("never-started-gate"),
        args: Vec::new(),
        env_remove: vec!["HOH_DEBUG_S2E_REMOVED".into(), "HOH_ATTEMPT_ID".into()],
        env: vec![("HOH_ATTEMPT_ID".into(), "current-attempt".into())],
        expect: None,
        status: None,
    };
    let attempt = crate::adapter::AttemptRef {
        attempt_id: "s2e-attempt".to_owned(),
        session_id: "s2e-session".to_owned(),
        role: "developer".to_owned(),
        agent_version: "scripted".to_owned(),
    };
    let refused = start(&attempt, &turn, &gate)
        .err()
        .ok_or("probe unexpectedly started")?;
    assert_eq!(refused.code, "SPAWN");
    assert!(refused.detail.contains("S2E environment observed"));
    Ok(())
}

// C10b New-interface, partner C10 and slice E's E3. Abandon during N's
// own publication cannot take away its driver diagnostic or adapter.item.
#[tokio::test]
async fn test_011_05_reread_abandon_preserves_the_drivers_reduced_frame_and_item() {
    use crate::adapter::{AttemptRef, Observer, Stop, Watch};
    use hoh_core::kinds::ProducedEventKind;
    let (publisher, _undrained) = crate::process::toolstream_c2a::v2();
    let turn = Turn {
        public: Some(publisher.clone()),
        ..replay_turn()
    };
    let (stdin, _read) = tokio::net::unix::pipe::pipe().unwrap();
    crate::process::toolstream_c2b::drive_abandoned(publisher, stdin, async |mut process| {
        let attempt = AttemptRef {
            attempt_id: "attempt".into(), session_id: "session".into(),
            role: "developer".into(), agent_version: String::new(),
        };
        let (_sender, mut steers) = mpsc::channel(1);
        let result = app_server::drive(
            None, &attempt, &turn, &mut process,
            Stop::Native(&tokio::sync::Notify::new()), &mut steers,
            &mut Vec::new(), None, &mut Watch::new(None),
            Observer::default(), app_server::judges(&turn),
        ).await.unwrap();
        let app_server::Drove::Ended(driven) = result else { panic!("unexpected degrade") };
        assert_eq!(driven.recorded.iter().filter(|event| matches!(event,
            Recorded::Event { key, kind: ProducedEventKind::AdapterDiagnostic, payload }
            if key.starts_with("frame-reduced-") && payload["reason"] == "known item strings truncated"
        )).count(), 1);
        assert_eq!(driven.recorded.iter().filter(|event| matches!(event,
            Recorded::Event { kind: ProducedEventKind::AdapterItem, payload, .. }
            if payload["method"] == "item/completed" && payload["itemId"] == "X"
                && payload["aggregatedOutput"]["truncated"] == true
        )).count(), 1);
    }).await;
}
