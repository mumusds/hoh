//! The doctor's conclusions from status output and the compat manifest, and its JSON line (ADR-015).

use super::assess::{conclusion, protocol, public_stream, remedy};
use super::report::{Auth, Protocol};
use hoh_agents::compat::{
    Agent, AgentEntry, CompatManifest, SUITE_SET_SHA256, Suite, SuiteStatus, Transport,
};
use hoh_agents::probe::Captured;
use hoh_core::staffing::Compat;
use std::collections::BTreeMap;
use std::os::unix::process::ExitStatusExt;

fn out(code: i32, stdout: &str, stderr: &str) -> Captured {
    Captured {
        status: std::process::ExitStatus::from_raw(code << 8),
        stdout: stdout.as_bytes().to_vec(),
        stderr: stderr.as_bytes().to_vec(),
    }
}

#[test]
fn status_commands_say_logged_in_or_not_and_nothing_else_counts() {
    let canary = "token sk-CANARY-0123\n";
    for (agent, answer, want) in [
        (
            Agent::Codex,
            out(0, "", "Logged in using ChatGPT\n"),
            Some(Auth::NotVerified),
        ),
        (
            Agent::Codex,
            out(0, canary, "Logged in using an API key - sk-***\n"),
            Some(Auth::NotVerified),
        ),
        (
            Agent::Codex,
            out(1, "", "Not logged in\n"),
            Some(Auth::Missing),
        ),
        (
            Agent::Codex,
            out(1, "", "Error loading configuration\n"),
            None,
        ),
        (Agent::Codex, out(1, "", "Logged in using ChatGPT\n"), None),
        (
            Agent::Claude,
            out(
                0,
                "{\n  \"loggedIn\": true,\n  \"authMethod\": \"claude.ai\"\n}\n",
                "",
            ),
            Some(Auth::NotVerified),
        ),
        (
            Agent::Claude,
            out(1, "{\"loggedIn\": false}", ""),
            Some(Auth::Missing),
        ),
        (
            Agent::Claude,
            out(0, &format!("{canary}{{\"loggedIn\": true}}\n"), ""),
            Some(Auth::NotVerified),
        ),
        (Agent::Claude, out(0, "logged in", ""), None),
        // A positive answer counts only from a command that succeeded (M1T07R-12).
        (Agent::Claude, out(1, "{\"loggedIn\": true}", ""), None),
        (
            Agent::Pi,
            out(1, "{\"status\":\"ready\",\"provider\":\"p\"}\n", ""),
            None,
        ),
        (Agent::Claude, out(0, "{\"loggedIn\": \"yes\"}", ""), None),
        (
            Agent::Pi,
            out(0, "{\"status\":\"ready\",\"provider\":\"p\"}\n", ""),
            Some(Auth::NotVerified),
        ),
        (
            Agent::Pi,
            out(
                1,
                "{\"status\":\"not_ready\",\"provider\":\"p\",\"reason\":\"credentials_not_configured\"}\n",
                "",
            ),
            Some(Auth::Missing),
        ),
        (
            Agent::Pi,
            out(
                1,
                "{\"status\":\"not_ready\",\"reason\":\"provider_not_found\"}\n",
                "",
            ),
            None,
        ),
        (Agent::Pi, out(1, "", "boom"), None),
    ] {
        assert_eq!(
            conclusion(agent, &answer),
            want,
            "{agent:?} {:?}",
            String::from_utf8_lossy(&answer.stdout)
        );
    }
}

fn entry(transport: Transport) -> AgentEntry {
    AgentEntry {
        cli_version: "x 1".to_owned(),
        launcher_path: "/bin/x".to_owned(),
        launcher_sha256: "a".repeat(64),
        implementation_path: "/bin/x".to_owned(),
        implementation_sha256: "b".repeat(64),
        transport,
        help_sha256: "c".repeat(64),
        schema_sha256: Some("d".repeat(64)),
        capabilities: BTreeMap::new(),
        suite: Suite {
            status: SuiteStatus::NotRun,
            fixture_set_sha256: "f".repeat(64),
            run_at: None,
            cases: None,
        },
    }
}

