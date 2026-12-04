use super::*;
use std::path::Path;

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// config/hoh.example.toml as committed.
fn example() -> R<String> {
    Ok(std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../config/hoh.example.toml"),
    )?)
}

/// A config file of `body` after the version line.
fn with(body: &str) -> String {
    format!("config_version = \"1.0\"\n{body}")
}

/// The error parsing `text` gives; a panic when it parses.
fn refused(text: &str) -> ConfigError {
    match parse(text) {
        Ok(config) => panic!("accepted: {config:?}\n{text}"),
        Err(error) => error,
    }
}

#[test]
fn test_018_01_no_config_and_the_example_give_the_same_effective_config() -> R {
    // AC-018-01: an empty project directory and one holding a verbatim copy of config/hoh.example.toml load to the same
    // effective configuration, field by field: the six default roles and the non-team defaults.
    let empty = tempfile::tempdir()?;
    let a = load(empty.path())?;
    let copied = tempfile::tempdir()?;
    std::fs::create_dir_all(copied.path().join(".hoh"))?;
    let text = example()?;
    std::fs::write(copied.path().join(FILE), &text)?;
    assert_eq!(std::fs::read_to_string(copied.path().join(FILE))?, text);
    let mut b = load(copied.path())?;
    assert_eq!(a.project.document_profile_source, "default");
    assert_eq!(b.project.document_profile_source, "project");
    // Provenance differs; every effective setting must still be identical (REQ-029, C16).
    b.project.document_profile_source = a.project.document_profile_source.clone();
    assert_eq!(a, b);
    let agents: Vec<(&str, Agent)> = a.team.iter().map(|(n, r)| (n.as_str(), r.agent)).collect();
    assert_eq!(
        agents,
        vec![
            ("commander", Agent::Codex),
            ("cto", Agent::Claude),
            ("developer", Agent::Claude),
            ("qa", Agent::Pi),
            ("researcher", Agent::Pi),
            ("reviewer", Agent::Codex),
        ]
    );
    assert!(a.team["reviewer"].independent_session);
    assert_eq!(a.execution.writer_slots, 1);
    assert_eq!(a.execution.reader_slots, 2);
    assert!(a.execution.reserve_supervisor_slot);
    assert_eq!(a.supervision.policy, "balanced");
    assert_eq!(a.budget.max_local_repairs, 3);
    assert_eq!(a.budget.max_protocol_repairs, 2);
    assert_eq!(a.budget.max_usd, None, "no USD default");
    assert_eq!(a.ui.clipboard, "file");
    assert_eq!(b.ui.clipboard, "file");
    assert_eq!(
        serde_json::to_value(&a)?["ui"]["clipboard"],
        serde_json::json!("file")
    );
    assert_eq!(
        serde_json::to_value(&b)?["ui"]["clipboard"],
        serde_json::json!("file")
    );
    assert_eq!(a.ui.icons, "auto");
    assert!(a.ui.keybindings.is_empty());
    assert!(a.ui.statusline_fields.is_empty());
    assert_eq!(b.ui.icons, "auto");
    assert!(b.ui.keybindings.is_empty());
    assert!(b.ui.statusline_fields.is_empty());
    assert_eq!(a, Config::default());
    // The scenario's observations (TEST-018-01): both effective configurations and the example's sha256 (M2T07R-56).
    if let Some(dir) = std::env::var_os("HOH_EVIDENCE_DIR") {
        let out = std::process::Command::new("sha256sum")
            .arg(copied.path().join(FILE))
            .output()?;
        let sha = String::from_utf8(out.stdout)?
            .split_whitespace()
            .next()
            .unwrap_or_default()
            .to_owned();
        std::fs::write(
            Path::new(&dir).join("test-018-01.json"),
            serde_json::to_vec_pretty(&serde_json::json!({
                "no_config": a, "example": b, "example_sha256": sha,
            }))?,
        )?;
    }
    Ok(())
}

