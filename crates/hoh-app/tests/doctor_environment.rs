//! DC-S2E-ENV T2 / reviewer P1: product doctor binary with private scripted CLIs; no model call.
#![forbid(clippy::disallowed_methods)]
#![forbid(unsafe_code)]
use serde_json::Value;
use std::os::unix::fs::PermissionsExt;
use std::process::Command;

type R = Result<(), Box<dyn std::error::Error>>;

#[test]
fn doctor_live_strips_inherited_hoh_at_every_fake_cli() -> R {
    let dir = tempfile::Builder::new().prefix("s2e-doctor-").tempdir()?;
    let bin = dir.path().join("bin");
    let home = dir.path().join("home");
    let project = dir.path().join("project");
    let tmp = dir.path().join("tmp");
    for path in [&bin, &home, &project, &tmp] {
        std::fs::create_dir(path)?;
    }
    let observations = dir.path().join("names.jsonl");
    for name in ["claude", "codex", "pi", "git", "node"] {
        let path = bin.join(name);
        std::fs::write(&path, include_str!("fixtures/s2e_doctor.py"))?;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755))?;
    }
    // A private PATH contains every resolved CLI. The fake shebang names only the system Python interpreter.
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_hoh"));
    cmd.args(["doctor", "--live", "--output", "json"])
        .current_dir(&project)
        .env_clear()
        .env("PATH", &bin)
        .env("HOME", &home)
        .env("TMPDIR", &tmp)
        .env("XDG_CONFIG_HOME", home.join("config"))
        .env("XDG_DATA_HOME", home.join("data"))
        .env("XDG_STATE_HOME", home.join("state"))
        .env("XDG_CACHE_HOME", home.join("cache"))
        .env("S2E_OBSERVATIONS", &observations)
        .env(
            "S2E_FIXTURES",
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/protocol"),
        );
    for name in [
        "HOH_PROJECT_ROOT",
        "HOH_DEBUG_S2E",
        "HOH_RUN_CHECK",
        "HOH_ASK",
        "HOH_ATTEMPT_ID",
        "HOH_LIVE_PROFILE",
        "HOH_LIVE_OUT",
        "HOH_AGENT_SNAPSHOT",
        "HOH_AGENT_SNAPSHOT_ROOT",
        "HOH_EVIDENCE_DIR",
        "HOH_CHECK_ID",
        "HOH_AGENT_TEST_CONFIG",
    ] {
        cmd.env(name, "scripted");
    }
    let output = cmd.output()?;
    assert!(
        output.status.success(),
        "scripted diagnostics must produce a doctor report"
    );
    let report: Value = serde_json::from_slice(&output.stdout)?;
    assert_eq!(report["mode"], "live");
    let rows: Vec<Value> = std::fs::read_to_string(observations)?
        .lines()
        .map(serde_json::from_str)
        .collect::<Result<_, _>>()?;
    // Print only agent, phase and environment NAMES, so the P1 rerun is reviewable even on red.
    for row in &rows {
        println!("{row}");
    }
    for agent in ["claude", "codex", "pi"] {
        for phase in ["probe", "turn"] {
            assert!(
                rows.iter()
                    .any(|r| r["agent"] == agent && r["phase"] == phase),
                "{agent} {phase} was not exercised"
            );
        }
        let names: Vec<&str> = rows
            .iter()
            .filter(|r| r["agent"] == agent)
            .flat_map(|r| r["hoh_names"].as_array().into_iter().flatten())
            .filter_map(Value::as_str)
            .collect();
        assert!(
            names.contains(&"HOH_AGENT_TEST_CONFIG"),
            "{agent}: HOH_AGENT_TEST_CONFIG was not preserved"
        );
        for name in ["HOH_PROJECT_ROOT", "HOH_DEBUG_S2E"] {
            assert!(
                !names.contains(&name),
                "{agent}: inherited {name} reached fake CLI"
            );
        }
        for name in names {
            assert_eq!(
                name, "HOH_AGENT_TEST_CONFIG",
                "{agent}: inherited {name} reached fake CLI"
            );
        }
        assert!(
            rows.iter()
                .filter(|row| row["agent"] == agent)
                .all(|row| row["hoh_names"]
                    .as_array()
                    .is_some_and(|names| names.len() == 1 && names[0] == "HOH_AGENT_TEST_CONFIG")),
            "{agent}: every invocation must retain exactly HOH_AGENT_TEST_CONFIG"
        );
    }
    // The shared capture primitive must not change a non-agent tool's environment.
    for tool in ["git", "node"] {
        let rows: Vec<_> = rows.iter().filter(|r| r["agent"] == tool).collect();
        assert!(!rows.is_empty(), "{tool} was not exercised");
        assert!(
            rows.iter().all(|r| r["hoh_names"]
                .as_array()
                .is_some_and(|names| names.iter().any(|n| n == "HOH_PROJECT_ROOT"))),
            "{tool}: non-agent environment changed"
        );
    }
    Ok(())
}