#[test]
fn only_a_registered_passing_version_is_compatible() {
    let installed = entry(Transport::AppServer);
    assert_eq!(
        protocol(&installed, None, Agent::Codex).0,
        Protocol::Unknown,
        "no manifest"
    );
    let mut known = installed.clone();
    known.suite.status = SuiteStatus::Pass;
    // Recorded by this build's suite (docs/adr/ADR-030.md decision 9: the doctor judges through `compat::verdict`).
    known.suite.fixture_set_sha256 = SUITE_SET_SHA256.clone();
    let manifest =
        |e: &AgentEntry| CompatManifest::new(BTreeMap::from([(Agent::Codex, e.clone())]));
    assert_eq!(
        protocol(&installed, Some(&manifest(&known)), Agent::Codex).0,
        Protocol::Compatible
    );
    assert_eq!(
        protocol(&installed, Some(&manifest(&known)), Agent::Claude).0,
        Protocol::Unknown,
        "another agent"
    );
    for change in [
        |e: &mut AgentEntry| e.implementation_sha256 = "e".repeat(64),
        |e: &mut AgentEntry| e.help_sha256 = "e".repeat(64),
        |e: &mut AgentEntry| e.schema_sha256 = None,
        |e: &mut AgentEntry| e.suite.status = SuiteStatus::Fail,
        |e: &mut AgentEntry| e.suite.status = SuiteStatus::NotRun,
    ] {
        let mut other = known.clone();
        change(&mut other);
        assert_eq!(
            protocol(&installed, Some(&manifest(&other)), Agent::Codex).0,
            Protocol::Unknown
        );
    }
    let exec = entry(Transport::Exec);
    let mut known_exec = exec.clone();
    known_exec.suite.status = SuiteStatus::Pass;
    known_exec.suite.fixture_set_sha256 = SUITE_SET_SHA256.clone();
    assert_eq!(
        protocol(&exec, Some(&manifest(&known_exec)), Agent::Codex).0,
        Protocol::Degraded
    );
}

#[test]
fn a_pass_of_another_suite_set_is_unknown() {
    // docs/adr/ADR-030.md decision 9: doctor, the gate and staffing share `compat::verdict`, so a PASS this build's
    // suite did not earn (another suite set: another HoH build's requests, checks or replays) verifies nothing, though
    // the identity, the hashes and the version all match; the detail says why.
    let installed = entry(Transport::AppServer);
    let mut known = installed.clone();
    known.suite.status = SuiteStatus::Pass;
    known.suite.run_at = Some(Some("2026-11-14T00:00:00Z".to_owned()));
    known.suite.fixture_set_sha256 = "0".repeat(64);
    assert_ne!(known.suite.fixture_set_sha256, *SUITE_SET_SHA256);
    let manifest = CompatManifest::new(BTreeMap::from([(Agent::Codex, known.clone())]));
    let (found, detail) = protocol(&installed, Some(&manifest), Agent::Codex);
    assert_eq!(found, Protocol::Unknown);
    let detail = detail.unwrap_or_default();
    assert!(
        detail.contains(&"0".repeat(64)) && detail.contains(SUITE_SET_SHA256.as_str()),
        "{detail}"
    );
    // The launcher's path is part of the identity the verdict compares (M2T15D-104).
    let mut moved = known;
    moved.suite.fixture_set_sha256 = SUITE_SET_SHA256.clone();
    moved.launcher_path = "/usr/local/bin/x".to_owned();
    let manifest = CompatManifest::new(BTreeMap::from([(Agent::Codex, moved)]));
    assert_eq!(
        protocol(&installed, Some(&manifest), Agent::Codex).0,
        Protocol::Unknown
    );
}