#[test]
fn every_key_of_the_key_table_is_read_and_the_example_lists_them_all() -> R {
    // REQ-018 decision 6 (CR-003): the example lists every key, optional ones as comments; each read value lands in
    // its field.
    let text = example()?;
    for key in [
        "default_mode",
        "document_profile",
        "profile",
        "writer_slots",
        "reader_slots",
        "reserve_supervisor_slot",
        "cancel_native_grace_seconds",
        "cancel_term_grace_seconds",
        "max_delivery_attempts",
        "writer_queue_capacity",
        "max_wait_rounds",
        "user_value",
        "unblock_value",
        "risk_reduction",
        "information_gain",
        "agent",
        "# model",
        "# fallback",
        "# prompt",
        "independent_session",
        "policy",
        "max_duration_hours",
        "max_iterations",
        "max_local_repairs",
        "max_protocol_repairs",
        "# max_usd",
        "# deadline_at",
        "view",
        "statusline",
        "statusline_fields",
        "mouse",
        "clipboard",
        "icons",
        "mode_cycle",
        "keybindings",
        "host",
        "port",
    ] {
        assert!(text.contains(&format!("{key} =")), "{key}");
    }
    let config = parse(&with(
        r#"
[project]
default_mode = "PLAN"
document_profile = "lite"
[execution]
profile = "yolo-vm"
writer_slots = 1
reader_slots = 3
reserve_supervisor_slot = false
cancel_native_grace_seconds = 7
cancel_term_grace_seconds = 4
[delivery]
max_delivery_attempts = 6
[persistence]
writer_queue_capacity = 128
[scheduler]
max_wait_rounds = 9
[scheduler.weights]
user_value = 1
unblock_value = 2
risk_reduction = 0
information_gain = 10
[team.developer]
agent = "codex"
model = "m-test"
fallback = ["claude", "pi"]
prompt = ".hoh/prompts/developer.md"
[supervision]
policy = "intensive"
[budget]
max_duration_hours = 1.5
max_iterations = 7
max_local_repairs = 0
max_protocol_repairs = 1
max_usd = 20.0
deadline_at = "2026-12-31T00:00:00Z"
[ui]
view = "timeline"
statusline = "custom"
statusline_fields = ["budget", "candidate"]
mouse = false
clipboard = "file"
icons = "ascii"
keybindings = [{ action = "list.copy", scope = "list", key = "c" }]
[web]
host = "::1"
port = 9000
"#,
    ))?;
    assert_eq!(config.project.default_mode, "PLAN");
    assert_eq!(config.project.document_profile, "lite");
    assert_eq!(config.execution.reader_slots, 3);
    assert!(!config.execution.reserve_supervisor_slot);
    assert_eq!(config.execution.cancel_native_grace_seconds, 7);
    assert_eq!(config.execution.cancel_term_grace_seconds, 4);
    assert_eq!(config.delivery.max_delivery_attempts, 6);
    assert_eq!(config.persistence.writer_queue_capacity, 128);
    assert_eq!(config.scheduler.max_wait_rounds, 9);
    assert_eq!(
        config.scheduler.weights,
        crate::schedule::Weights {
            user_value: 1,
            unblock_value: 2,
            risk_reduction: 0,
            information_gain: 10
        }
    );
    let developer = &config.team["developer"];
    assert_eq!(developer.agent, Agent::Codex);
    assert_eq!(developer.model.as_deref(), Some("m-test"));
    assert_eq!(developer.fallback, vec![Agent::Claude, Agent::Pi]);
    assert_eq!(
        developer.prompt.as_deref(),
        Some(".hoh/prompts/developer.md")
    );
    assert_eq!(
        config.team["cto"],
        Config::default().team["cto"],
        "others kept"
    );
    assert_eq!(config.supervision.policy, "intensive");
    assert_eq!(config.budget.max_duration_hours, 1.5);
    assert_eq!(config.budget.max_iterations, 7);
    assert_eq!(config.budget.max_local_repairs, 0);
    assert_eq!(config.budget.max_protocol_repairs, 1);
    assert_eq!(config.budget.max_usd, Some(20.0));
    assert_eq!(
        config.budget.deadline_at.as_deref(),
        Some("2026-12-31T00:00:00Z")
    );
    assert_eq!(config.ui.view, "timeline");
    assert_eq!(config.ui.statusline, "custom");
    assert_eq!(
        config.ui.statusline_fields,
        vec!["budget".to_owned(), "candidate".to_owned()]
    );
    assert!(!config.ui.mouse);
    assert_eq!(config.ui.clipboard, "file");
    assert_eq!(config.ui.icons, "ascii");
    assert_eq!(
        config.ui.keybindings,
        vec![Keybinding {
            action: "list.copy".to_owned(),
            scope: "list".to_owned(),
            key: "c".to_owned(),
        }]
    );
    assert_eq!(config.web.host, "::1");
    assert_eq!(config.web.port, 9000);
    Ok(())
}

#[test]
fn an_unknown_key_anywhere_is_refused_with_its_key_path() {
    // REQ-018 decision 3 and 6: unknown keys are never ignored, at any depth.
    for (body, key) in [
        ("colour = 1", "colour"),
        ("[execution]\nwriter_slot = 1", "execution.writer_slot"),
        ("[scheduler.weights]\nspeed = 1", "scheduler.weights.speed"),
        ("[team.qa]\nagent = \"pi\"\nmodle = \"x\"", "team.qa.modle"),
        ("[plugins]\nx = 1", "plugins"),
        ("[budget]\nmax_eur = 1.0", "budget.max_eur"),
    ] {
        let error = refused(&with(body));
        assert_eq!(error.key.as_deref(), Some(key), "{body}");
        assert!(error.message.contains("unknown key"), "{error}");
        assert!(error.line.is_some(), "{error}");
    }
}

