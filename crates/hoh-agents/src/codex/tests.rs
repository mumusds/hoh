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