#[test]
fn the_json_form_is_one_line_with_line_separators_escaped() {
    use super::report::{HohDir, Report, Runtime, Summary, Tool, json};
    let none = Tool {
        installed: false,
        path: None,
        version: None,
        protocol: Protocol::Unknown,
        detail: Some("a\u{2028}b\u{2029}c".to_owned()),
    };
    let report = Report {
        schema_version: "1.0",
        mode: "default",
        resources: super::report::Resources::embedded(),
        agents: BTreeMap::new(),
        runtime: Runtime {
            git: none.clone(),
            node: none,
            pi_plugins: Vec::new(),
            project_hoh: HohDir {
                path: "/p/.hoh".to_owned(),
                exists: false,
                writable: true,
                detail: None,
            },
            host: serde_json::json!({"state": "not_running"}),
        },
        summary: Summary {
            blocking: Vec::new(),
            unverified: Vec::new(),
            warnings: Vec::new(),
            exit_code: 0,
        },
        probes: Vec::new(),
        hashes: Vec::new(),
    };
    let line = json(&report);
    assert!(line.ends_with('\n') && line.matches('\n').count() == 1);
    assert!(!line.contains('\u{2028}') && !line.contains('\u{2029}'));
    assert!(line.contains("a\\u2028b\\u2029c"));
    let back: serde_json::Value = serde_json::from_str(&line).expect("json");
    assert_eq!(back["runtime"]["git"]["detail"], "a\u{2028}b\u{2029}c");
}

#[test]
fn a_live_turn_is_verified_only_when_it_settled_with_the_token() {
    use super::live::auth_of;
    use hoh_core::lifecycle::AttemptState::*;
    assert_eq!(
        auth_of(Settled, None, Some("HOH-DOCTOR-OK")),
        Auth::Verified
    );
    assert_eq!(
        auth_of(Settled, None, Some("ok")),
        Auth::Unknown,
        "settled without the token"
    );
    assert_eq!(auth_of(Settled, None, None), Auth::Unknown);
    assert_eq!(auth_of(Failed, Some("BLOCKED_AUTH"), None), Auth::Missing);
    assert_eq!(
        auth_of(Failed, Some("PERMANENT_EXTERNAL"), Some("HOH-DOCTOR-OK")),
        Auth::Unknown
    );
    assert_eq!(
        auth_of(Cancelled, None, Some("HOH-DOCTOR-OK")),
        Auth::Unknown
    );
}

/// `doctor --live` drives a Pi version whose recorded traffic has `agent_settled` by that event, any other by the
/// `get_state` check, so a Pi without the event is verified rather than left to its deadline (M1R-06).
#[test]
fn live_pi_relies_on_agent_settled_only_for_a_recorded_version()
-> Result<(), Box<dyn std::error::Error>> {
    use super::live::{Prepared, prepare};
    use std::os::unix::fs::PermissionsExt;
    let tmp = tempfile::tempdir()?;
    let help = tmp.path().join("help.txt");
    std::fs::copy(
        concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../tests/fixtures/protocol/pi/1.5.0/help.txt"
        ),
        &help,
    )?;
    let launcher = tmp.path().join("pi");
    std::fs::write(&launcher, format!("#!/bin/sh\ncat '{}'\n", help.display()))?;
    std::fs::set_permissions(&launcher, std::fs::Permissions::from_mode(0o755))?;
    let env = hoh_agents::probe::ProbeEnv {
        path: std::env::var_os("PATH").unwrap_or_default(),
        fixture_root: None,
        timeout: std::time::Duration::from_secs(5),
        log: None,
        deadline: None,
        cancel: None,
        spawner: hoh_core::spawn::Direct::shared(),
    };
    for (version, settled) in [
        (Some("1.5.0"), true),
        (Some("1.6.0"), true),
        (Some("1.7.0"), false),
        (None, false),
    ] {
        let prepared = prepare(
            Agent::Pi,
            &launcher,
            tmp.path(),
            tmp.path().join("logs"),
            &env,
            &BTreeMap::new(),
            version,
        )?;
        let Prepared::Pi(turn) = prepared else {
            return Err("not a pi turn".into());
        };
        assert_eq!(turn.launch.settled_event, settled, "{version:?}");
    }
    Ok(())
}