#[test]
fn an_invalid_value_is_refused_with_its_key_path() {
    // REQ-018: illegal values are never ignored nor replaced by a default; failure mode 1 (an agent that is not a
    // registered adapter) and 3 (reviewer.independent_session=false).
    for (body, key) in [
        ("[team.qa]\nagent = \"unknown\"", "team.qa.agent"),
        ("[team.qa]\nagent = 1", "team.qa.agent"),
        (
            "[team.developer]\nfallback = [\"claude\", \"gpt\"]",
            "team.developer.fallback[1]",
        ),
        (
            "[team.developer]\nfallback = \"claude\"",
            "team.developer.fallback",
        ),
        (
            "[team.developer]\nfallback = [\"pi\", \"pi\"]",
            "team.developer.fallback[1]",
        ),
        ("[team.developer]\nmodel = 3", "team.developer.model"),
        (
            "[team.reviewer]\nindependent_session = false",
            "team.reviewer.independent_session",
        ),
        ("[team]\nqa = 1", "team.qa"),
        ("[execution]\nwriter_slots = 2", "execution.writer_slots"),
        ("[execution]\nreader_slots = 0", "execution.reader_slots"),
        ("[execution]\nreader_slots = 2.0", "execution.reader_slots"),
        (
            "[execution]\nreserve_supervisor_slot = \"yes\"",
            "execution.reserve_supervisor_slot",
        ),
        ("[execution]\nprofile = \"bare\"", "execution.profile"),
        (
            "[execution]\ncancel_term_grace_seconds = -1",
            "execution.cancel_term_grace_seconds",
        ),
        ("[project]\ndefault_mode = \"auto\"", "project.default_mode"),
        (
            "[project]\ndocument_profile = \"huge\"",
            "project.document_profile",
        ),
        (
            "[delivery]\nmax_delivery_attempts = 0",
            "delivery.max_delivery_attempts",
        ),
        (
            "[persistence]\nwriter_queue_capacity = 0",
            "persistence.writer_queue_capacity",
        ),
        (
            "[scheduler]\nmax_wait_rounds = 0",
            "scheduler.max_wait_rounds",
        ),
        (
            "[scheduler.weights]\nuser_value = 11",
            "scheduler.weights.user_value",
        ),
        ("[supervision]\npolicy = \"lazy\"", "supervision.policy"),
        (
            "[budget]\nmax_duration_hours = 0",
            "budget.max_duration_hours",
        ),
        ("[budget]\nmax_iterations = 0", "budget.max_iterations"),
        ("[budget]\nmax_usd = -1.0", "budget.max_usd"),
        ("[budget]\ndeadline_at = \"tomorrow\"", "budget.deadline_at"),
        ("[ui]\nview = \"grid\"", "ui.view"),
        ("[ui]\nmouse = 1", "ui.mouse"),
        ("[ui]\nclipboard = \"osc52\"", "ui.clipboard"),
        ("[web]\nhost = \"0.0.0.0\"", "web.host"),
        ("[web]\nport = 0", "web.port"),
        ("[web]\nport = 70000", "web.port"),
        ("execution = 1", "execution"),
    ] {
        let error = refused(&with(body));
        assert_eq!(error.key.as_deref(), Some(key), "{body}: {error}");
        assert!(error.line.is_some(), "{error}");
    }
}

#[test]
fn a_custom_role_needs_an_agent_and_a_prompt_or_a_built_in_contract() -> R {
    // REQ-018 decision 5: a custom role references a built-in role contract or gives a prompt override file.
    let config = parse(&with(
        "[team.security_reviewer]\nagent = \"codex\"\nprompt = \".hoh/prompts/security.md\"",
    ))?;
    let role = &config.team["security_reviewer"];
    assert_eq!(role.agent, Agent::Codex);
    assert_eq!(role.prompt.as_deref(), Some(".hoh/prompts/security.md"));
    assert!(!role.independent_session);
    assert_eq!(config.team.len(), 7);
    let config = parse(&with(
        "[team.second_reviewer]\nagent = \"claude\"\nprompt = \"builtin:reviewer\"",
    ))?;
    assert_eq!(
        config.team["second_reviewer"].prompt.as_deref(),
        Some("builtin:reviewer")
    );
    for (body, key) in [
        (
            "[team.auditor]\nmodel = \"x\"\nprompt = \"a.md\"",
            "team.auditor.agent",
        ),
        ("[team.auditor]\nagent = \"pi\"", "team.auditor.prompt"),
        (
            "[team.auditor]\nagent = \"pi\"\nprompt = \"builtin:auditor\"",
            "team.auditor.prompt",
        ),
        (
            "[team.auditor]\nagent = \"pi\"\nprompt = \"\"",
            "team.auditor.prompt",
        ),
        (
            "[team.\"Bad Name\"]\nagent = \"pi\"\nprompt = \"a.md\"",
            "team.Bad Name",
        ),
    ] {
        assert_eq!(refused(&with(body)).key.as_deref(), Some(key), "{body}");
    }
    Ok(())
}

#[test]
fn an_empty_model_is_the_native_default() -> R {
    // REQ-018: an empty model means the agent's own default (the attempt records the resolved one).
    let config = parse(&with("[team.cto]\nmodel = \"\""))?;
    assert_eq!(config.team["cto"].model, None);
    Ok(())
}

#[test]
fn a_version_other_than_1_0_or_none_is_refused() {
    // REQ-018 failure mode 5: config_version must be "1.0".
    for (text, key) in [
        ("config_version = \"2.0\"\n", "config_version"),
        ("config_version = 1.0\n", "config_version"),
        ("[ui]\nmouse = true\n", "config_version"),
    ] {
        let error = refused(text);
        assert_eq!(error.key.as_deref(), Some(key), "{text}");
    }
}

#[test]
fn a_file_that_does_not_parse_is_refused_with_its_line_and_column() -> R {
    // REQ-018 failure mode 5 and REQ-001: the host reports the file and where it fails; it never falls back to the
    // built-in defaults.
    let dir = tempfile::tempdir()?;
    std::fs::create_dir_all(dir.path().join(".hoh"))?;
    std::fs::write(
        dir.path().join(FILE),
        "config_version = \"1.0\"\n[ui]\nmouse = tru\n",
    )?;
    let error = match load(dir.path()) {
        Ok(config) => panic!("accepted: {config:?}"),
        Err(error) => error,
    };
    assert_eq!(error.file.as_deref(), Some(dir.path().join(FILE).as_path()));
    assert_eq!(error.line, Some(3));
    assert!(error.column.is_some());
    let shown = error.to_string();
    assert!(
        shown.starts_with(&format!("{}:3:", dir.path().join(FILE).display())),
        "{shown}"
    );
    std::fs::write(
        dir.path().join(FILE),
        "config_version = \"1.0\"\n[ui]\n\nmous = true\n",
    )?;
    let error = load(dir.path()).err().ok_or("accepted")?;
    assert_eq!(
        (error.key.as_deref(), error.line),
        (Some("ui.mous"), Some(4))
    );
    assert!(error.to_string().contains("ui.mous"), "{error}");
    Ok(())
}

#[test]
fn a_config_under_a_hoh_that_is_not_a_directory_is_a_missing_file() -> R {
    // docs/adr/ADR-031.md decision 9: a missing file gives the defaults; a `.hoh` that is a file holds no config.toml,
    // so the client goes on to the host (which refuses the project, 69) instead of calling it an invalid file (78).
    let dir = tempfile::tempdir()?;
    std::fs::write(dir.path().join(".hoh"), "not a directory")?;
    assert_eq!(load(dir.path())?, Config::default());
    assert_eq!(load_file(dir.path())?.1, None);
    Ok(())
}

#[test]
fn a_config_that_is_not_a_regular_file_is_refused() -> R {
    let dir = tempfile::tempdir()?;
    std::fs::create_dir_all(dir.path().join(FILE))?;
    let error = load(dir.path()).err().ok_or("accepted")?;
    assert_eq!(error.file.as_deref(), Some(dir.path().join(FILE).as_path()));
    Ok(())
}

#[test]
fn a_team_patch_merges_keys_removes_roles_and_resets_keys_to_their_defaults() -> R {
    // ADR-022 decision 4: ConfigureTeam's bindings are an RFC 7396 merge patch over the team.
    let base = Config::default().team;
    let team = patch_team(
        &base,
        &serde_json::json!({
            "developer": {"agent": "codex", "model": "m-test", "fallback": ["claude"]},
            "cto": null,
            "auditor": {"agent": "pi", "prompt": "builtin:qa"},
        }),
    )?;
    assert_eq!(team["developer"].agent, Agent::Codex);
    assert_eq!(team["developer"].model.as_deref(), Some("m-test"));
    assert_eq!(team["developer"].fallback, vec![Agent::Claude]);
    assert!(!team.contains_key("cto"), "removed");
    assert_eq!(team["auditor"].prompt.as_deref(), Some("builtin:qa"));
    assert_eq!(team["qa"], base["qa"], "untouched");
    let reset = patch_team(
        &team,
        &serde_json::json!({"developer": {"agent": null, "model": null, "fallback": null}}),
    )?;
    assert_eq!(
        reset["developer"], base["developer"],
        "reset to the default"
    );
    assert!(reset["reviewer"].independent_session);
    let reset = patch_team(
        &base,
        &serde_json::json!({"reviewer": {"independent_session": null}}),
    )?;
    assert!(
        reset["reviewer"].independent_session,
        "the reviewer's default"
    );
    Ok(())
}

#[test]
fn a_team_patch_is_checked_by_the_files_rules_with_key_paths_under_bindings() {
    // REQ-018 failure modes 1 and 3, decisions 3 to 5.
    let base = Config::default().team;
    for (patch, key) in [
        (
            serde_json::json!({"qa": {"agent": "unknown"}}),
            "bindings.qa.agent",
        ),
        (serde_json::json!({"qa": null}), "bindings.qa"),
        (serde_json::json!({"commander": null}), "bindings.commander"),
        (
            serde_json::json!({"reviewer": {"independent_session": false}}),
            "bindings.reviewer.independent_session",
        ),
        (
            serde_json::json!({"qa": {"modle": "x"}}),
            "bindings.qa.modle",
        ),
        (serde_json::json!({"qa": "pi"}), "bindings.qa"),
        (
            serde_json::json!({"auditor": {"agent": "pi"}}),
            "bindings.auditor.prompt",
        ),
        (
            serde_json::json!({"auditor": {"prompt": "a.md"}}),
            "bindings.auditor.agent",
        ),
        (
            serde_json::json!({"Bad": {"agent": "pi", "prompt": "a.md"}}),
            "bindings.Bad",
        ),
        (
            serde_json::json!({"qa": {"fallback": ["pi", "pi"]}}),
            "bindings.qa.fallback[1]",
        ),
        (serde_json::json!({"qa": {"model": 1}}), "bindings.qa.model"),
        (serde_json::json!(["qa"]), "bindings"),
    ] {
        match patch_team(&base, &patch) {
            Ok(team) => panic!("{patch} accepted: {team:?}"),
            Err(error) => {
                assert_eq!(error.key.as_deref(), Some(key), "{patch}: {error}");
                assert_eq!((error.line, error.column), (None, None), "{patch}");
            }
        }
    }
    let optional = patch_team(&base, &serde_json::json!({"cto": null, "researcher": null}));
    assert!(
        optional.is_ok(),
        "cto and researcher are not required: {optional:?}"
    );
}

#[test]
fn a_prompt_override_must_be_a_readable_file_inside_the_project() -> R {
    // M2T07R-53 (REQ-018 decision 5, ADR-022 decision 11): a prompt override names a readable regular file inside the
    // project, or a built-in role contract; anything else is refused with its key path.
    let dir = tempfile::tempdir()?;
    std::fs::create_dir_all(dir.path().join(".hoh/prompts"))?;
    let with_prompt = |prompt: &str| -> R {
        std::fs::write(
            dir.path().join(FILE),
            format!(
                "config_version = \"1.0\"\n[team.auditor]\nagent = \"pi\"\nprompt = \"{prompt}\"\n"
            ),
        )?;
        Ok(())
    };
    for prompt in [
        ".hoh/prompts/auditor.md",
        "/etc/hostname",
        "../outside.md",
        ".hoh/prompts",
    ] {
        with_prompt(prompt)?;
        let error = load(dir.path()).err().ok_or(format!("{prompt} accepted"))?;
        assert_eq!(
            error.key.as_deref(),
            Some("team.auditor.prompt"),
            "{prompt}: {error}"
        );
    }
    std::fs::write(dir.path().join(".hoh/prompts/auditor.md"), "Audit.")?;
    with_prompt(".hoh/prompts/auditor.md")?;
    assert_eq!(
        load(dir.path())?.team["auditor"].prompt.as_deref(),
        Some(".hoh/prompts/auditor.md")
    );
    with_prompt("builtin:qa")?;
    assert!(load(dir.path()).is_ok());
    Ok(())
}