#[test]
fn the_remedy_keeps_the_compat_suites_note_when_the_login_has_one_too() {
    // M1QA-09: an agent both logged out and of an unknown protocol gets both notes; before, the login's replaced the
    // compat suite's.
    let login = "运行 codex login 登录".to_owned();
    let pending = Compat::Pending("the compat manifest has no entry for codex".to_owned());
    let both = remedy(Protocol::Unknown, &pending, Some(login.clone())).unwrap_or_default();
    assert!(both.contains(&login), "{both}");
    assert!(both.contains("兼容套件"), "{both}");
    assert_eq!(
        remedy(Protocol::Compatible, &Compat::Verified, Some(login.clone())),
        Some(login)
    );
    assert!(remedy(Protocol::Unknown, &pending, None).is_some_and(|n| n.contains("兼容套件")));
    assert_eq!(remedy(Protocol::Compatible, &Compat::Verified, None), None);
}

#[test]
fn only_a_pending_implementation_is_told_the_suite_runs_in_the_maintenance_window() {
    // docs/adr/ADR-043.md decision 5 ("Failed/Undecided 显示实际失败/未知，不反复假报待自动重试") and ADR-030 decision 10
    // (the same identity's FAIL or undecided suite is not run again; another identity or HoH build is): a pending
    // implementation is told the host runs the suite once no write lease holds; one the suite failed or could not
    // decide is told what makes it run again, never that it will run by itself.
    let pending =
        remedy(Protocol::Unknown, &Compat::Pending("x".to_owned()), None).unwrap_or_default();
    assert!(
        pending.contains("没有写租约时自动运行兼容套件"),
        "{pending}"
    );
    for verdict in [
        Compat::Failed("f".to_owned()),
        Compat::Undecided("u".to_owned()),
    ] {
        for login in [None, Some("运行 codex login 登录".to_owned())] {
            let note = remedy(Protocol::Unknown, &verdict, login.clone()).unwrap_or_default();
            assert!(
                !note.contains("没有写租约时自动运行兼容套件") && !note.contains("即登记该版本"),
                "{verdict:?}: {note}"
            );
            assert!(
                note.contains("不再自动运行兼容套件") && note.contains("换用其他版本"),
                "{verdict:?}: {note}"
            );
            if let Some(login) = login {
                assert!(note.contains(&login), "{note}");
            }
        }
    }
}

/// Every required public case of `transport`'s active family of this build's table, each `status`.
fn public_group(transport: Transport, status: SuiteStatus) -> Vec<hoh_agents::compat::SuiteCase> {
    use hoh_agents::compat::public;
    let table = public::table().expect("this build's family table");
    let family = table
        .of(transport)
        .find(|f| f.active)
        .expect("an active family");
    family
        .cases
        .iter()
        .map(|case| hoh_agents::compat::SuiteCase {
            case: public::case_name(transport, &family.id, case),
            status,
        })
        .collect()
}