#[test]
fn a_prompt_override_reaching_outside_the_project_or_unreadable_is_refused() -> R {
    // M2T07R-101, -153 (ADR-022 decision 11): the file a prompt names must be inside the project once every symbolic
    // link on its way is followed, a `..` is refused even when its file exists (inside the project too), and a file that
    // cannot be read is refused; a link that stays inside the project, and a project reached through a link, are fine.
    use std::os::unix::fs::{PermissionsExt as _, symlink};
    let outer = tempfile::tempdir()?;
    let project = outer.path().join("project");
    let prompts = project.join(".hoh/prompts");
    std::fs::create_dir_all(&prompts)?;
    std::fs::write(outer.path().join("outside.md"), "Outside.")?;
    std::fs::write(prompts.join("auditor.md"), "Audit.")?;
    symlink(outer.path().join("outside.md"), prompts.join("escape.md"))?;
    symlink(outer.path(), project.join(".hoh/out"))?;
    symlink("auditor.md", prompts.join("alias.md"))?;
    let key = "team.auditor.prompt";
    for prompt in [
        "../outside.md",
        ".hoh/prompts/../prompts/auditor.md",
        ".hoh/prompts/../../../outside.md",
        ".hoh/prompts/escape.md",
        ".hoh/out/outside.md",
    ] {
        let error = check_prompt(&project, key, prompt)
            .err()
            .ok_or(format!("{prompt} accepted"))?;
        assert_eq!(error.key.as_deref(), Some(key), "{prompt}: {error}");
    }
    let locked = prompts.join("locked.md");
    std::fs::write(&locked, "Locked.")?;
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000))?;
    // A privileged user reads it anyway: nothing to refuse then.
    if std::fs::File::open(&locked).is_err() {
        let error = check_prompt(&project, key, ".hoh/prompts/locked.md")
            .err()
            .ok_or("an unreadable file accepted")?;
        assert_eq!(error.key.as_deref(), Some(key), "{error}");
    }
    check_prompt(&project, key, ".hoh/prompts/alias.md")?;
    symlink(&project, outer.path().join("via"))?;
    check_prompt(&outer.path().join("via"), key, ".hoh/prompts/auditor.md")?;
    Ok(())
}

#[test]
fn a_fallback_to_the_roles_own_agent_is_refused() {
    // M2T07R-60: falling back to the agent the role already has is no fallback.
    for (body, key) in [
        (
            "[team.qa]\nfallback = [\"claude\", \"pi\"]",
            "team.qa.fallback[1]",
        ),
        (
            "[team.qa]\nagent = \"codex\"\nfallback = [\"codex\"]",
            "team.qa.fallback[0]",
        ),
    ] {
        assert_eq!(refused(&with(body)).key.as_deref(), Some(key), "{body}");
    }
    let error = patch_team(
        &Config::default().team,
        &serde_json::json!({"qa": {"fallback": ["pi"]}}),
    )
    .err();
    assert_eq!(
        error.and_then(|e| e.key).as_deref(),
        Some("bindings.qa.fallback[0]")
    );
}

#[test]
fn a_turns_contract_is_the_built_in_one_or_its_override_file_never_another_in_its_place() -> R {
    // ADR-022 decision 11: no prompt is the role's own built-in contract, `builtin:<role>` another's, a file the
    // override read as the configuration checked it; a file gone or out of the project is an error, never a fallback.
    let dir = tempfile::tempdir()?;
    std::fs::create_dir_all(dir.path().join(".hoh/prompts"))?;
    let own = contract(dir.path(), "developer", None)?;
    assert_eq!(
        (own.layer, own.path.as_str()),
        ("builtin", "resources/prompts/developer.md")
    );
    assert_eq!(own.text, builtin_contract("developer").ok_or("none")?);
    let borrowed = contract(dir.path(), "auditor", Some("builtin:qa"))?;
    assert_eq!(borrowed.path, "resources/prompts/qa.md");
    assert!(contract(dir.path(), "auditor", None).is_err());
    assert!(contract(dir.path(), "auditor", Some("builtin:nobody")).is_err());
    assert!(contract(dir.path(), "auditor", Some(".hoh/prompts/auditor.md")).is_err());
    std::fs::write(dir.path().join(".hoh/prompts/auditor.md"), "Audit.")?;
    let file = contract(dir.path(), "auditor", Some(".hoh/prompts/auditor.md"))?;
    assert_eq!(
        (file.layer, file.path.as_str(), file.text.as_str()),
        ("project", ".hoh/prompts/auditor.md", "Audit.")
    );
    let outside = tempfile::tempdir()?;
    std::fs::write(outside.path().join("o.md"), "Outside.")?;
    std::os::unix::fs::symlink(
        outside.path().join("o.md"),
        dir.path().join(".hoh/prompts/o.md"),
    )?;
    assert!(contract(dir.path(), "auditor", Some(".hoh/prompts/o.md")).is_err());
    for role in BUILTIN_ROLES {
        assert!(
            builtin_contract(role).is_some_and(|t| !t.trim().is_empty()),
            "{role}"
        );
    }
    Ok(())
}