#[test]
fn test_011_05_doctor_shows_the_public_stream_admission_per_transport() {
    // docs/adr/ADR-043.md decision 5 without an Attempt: doctor gives each transport a turn of the agent can run (codex
    // on its App Server: exec too) with the host's admission, and when unsupported the version, transport, family
    // candidate, hashes, core verdict and the NOT_RUN case. An unverified version says Pending.
    let mut codex = entry(Transport::AppServer);
    codex.cli_version = "codex-cli 0.171.0".to_owned();
    let mut known = codex.clone();
    known.suite.status = SuiteStatus::Pass;
    known.suite.fixture_set_sha256 = SUITE_SET_SHA256.clone();
    let mut cases = public_group(Transport::AppServer, SuiteStatus::Pass);
    for case in cases.iter_mut() {
        if case.case.ends_with("/schema_closed") {
            case.status = SuiteStatus::NotRun;
        }
    }
    known.suite.cases = Some(cases);
    let manifest = CompatManifest::new(BTreeMap::from([(Agent::Codex, known)]));
    let streams = public_stream(Agent::Codex, &codex, Some(&manifest));
    let transports: Vec<&str> = streams.iter().map(|s| s.transport.as_str()).collect();
    assert_eq!(transports, ["app-server", "exec"]);
    assert!(streams.iter().all(|s| !s.admitted));
    let app = &streams[0];
    assert_eq!(app.family, None);
    assert_eq!(app.candidates, ["codex-app-server-v1"]);
    let detail = app.detail.as_deref().unwrap_or_default();
    for needle in [
        "codex-cli 0.171.0",
        "app-server",
        "codex-app-server-v1",
        &"b".repeat(64),
        SUITE_SET_SHA256.as_str(),
        "Verified",
        "schema_closed",
    ] {
        assert!(detail.contains(needle), "{needle}: {detail}");
    }
    // The same entry with the group PASS: admitted, no detail; exec still unsupported (no exec group of its own).
    let mut passing = codex.clone();
    passing.suite.status = SuiteStatus::Pass;
    passing.suite.fixture_set_sha256 = SUITE_SET_SHA256.clone();
    passing.suite.cases = Some(public_group(Transport::AppServer, SuiteStatus::Pass));
    let manifest = CompatManifest::new(BTreeMap::from([(Agent::Codex, passing)]));
    let streams = public_stream(Agent::Codex, &codex, Some(&manifest));
    assert!(streams[0].admitted && streams[0].detail.is_none());
    assert_eq!(streams[0].family.as_deref(), Some("codex-app-server-v1"));
    assert!(streams[0].candidates.is_empty());
    assert!(!streams[1].admitted);
    let mut claude = entry(Transport::StreamJson);
    claude.cli_version = "2.1.333 (Claude Code)".to_owned();
    let streams = public_stream(Agent::Claude, &claude, None);
    assert_eq!(streams.len(), 1);
    assert_eq!(streams[0].candidates, ["claude-stream-json-v1"]);
    let detail = streams[0].detail.as_deref().unwrap_or_default();
    assert!(
        detail.contains("Pending") && detail.contains("2.1.333"),
        "{detail}"
    );
}

#[test]
fn test_011_05_doctor_never_names_the_sentinel_and_lists_every_family_candidate() {
    // T11S1D-101 (docs/adr/ADR-043.md decisions 1 and 3) without an Attempt: a verified App Server whose record names
    // only the `_unselected` sentinel has no family candidate (none, never the sentinel); one naming two families lists
    // both, sorted. Doctor's JSON item and its detail say the same.
    use hoh_agents::compat::public;
    let codex = entry(Transport::AppServer);
    let case = |family: &str, status| hoh_agents::compat::SuiteCase {
        case: public::case_name(Transport::AppServer, family, public::FAMILY_SELECTION),
        status,
    };
    for (name, cases, want) in [
        (
            "only the sentinel",
            vec![case(public::SENTINEL, SuiteStatus::NotRun)],
            vec![],
        ),
        (
            "two families",
            vec![
                case("codex-app-server-v2", SuiteStatus::Pass),
                case("codex-app-server-v1", SuiteStatus::Pass),
            ],
            vec!["codex-app-server-v1", "codex-app-server-v2"],
        ),
    ] {
        let mut known = codex.clone();
        known.suite.status = SuiteStatus::Pass;
        known.suite.fixture_set_sha256 = SUITE_SET_SHA256.clone();
        known.suite.cases = Some(cases);
        let manifest = CompatManifest::new(BTreeMap::from([(Agent::Codex, known)]));
        let streams = public_stream(Agent::Codex, &codex, Some(&manifest));
        let app = serde_json::to_value(&streams[0]).expect("doctor's item");
        assert_eq!(app["transport"], "app-server", "{name}");
        assert_eq!(app["admitted"], false, "{name}");
        assert_eq!(app["candidates"], serde_json::json!(want), "{name}: {app}");
        assert!(
            !app.to_string().contains(public::SENTINEL),
            "{name}: the sentinel is named as a family candidate: {app}"
        );
        let detail = app["detail"].as_str().unwrap_or_default();
        let shown = match want.is_empty() {
            true => "族候选 （无）；".to_owned(),
            false => format!("族候选 {}；", want.join(", ")),
        };
        assert!(
            detail.contains(&shown),
            "{name}: {shown} missing from {detail}"
        );
    }
}