#[test]
fn assumptions_table_parses_and_refuses_reserved_names() -> R {
    // REQ-018 key table and REQ-030 behaviour 4 (CR-026, CR26D-52, -103): `[assumptions]` maps a decision class (ASCII
    // lowercase letters, digits and underscores) to a string or an array of strings; the example's table is empty and
    // so is the default; product_direction, scope and non_goals are refused like an unknown key, with their key path.
    let text = example()?;
    assert!(
        text.lines().any(|line| line.trim() == "[assumptions]"),
        "the example has the [assumptions] table"
    );
    assert!(
        parse(&text)?.assumptions.is_empty(),
        "the example's table is empty"
    );
    assert!(Config::default().assumptions.is_empty());
    let config = parse(&with(
        "[assumptions]\nlanguage = \"Rust\"\nplatforms = [\"linux\", \"macos\"]\nlayer_2 = []\n",
    ))?;
    assert_eq!(
        config.assumptions,
        BTreeMap::from([
            ("language".to_owned(), Assumed::One("Rust".to_owned())),
            ("layer_2".to_owned(), Assumed::Many(Vec::new()),),
            (
                "platforms".to_owned(),
                Assumed::Many(vec!["linux".to_owned(), "macos".to_owned()]),
            ),
        ])
    );
    assert_eq!(
        serde_json::to_value(&config.assumptions)?,
        serde_json::json!({"language": "Rust", "layer_2": [], "platforms": ["linux", "macos"]})
    );
    for name in RESERVED_ASSUMPTIONS {
        let error = refused(&with(&format!("[assumptions]\n{name} = \"x\"")));
        assert_eq!(
            error.key.as_deref(),
            Some(format!("assumptions.{name}").as_str()),
            "{error}"
        );
        assert!(error.message.contains("unknown key"), "{error}");
        assert_eq!(error.line, Some(3), "{error}");
    }
    for (body, key) in [
        ("[assumptions]\nLanguage = \"x\"", "assumptions.Language"),
        (
            "[assumptions]\n\"lang-uage\" = \"x\"",
            "assumptions.lang-uage",
        ),
        ("[assumptions]\n\"\" = \"x\"", "assumptions."),
        ("[assumptions]\nlanguage = 1", "assumptions.language"),
        (
            "[assumptions]\nlanguage = [\"Rust\", 2]",
            "assumptions.language[1]",
        ),
        ("[assumptions.language]\nx = \"y\"", "assumptions.language"),
        ("assumptions = \"x\"", "assumptions"),
    ] {
        let error = refused(&with(body));
        assert_eq!(error.key.as_deref(), Some(key), "{body}: {error}");
        assert!(error.line.is_some(), "{error}");
    }
    Ok(())
}

#[test]
fn mode_cycle_accepts_only_two_or_three_distinct_modes() -> R {
    for modes in [r#"["PLAN", "AUTO"]"#, r#"["AUTO", "BUILD", "PLAN"]"#] {
        let config = parse(&with(&format!("[ui]\nmode_cycle = {modes}")))?;
        assert_eq!(
            serde_json::to_value(config)?["ui"]["mode_cycle"],
            serde_json::from_str::<serde_json::Value>(modes)?
        );
    }
    assert_eq!(
        serde_json::to_value(Config::default())?["ui"]["mode_cycle"],
        serde_json::json!(["PLAN", "BUILD", "AUTO"])
    );
    for modes in [
        "[]",
        r#"["PLAN"]"#,
        r#"["PLAN", "PLAN"]"#,
        r#"["PLAN", "AUTO", "BUILD", "PLAN"]"#,
        r#"["plan", "AUTO"]"#,
        r#"["PLAN", 1]"#,
        "true",
    ] {
        let error = refused(&with(&format!("[ui]\nmode_cycle = {modes}")));
        assert!(error.to_string().contains("mode_cycle"), "{error}");
    }
    Ok(())
}

#[test]
fn test_023_03_discussion_round_configuration_is_bounded() -> R {
    assert_eq!(
        serde_json::to_value(Config::default())?["supervision"]["max_discussion_rounds"],
        2
    );
    for n in 1..=5 {
        let config = parse(&with(&format!(
            "[supervision]\nmax_discussion_rounds = {n}"
        )))?;
        assert_eq!(
            serde_json::to_value(config)?["supervision"]["max_discussion_rounds"],
            n
        );
    }
    for n in ["0", "6", "-1", "2.5", "true", "\"3\""] {
        refused(&with(&format!(
            "[supervision]\nmax_discussion_rounds = {n}"
        )));
    }
    Ok(())
}

#[test]
fn observability_section_is_validated_with_req_018_ranges_and_example_matches() -> R {
    // CR-028 §5 / REQ-018: [observability] defaults, boundaries, unknown keys, and config/hoh.example.toml parity.
    let defaults = serde_json::to_value(Config::default())?;
    assert_eq!(
        defaults["observability"]["log_segment_bytes"],
        serde_json::json!(8_388_608u64)
    );
    assert_eq!(
        defaults["observability"]["log_segments"],
        serde_json::json!(5)
    );
    assert_eq!(
        defaults["observability"]["orphan_grace_seconds"],
        serde_json::json!(172_800u64)
    );
    assert_eq!(
        defaults["observability"]["min_free_bytes"],
        serde_json::json!(33_554_432u64)
    );
    let example_text = example()?;
    for key in [
        "log_segment_bytes",
        "log_segments",
        "orphan_grace_seconds",
        "min_free_bytes",
    ] {
        assert!(
            example_text.contains(&format!("{key} =")),
            "missing {key} in example"
        );
    }
    // Lower and upper boundary values accepted.
    let low = parse(&with(
        "[observability]\nlog_segment_bytes = 1048576\nlog_segments = 2\norphan_grace_seconds = 3600\nmin_free_bytes = 16777216\n",
    ))?;
    let low_json = serde_json::to_value(low)?;
    assert_eq!(low_json["observability"]["log_segment_bytes"], 1_048_576u64);
    assert_eq!(low_json["observability"]["log_segments"], 2);
    assert_eq!(low_json["observability"]["orphan_grace_seconds"], 3_600u64);
    assert_eq!(low_json["observability"]["min_free_bytes"], 16_777_216u64);
    let high = parse(&with(
        "[observability]\nlog_segment_bytes = 67108864\nlog_segments = 64\norphan_grace_seconds = 604800\nmin_free_bytes = 1073741824\n",
    ))?;
    let high_json = serde_json::to_value(high)?;
    assert_eq!(
        high_json["observability"]["log_segment_bytes"],
        67_108_864u64
    );
    assert_eq!(high_json["observability"]["log_segments"], 64);
    assert_eq!(
        high_json["observability"]["orphan_grace_seconds"],
        604_800u64
    );
    assert_eq!(
        high_json["observability"]["min_free_bytes"],
        1_073_741_824u64
    );
    // Out-of-range and wrong-type values rejected with key paths.
    for (key, bad) in [
        ("log_segment_bytes", "1048575"),
        ("log_segment_bytes", "67108865"),
        ("log_segment_bytes", "\"8m\""),
        ("log_segments", "1"),
        ("log_segments", "65"),
        ("orphan_grace_seconds", "3599"),
        ("orphan_grace_seconds", "604801"),
        ("min_free_bytes", "16777215"),
        ("min_free_bytes", "1073741825"),
        ("unknown_key", "1"),
    ] {
        let err = refused(&with(&format!("[observability]\n{key} = {bad}\n")));
        assert_eq!(
            err.key.as_deref(),
            Some(&*format!("observability.{key}")),
            "{err}"
        );
    }
    Ok(())
}

#[test]
fn ui_icons_accepts_auto_and_ascii_and_refuses_others_naming_key_and_allowed_values() -> R {
    assert_eq!(Config::default().ui.icons, "auto");
    for value in ["auto", "ascii"] {
        let config = parse(&with(&format!("[ui]\nicons = \"{value}\"")))?;
        assert_eq!(config.ui.icons, value);
    }
    for bad in ["\"unicode\"", "\"emoji\"", "\"AUTO\"", "true", "1", "[]"] {
        let error = refused(&with(&format!("[ui]\nicons = {bad}")));
        assert_eq!(error.key.as_deref(), Some("ui.icons"), "{bad}: {error}");
        assert!(error.line.is_some(), "{bad}: {error}");
        assert!(
            error.message.contains("auto") && error.message.contains("ascii"),
            "error must name allowed values for {bad}: {error}"
        );
    }
    Ok(())
}

#[test]
fn ui_keybindings_parses_inline_and_array_of_tables_and_refuses_invalid_entries() -> R {
    assert!(Config::default().ui.keybindings.is_empty());

    let empty = parse(&with("[ui]\nkeybindings = []"))?;
    assert!(empty.ui.keybindings.is_empty());

    let inline = parse(&with(
        r#"
[ui]
keybindings = [
  { action = "list.copy", scope = "list", key = "c" },
  { action = "palette.open", scope = "global", key = "Ctrl+O" },
  { action = "mode.cycle", scope = "editor", key = "Shift+Tab" },
  { action = "keybindings.reset", scope = "dialog", key = "F2" },
]
"#,
    ))?;
    assert_eq!(
        inline.ui.keybindings,
        vec![
            Keybinding {
                action: "list.copy".to_owned(),
                scope: "list".to_owned(),
                key: "c".to_owned(),
            },
            Keybinding {
                action: "palette.open".to_owned(),
                scope: "global".to_owned(),
                key: "Ctrl+O".to_owned(),
            },
            Keybinding {
                action: "mode.cycle".to_owned(),
                scope: "editor".to_owned(),
                key: "Shift+Tab".to_owned(),
            },
            Keybinding {
                action: "keybindings.reset".to_owned(),
                scope: "dialog".to_owned(),
                key: "F2".to_owned(),
            },
        ]
    );

    let aot = parse(&with(
        r#"
[[ui.keybindings]]
action = "list.search"
scope = "list"
key = "Ctrl+F"

[[ui.keybindings]]
action = "palette.open"
scope = "global"
key = "Ctrl+O"
"#,
    ))?;
    assert_eq!(
        aot.ui.keybindings,
        vec![
            Keybinding {
                action: "list.search".to_owned(),
                scope: "list".to_owned(),
                key: "Ctrl+F".to_owned(),
            },
            Keybinding {
                action: "palette.open".to_owned(),
                scope: "global".to_owned(),
                key: "Ctrl+O".to_owned(),
            },
        ]
    );

    for (body, expected_key, expected_fragments) in [
        (
            "[ui]\nkeybindings = \"bad\"",
            "ui.keybindings",
            &["array"][..],
        ),
        (
            "[ui]\nkeybindings = [\"bad\"]",
            "ui.keybindings[0]",
            &["table", "action", "scope", "key"][..],
        ),
        (
            "[ui]\nkeybindings = [{ action = \"list.copy\", scope = \"window\", key = \"c\" }]",
            "ui.keybindings[0].scope",
            &["global", "editor", "list", "dialog"][..],
        ),
        (
            "[ui]\nkeybindings = [{ action = \"list.copy\", scope = 1, key = \"c\" }]",
            "ui.keybindings[0].scope",
            &["global", "editor", "list", "dialog"][..],
        ),
        (
            "[ui]\nkeybindings = [{ action = \"\", scope = \"list\", key = \"c\" }]",
            "ui.keybindings[0].action",
            &["action"][..],
        ),
        (
            "[ui]\nkeybindings = [{ action = \"list.copy\", scope = \"list\", key = \"\" }]",
            "ui.keybindings[0].key",
            &["key"][..],
        ),
        (
            "[ui]\nkeybindings = [{ scope = \"list\", key = \"c\" }]",
            "ui.keybindings[0].action",
            &["action"][..],
        ),
        (
            "[ui]\nkeybindings = [{ action = \"list.copy\", key = \"c\" }]",
            "ui.keybindings[0].scope",
            &["global", "editor", "list", "dialog"][..],
        ),
        (
            "[ui]\nkeybindings = [{ action = \"list.copy\", scope = \"list\" }]",
            "ui.keybindings[0].key",
            &["key"][..],
        ),
        (
            "[ui]\nkeybindings = [{ action = \"list.copy\", scope = \"list\", key = \"c\", extra = true }]",
            "ui.keybindings[0].extra",
            &["unknown key"][..],
        ),
    ] {
        let error = refused(&with(body));
        assert_eq!(error.key.as_deref(), Some(expected_key), "{body}: {error}");
        assert!(error.line.is_some(), "{body}: {error}");
        for fragment in expected_fragments {
            assert!(
                error.message.contains(fragment),
                "expected {fragment:?} in error for {body}: {error}"
            );
        }
    }
    Ok(())
}

#[test]
fn ui_clipboard_defaults_to_file_and_refuses_osc52_and_other_values() -> R {
    assert_eq!(Config::default().ui.clipboard, "file");
    assert_eq!(
        serde_json::to_value(Config::default())?["ui"]["clipboard"],
        serde_json::json!("file")
    );
    let explicit = parse(&with("[ui]\nclipboard = \"file\""))?;
    assert_eq!(explicit.ui.clipboard, "file");
    assert_eq!(
        serde_json::to_value(&explicit)?["ui"]["clipboard"],
        serde_json::json!("file")
    );
    for raw in [
        "\"osc52\"",
        "\"OSC52\"",
        "\"system\"",
        "\"FILE\"",
        "\"\"",
        "1",
        "true",
        "[\"file\"]",
    ] {
        let error = refused(&with(&format!("[ui]\nclipboard = {raw}")));
        assert_eq!(error.key.as_deref(), Some("ui.clipboard"), "{raw}: {error}");
        assert_eq!(error.line, Some(3), "{raw}: {error}");
        assert!(
            !error.message.contains("unknown key"),
            "{raw} must be refused as an invalid value of ui.clipboard, not an unknown key: {error}"
        );
        assert!(
            error.to_string().contains("ui.clipboard"),
            "{raw} error must name the key: {error}"
        );
        assert!(
            error.message.contains("file"),
            "{raw} error must name the allowed value 'file': {error}"
        );
    }
    Ok(())
}

#[test]
fn ui_view_timeline_statusline_levels_and_fields_parse_and_refuse_invalid() -> R {
    let timeline = parse(&with("[ui]\nview = \"timeline\""))?;
    assert_eq!(timeline.ui.view, "timeline");
    let minimal = parse(&with("[ui]\nstatusline = \"minimal\""))?;
    assert_eq!(minimal.ui.statusline, "minimal");
    let custom = parse(&with(
        "[ui]\nstatusline = \"custom\"\nstatusline_fields = [\"budget\", \"candidate\"]",
    ))?;
    assert_eq!(custom.ui.statusline, "custom");
    assert_eq!(
        serde_json::to_value(&custom)?["ui"]["statusline_fields"],
        serde_json::json!(["budget", "candidate"])
    );
    let all_eight = parse(&with(
        "[ui]\nstatusline = \"custom\"\nstatusline_fields = [\"git\", \"candidate\", \"elapsed\", \"budget\", \"agent\", \"model\", \"context\", \"activity\"]",
    ))?;
    assert_eq!(
        serde_json::to_value(&all_eight)?["ui"]["statusline_fields"],
        serde_json::json!([
            "git",
            "candidate",
            "elapsed",
            "budget",
            "agent",
            "model",
            "context",
            "activity"
        ])
    );
    let empty_fields = parse(&with("[ui]\nstatusline_fields = []"))?;
    assert_eq!(
        serde_json::to_value(&empty_fields)?["ui"]["statusline_fields"],
        serde_json::json!([])
    );
    for (body, expected_key) in [
        ("[ui]\nstatusline = \"verbose\"", "ui.statusline"),
        (
            "[ui]\nstatusline_fields = \"budget\"",
            "ui.statusline_fields",
        ),
        (
            "[ui]\nstatusline_fields = [\"budget\", \"budget\"]",
            "ui.statusline_fields[1]",
        ),
        (
            "[ui]\nstatusline_fields = [\"bogus\"]",
            "ui.statusline_fields[0]",
        ),
        (
            "[ui]\nstatusline_fields = [\"git\", \"candidate\", \"elapsed\", \"budget\", \"agent\", \"model\", \"context\", \"activity\", \"extra\"]",
            "ui.statusline_fields",
        ),
    ] {
        let error = refused(&with(body));
        assert_eq!(error.key.as_deref(), Some(expected_key), "{body}: {error}");
    }
    Ok(())
}
