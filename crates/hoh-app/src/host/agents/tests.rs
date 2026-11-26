//! The registry against a fake agent CLI on a PATH of its own.

use super::*;
use hoh_agents::compat::{self, CompatManifest, Suite, SuiteStatus};
use hoh_core::staffing::{Compat, Fact, FileStamp, Usable};
use std::os::unix::fs::PermissionsExt as _;

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

const HELP: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../tests/fixtures/protocol/claude/2.1.318/help.txt"
);

/// A fake `claude` in `dir` answering `--version` and `--help` (the recorded help), counting its runs in `dir/runs`.
fn fake_claude(dir: &Path, note: &str) -> R {
    let script = dir.join("claude");
    std::fs::write(
        &script,
        format!(
            "#!/bin/sh\n# {note}\necho x >> '{runs}'\ncase \"$1\" in\n --version) echo '2.1.318 (Claude Code)';;\n \
             --help) cat '{HELP}';;\n *) exit 2;;\nesac\n",
            runs = dir.join("runs").display()
        ),
    )?;
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755))?;
    Ok(())
}

fn runs(dir: &Path) -> usize {
    std::fs::read_to_string(dir.join("runs"))
        .map(|s| s.lines().count())
        .unwrap_or(0)
}

#[test]
fn an_agent_is_probed_once_until_its_files_change_and_a_missing_one_is_unavailable() -> R {
    // docs/adr/ADR-022.md decision 10: the registry probes lazily and caches by the launcher's and implementation's
    // identity; an agent not on PATH, or not an agent, is unavailable; what was seen is read without looking again,
    // an agent never looked at is unknown until the wanted ones are refreshed.
    let dir = tempfile::tempdir()?;
    fake_claude(dir.path(), "first")?;
    let registry = Registry::new(format!("{}:/usr/bin:/bin", dir.path().display()).into());
    let ready = registry.look(Agent::Claude)?;
    assert_eq!(ready.version, "2.1.318 (Claude Code)");
    assert!(matches!(&ready.facts, launch::Facts::Claude { help } if !help.is_empty()));
    let probed = runs(dir.path());
    assert!(probed > 0);
    assert_eq!(registry.look(Agent::Claude)?, ready);
    assert_eq!(runs(dir.path()), probed, "probed again without a change");
    fake_claude(dir.path(), "second, a little longer")?;
    registry.look(Agent::Claude)?;
    assert!(
        runs(dir.path()) > probed,
        "a changed launcher was not probed again"
    );
    let after = runs(dir.path());
    assert!(registry.look(Agent::Codex).is_err());
    assert!(matches!(registry.seen(Agent::Codex), Some(Err(_))));
    assert_eq!(registry.seen(Agent::Pi), None);
    let named: BTreeSet<String> = [
        "claude".to_owned(),
        "codex".to_owned(),
        "gpt".to_owned(),
        "pi".to_owned(),
    ]
    .into();
    let known = registry.availability();
    assert_eq!(known.available, Some(["claude".to_owned()].into()));
    assert_eq!(
        known.unavailable.keys().cloned().collect::<Vec<_>>(),
        ["codex".to_owned()]
    );
    assert!(known.unknown("pi"), "pi was not looked at yet");
    registry.want(&named);
    registry.refresh();
    assert_eq!(runs(dir.path()), after, "looked at unchanged, probed again");
    let known = registry.availability();
    assert!(
        known.unavailable.contains_key("pi") && !known.unknown("pi"),
        "{known:?}"
    );
    assert!(known.unavailable["codex"].contains("PATH"), "{known:?}");
    let capabilities = ready.session_capabilities(Agent::Claude, dir.path())?;
    assert_eq!(capabilities["structured_events"], true);
    Ok(())
}

#[test]
fn a_roles_needs_follow_its_contract() {
    // Decision 10 (REQ-020 decision 1); docs/adr/ADR-030.md decision 12: the developer and qa need command execution.
    let set = |items: &[&str]| {
        items
            .iter()
            .map(|s| (*s).to_owned())
            .collect::<BTreeSet<_>>()
    };
    assert_eq!(
        required("developer", Some("developer")),
        set(&["command_execution", "structured_events"])
    );
    assert_eq!(
        required("qa", Some("qa")),
        set(&["command_execution", "structured_events"])
    );
    assert_eq!(
        required("reviewer", Some("reviewer")),
        set(&["resume", "structured_events"])
    );
    assert_eq!(
        required("commander", Some("commander")),
        set(&["read_only_workspace", "resume", "structured_events"])
    );
    assert_eq!(required("other", None), set(&["structured_events"]));
}

#[test]
fn a_look_the_hosts_stop_ends_says_nothing_of_its_agent() -> R {
    // M2T07R-352 (docs/adr/ADR-022.md decision 10): a probe the stop ended is not a finding about the agent: the agent
    // stays not looked at (neither available nor unavailable), so no dispatch takes the host's stop for it.
    let dir = tempfile::tempdir()?;
    let script = dir.path().join("claude");
    std::fs::write(
        &script,
        format!(
            "#!/bin/sh\necho $$ > '{pid}'\nexec sleep 30\n",
            pid = dir.path().join("pid").display()
        ),
    )?;
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755))?;
    let registry = Arc::new(Registry::new(
        format!("{}:/usr/bin:/bin", dir.path().display()).into(),
    ));
    let looking = registry.clone();
    let look = std::thread::spawn(move || looking.look(Agent::Claude));
    let end = std::time::Instant::now() + Duration::from_secs(20);
    while !dir.path().join("pid").exists() {
        assert!(std::time::Instant::now() < end, "the probe never ran");
        std::thread::sleep(Duration::from_millis(20));
    }
    registry.stop();
    let looked = look.join().map_err(|_| "the look panicked")?;
    assert!(looked.is_err(), "{looked:?}");
    assert_eq!(registry.seen(Agent::Claude), None);
    let known = registry.availability();
    assert!(
        !known.unavailable.contains_key("claude")
            && !known
                .available
                .as_ref()
                .is_some_and(|a| a.contains("claude")),
        "{known:?}"
    );
    Ok(())
}

#[test]
fn a_registry_reads_pis_settings_from_its_own_directory_only() -> R {
    // M2T17R-59 (docs/adr/ADR-024.md decision 7): which provider pi's login is checked for comes from the settings in
    // the registry's pi directory, never from the user's ~/.pi/agent behind a test's back. With a default provider
    // there, its status command runs for it and a clear "not logged in" is recorded; with none, no status command
    // runs and the login is not taken as missing.
    let bin = tempfile::tempdir()?;
    let help = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../tests/fixtures/protocol/pi/1.5.0/help.txt"
    );
    let script = bin.path().join("pi");
    std::fs::write(
        &script,
        format!(
            "#!/bin/sh\necho \"$*\" >> '{runs}'\ncase \"$1\" in\n --version) echo '1.5.0';;\n --help) cat '{help}';;\n \
             auth) echo '{{\"status\": \"not_ready\", \"reason\": \"credentials_not_configured\"}}'; exit 1;;\n \
             *) exit 2;;\nesac\n",
            runs = bin.path().join("runs").display()
        ),
    )?;
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755))?;
    let path: OsString = format!("{}:/usr/bin:/bin", bin.path().display()).into();
    let wanted: BTreeSet<String> = ["pi".to_owned()].into();
    let configured = tempfile::tempdir()?;
    std::fs::write(
        configured.path().join("settings.json"),
        r#"{"defaultProvider": "zz-test-provider"}"#,
    )?;
    let registry = Registry::with_pi_dir(path.clone(), Some(configured.path().to_path_buf()));
    registry.want(&wanted);
    registry.refresh();
    let known = registry.availability();
    assert!(known.auth_missing.contains_key("pi"), "{known:?}");
    assert!(
        std::fs::read_to_string(bin.path().join("runs"))?
            .lines()
            .any(|l| l == "auth check --provider zz-test-provider --json --no-refresh"),
        "pi's status command was not run for the provider of the registry's directory"
    );
    std::fs::remove_file(bin.path().join("runs"))?;
    let empty = tempfile::tempdir()?;
    let registry = Registry::with_pi_dir(path, Some(empty.path().to_path_buf()));
    registry.want(&wanted);
    registry.refresh();
    let known = registry.availability();
    assert!(
        known.auth_missing.is_empty() && known.available == Some(["pi".to_owned()].into()),
        "{known:?}"
    );
    assert!(
        !std::fs::read_to_string(bin.path().join("runs"))?
            .lines()
            .any(|l| l.starts_with("auth")),
        "a status command ran with no provider in the registry's directory"
    );
    Ok(())
}

#[test]
fn each_actual_look_at_an_agent_moves_its_observations_identity_and_a_cached_one_does_not() -> R {
    // docs/adr/ADR-025.md decision 5 (-306, -355): an observation's identity is (host_epoch, n), n the registry's
    // actual looks at the agent (a probe, a PATH that lacks it, a login check); a look answered from the cache is none.
    let dir = tempfile::tempdir()?;
    fake_claude(dir.path(), "first")?;
    let registry = Registry::new(format!("{}:/usr/bin:/bin", dir.path().display()).into());
    assert!(registry.observations(3).is_empty(), "nothing looked at yet");
    registry.look(Agent::Claude)?;
    let first = registry.observations(3)["claude"];
    assert_eq!((first.host_epoch, first.available), (3, true));
    registry.look(Agent::Claude)?;
    assert_eq!(
        registry.observations(3)["claude"].n,
        first.n,
        "a cached look"
    );
    fake_claude(dir.path(), "second, a little longer")?;
    registry.look(Agent::Claude)?;
    assert!(
        registry.observations(3)["claude"].n > first.n,
        "probed again"
    );
    assert!(registry.look(Agent::Codex).is_err());
    let codex = registry.observations(3)["codex"];
    assert!(!codex.available);
    assert!(registry.look(Agent::Codex).is_err());
    assert!(
        registry.observations(3)["codex"].n > codex.n,
        "a PATH that lacks it is looked at each time"
    );
    Ok(())
}

/// The host epoch the registry tests give their snapshots.
const EPOCH: i64 = 7;

/// The suite set the tests' manifests are recorded under (a stand-in for the build's digest, decision 9).
fn suite_set() -> String {
    "5".repeat(64)
}

/// A fake `claude` in `dir` (`note` makes another identity) answering `--version`, `--help` with `help` (a shell
/// command) and `auth status --json`, logged in unless `dir/login` says `out`; each run's first argument is appended to
/// `dir/args`. With `slow_once` its first `--version` sleeps past any probe's limit and every later one answers.
fn claude_script(dir: &Path, note: &str, help: &str, slow_once: bool) -> R {
    let slow = if slow_once {
        format!(
            "if [ \"$1\" = --version ] && [ ! -e '{m}' ]; then : > '{m}'; exec sleep 30; fi\n",
            m = dir.join("slowed").display()
        )
    } else {
        String::new()
    };
    let script = dir.join("claude");
    std::fs::write(
        &script,
        format!(
            "#!/bin/sh\n# {note}\necho \"$1\" >> '{args}'\n{slow}case \"$1\" in\n --version) echo '2.1.318 (Claude Code)';;\n \
             --help) {help};;\n auth) if [ \"$(cat '{login}' 2>/dev/null)\" = out ]; then \
             echo '{{\"loggedIn\": false}}'; exit 1; fi; echo '{{\"loggedIn\": true}}';;\n *) exit 2;;\nesac\n",
            args = dir.join("args").display(),
            login = dir.join("login").display(),
        ),
    )?;
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755))?;
    Ok(())
}

fn claude(dir: &Path, note: &str) -> R {
    claude_script(dir, note, &format!("cat '{HELP}'"), false)
}

/// How many times the fake was asked for its version: once per probe.
fn versions(dir: &Path) -> usize {
    std::fs::read_to_string(dir.join("args"))
        .map(|s| s.lines().filter(|l| *l == "--version").count())
        .unwrap_or(0)
}

fn login(dir: &Path, state: &str) -> R {
    std::fs::write(dir.join("login"), state)?;
    Ok(())
}

fn path_of(dir: &Path) -> OsString {
    format!("{}:/usr/bin:/bin", dir.display()).into()
}

fn wanted(names: &[&str]) -> BTreeSet<String> {
    names.iter().map(|n| (*n).to_owned()).collect()
}

fn usable(fact: Option<Fact>) -> R<Usable> {
    match fact {
        Some(Fact::Usable(usable)) => Ok(*usable),
        other => Err(format!("not usable: {other:?}").into()),
    }
}

/// What a turn of claude prepared now would run as: its fact's identity and the registry's generation now.
fn ran(registry: &Registry) -> R<Ran> {
    let snapshot = registry.snapshot(EPOCH);
    let identity = usable(snapshot.facts.get("claude").cloned())?.identity;
    let seen = snapshot
        .observations
        .get("claude")
        .ok_or("no observation")?;
    Ok(Ran {
        agent: Agent::Claude,
        identity,
        generation: (seen.host_epoch, seen.n),
    })
}

/// `project`'s manifest with claude's entry as the registry's last probe found it, its suite `status` under
/// [`suite_set`].
fn record(project: &Path, registry: &Registry, status: SuiteStatus) -> R {
    record_cases(project, registry, status, Vec::new())
}

/// [`record`] with the suite's `cases`.
fn record_cases(
    project: &Path,
    registry: &Registry,
    status: SuiteStatus,
    cases: Vec<compat::SuiteCase>,
) -> R {
    let ready = registry.seen(Agent::Claude).ok_or("not seen")??;
    let mut entry = ready.entry.clone();
    entry.suite = Suite {
        status,
        fixture_set_sha256: suite_set(),
        run_at: Some(Some("2026-11-14T00:00:00Z".to_owned())),
        cases: Some(cases),
    };
    let manifest = CompatManifest::new([(Agent::Claude, entry)].into());
    std::fs::create_dir_all(project.join(".hoh"))?;
    std::fs::write(
        project.join(".hoh/compat-manifest.json"),
        serde_json::to_vec_pretty(&manifest)?,
    )?;
    Ok(())
}

fn file_stamp(path: &Path) -> R<FileStamp> {
    use std::os::unix::fs::MetadataExt as _;
    let m = std::fs::metadata(path)?;
    Ok(FileStamp {
        dev: m.dev(),
        ino: m.ino(),
        ctime_sec: m.ctime(),
        ctime_nsec: m.ctime_nsec(),
    })
}

#[test]
fn a_temporary_probe_failure_is_probed_again_within_auth_every_and_a_permanent_one_is_not() -> R {
    // docs/adr/ADR-030.md decision 2: a look's failure keeps its ProbeError class; a temporary one (here a probe that
    // timed out) is not cached by the files' stamps for good but probed again once AUTH_EVERY has passed, the same
    // files then answering; a permanent one (a CLI HoH cannot drive) stays cached until its files change.
    let every = Duration::from_millis(1500);
    let bin = tempfile::tempdir()?;
    claude_script(bin.path(), "slow", &format!("cat '{HELP}'"), true)?;
    let project = tempfile::tempdir()?;
    let registry =
        Registry::new(path_of(bin.path())).with_timings(Duration::from_millis(500), every);
    assert_eq!(registry.open_manifest(project.path()), None);
    registry.want(&wanted(&["claude"]));
    registry.refresh();
    assert!(
        matches!(registry.seen(Agent::Claude), Some(Err(why)) if why.contains("timed out")),
        "{:?}",
        registry.seen(Agent::Claude)
    );
    assert_eq!(versions(bin.path()), 1);
    registry.refresh();
    assert_eq!(versions(bin.path()), 1, "probed again within AUTH_EVERY");
    std::thread::sleep(every + Duration::from_millis(100));
    registry.refresh();
    assert_eq!(versions(bin.path()), 2, "not probed again after AUTH_EVERY");
    assert!(
        matches!(registry.seen(Agent::Claude), Some(Ok(_))),
        "{:?}",
        registry.seen(Agent::Claude)
    );
    usable(registry.fact(Agent::Claude))?;
    // A permanent failure: probed once, kept while its files stay as they were.
    let other = tempfile::tempdir()?;
    claude_script(other.path(), "no interface", "echo 'usage: claude'", false)?;
    let registry =
        Registry::new(path_of(other.path())).with_timings(Duration::from_millis(500), every);
    registry.open_manifest(project.path());
    registry.want(&wanted(&["claude"]));
    registry.refresh();
    assert!(
        matches!(registry.fact(Agent::Claude), Some(Fact::Unsupported(_))),
        "{:?}",
        registry.fact(Agent::Claude)
    );
    std::thread::sleep(every + Duration::from_millis(100));
    registry.refresh();
    assert_eq!(
        versions(other.path()),
        1,
        "a permanent failure probed again"
    );
    Ok(())
}

#[test]
fn a_chmod_alone_moves_the_stamp_and_the_agent_is_probed_again() -> R {
    // Decision 2 (M2T15D-201): a file's stamp has its change time too, so a change of metadata only (a chmod to the
    // same mode) is probed again; the fact's stamp is the files' (dev, ino, ctime) as stat reads them.
    let bin = tempfile::tempdir()?;
    claude(bin.path(), "first")?;
    let project = tempfile::tempdir()?;
    let registry = Registry::new(path_of(bin.path()));
    registry.open_manifest(project.path());
    registry.want(&wanted(&["claude"]));
    registry.refresh();
    registry.refresh();
    assert_eq!(versions(bin.path()), 1);
    let launcher = bin.path().join("claude");
    let before = file_stamp(&launcher)?;
    let end = std::time::Instant::now() + Duration::from_secs(5);
    while file_stamp(&launcher)? == before {
        assert!(std::time::Instant::now() < end, "the ctime never moved");
        std::thread::sleep(Duration::from_millis(10));
        std::fs::set_permissions(&launcher, std::fs::Permissions::from_mode(0o755))?;
    }
    registry.refresh();
    assert_eq!(versions(bin.path()), 2, "a chmod was not probed again");
    let fact = usable(registry.fact(Agent::Claude))?;
    assert_eq!(fact.stamp.launcher, file_stamp(&launcher)?);
    // claude's launcher is its implementation.
    assert_eq!(fact.stamp.implementation, fact.stamp.launcher);
    Ok(())
}

#[test]
fn a_turns_auth_failure_latches_login_missing_until_a_visible_recovery() -> R {
    // Decision 2 (M2T15D-07): a turn's BLOCKED_AUTH under the current identity and generation is the agent's fact; a
    // look that only says "logged in" does not clear it, a logged-out then logged-in transition or a new identity does.
    let bin = tempfile::tempdir()?;
    claude(bin.path(), "A")?;
    let project = tempfile::tempdir()?;
    let registry =
        Registry::new(path_of(bin.path())).with_timings(Duration::from_secs(20), Duration::ZERO);
    registry.open_manifest(project.path());
    registry.want(&wanted(&["claude"]));
    registry.refresh();
    let first = ran(&registry)?;
    assert_eq!(registry.turn_auth_failed(&first, "A1"), None, "not latched");
    let latched = Some(Fact::LoginMissing("turn A1 failed BLOCKED_AUTH".to_owned()));
    assert_eq!(registry.fact(Agent::Claude), latched);
    assert!(
        registry.availability().auth_missing.contains_key("claude"),
        "{:?}",
        registry.availability()
    );
    registry.refresh();
    assert_eq!(
        registry.fact(Agent::Claude),
        latched,
        "a look that only says logged in cleared it"
    );
    login(bin.path(), "out")?;
    registry.refresh();
    assert!(
        matches!(registry.fact(Agent::Claude), Some(Fact::LoginMissing(why)) if !why.starts_with("turn")),
        "{:?}",
        registry.fact(Agent::Claude)
    );
    login(bin.path(), "in")?;
    registry.refresh();
    usable(registry.fact(Agent::Claude))?;
    let second = ran(&registry)?;
    assert_eq!(registry.turn_auth_failed(&second, "A2"), None);
    assert_eq!(
        registry.fact(Agent::Claude),
        Some(Fact::LoginMissing("turn A2 failed BLOCKED_AUTH".to_owned()))
    );
    claude(bin.path(), "B")?;
    registry.refresh();
    let b = usable(registry.fact(Agent::Claude))?;
    assert_ne!(b.identity, second.identity, "the same identity");
    Ok(())
}

#[test]
fn a_late_auth_failure_of_an_older_identity_leaves_the_newer_one_usable() -> R {
    // M2T15D-07 (decision 2, K8): A's turn started at generation g1; B is looked at (g2, another identity) and
    // verified; A's late BLOCKED_AUTH is only a diagnostic, B stays usable and verified.
    let bin = tempfile::tempdir()?;
    claude(bin.path(), "A")?;
    let project = tempfile::tempdir()?;
    let registry = Registry::new(path_of(bin.path())).with_suite_set(&suite_set());
    registry.open_manifest(project.path());
    registry.want(&wanted(&["claude"]));
    registry.refresh();
    let a = ran(&registry)?;
    claude(bin.path(), "B, another identity")?;
    registry.refresh();
    record(project.path(), &registry, SuiteStatus::Pass)?;
    assert_eq!(registry.open_manifest(project.path()), None);
    let b = usable(registry.fact(Agent::Claude))?;
    assert_eq!(b.compat, Compat::Verified);
    assert_ne!(b.identity, a.identity);
    assert!(
        b.generation > a.generation,
        "{:?} {:?}",
        b.generation,
        a.generation
    );
    let said = registry.turn_auth_failed(&a, "A1");
    assert!(
        said.as_ref()
            .is_some_and(|d| d.kind == TURN_AUTH_IGNORED && d.detail.contains("A1")),
        "{said:?}"
    );
    assert_eq!(usable(registry.fact(Agent::Claude))?, b);
    Ok(())
}

#[test]
fn an_auth_failure_from_before_a_visible_login_does_not_latch() -> R {
    // M2T15D-07: the same identity, but the turn started before a logged-out then logged-in transition: its failure is
    // older than the latest recovery and only said; a turn started after it latches.
    let bin = tempfile::tempdir()?;
    claude(bin.path(), "A")?;
    let project = tempfile::tempdir()?;
    let registry =
        Registry::new(path_of(bin.path())).with_timings(Duration::from_secs(20), Duration::ZERO);
    registry.open_manifest(project.path());
    registry.want(&wanted(&["claude"]));
    registry.refresh();
    let before = ran(&registry)?;
    login(bin.path(), "out")?;
    registry.refresh();
    login(bin.path(), "in")?;
    registry.refresh();
    let now = usable(registry.fact(Agent::Claude))?;
    assert_eq!(now.identity, before.identity);
    assert!(
        registry
            .turn_auth_failed(&before, "A1")
            .is_some_and(|d| d.kind == TURN_AUTH_IGNORED),
        "latched"
    );
    assert_eq!(usable(registry.fact(Agent::Claude))?, now);
    let after = ran(&registry)?;
    assert_eq!(registry.turn_auth_failed(&after, "A2"), None);
    assert_eq!(
        registry.fact(Agent::Claude),
        Some(Fact::LoginMissing("turn A2 failed BLOCKED_AUTH".to_owned()))
    );
    Ok(())
}

#[test]
fn a_snapshot_reads_each_wanted_agents_fact_and_observation_and_fact_is_its_item() -> R {
    // Decisions 1 and 2 (M2T15D-51, -100): the snapshot has each wanted agent looked at, its fact and observation;
    // `verified` agrees with the fact; `fact(agent)` is the same moment's item; the usable fact carries the probe's
    // identity, the files' stamps, the look's generation and the session capabilities in the project.
    let bin = tempfile::tempdir()?;
    claude(bin.path(), "A")?;
    let project = tempfile::tempdir()?;
    let registry = Registry::new(path_of(bin.path())).with_suite_set(&suite_set());
    assert_eq!(registry.open_manifest(project.path()), None);
    registry.want(&wanted(&["claude", "codex"]));
    registry.refresh();
    let snapshot = registry.snapshot(EPOCH);
    assert_eq!(
        snapshot.facts.keys().collect::<Vec<_>>(),
        ["claude", "codex"],
        "{snapshot:?}"
    );
    assert_eq!(
        snapshot.observations.keys().collect::<Vec<_>>(),
        ["claude", "codex"]
    );
    for agent in [Agent::Claude, Agent::Codex] {
        assert_eq!(
            registry.fact(agent).as_ref(),
            snapshot.facts.get(agent.as_str())
        );
    }
    assert!(matches!(
        snapshot.facts["codex"],
        Fact::NotInstalled(ref why) if why.contains("PATH")
    ));
    let codex = snapshot.observations["codex"];
    assert!(!codex.available && !codex.verified);
    let claude = usable(snapshot.facts.get("claude").cloned())?;
    let ready = registry.seen(Agent::Claude).ok_or("not seen")??;
    assert_eq!(claude.version, ready.version);
    assert_eq!(claude.identity, ready.entry.identity());
    assert_eq!(claude.stamp, ready.stamp);
    assert_eq!(claude.generation.0, EPOCH);
    assert!(claude.generation.1 <= snapshot.observations["claude"].n);
    assert_eq!(
        claude.session,
        ready.session_record(
            Agent::Claude,
            project.path(),
            None,
            compat::SUITE_SET_SHA256.as_str()
        )?
    );
    assert_eq!(
        claude.granted,
        hoh_core::decision::granted_capabilities(&claude.session)
    );
    assert!(matches!(claude.compat, Compat::Pending(_)));
    let seen = snapshot.observations["claude"];
    assert_eq!(seen.host_epoch, EPOCH);
    assert!(seen.available && seen.logged_in && !seen.verified);
    // Verified once the manifest's entry matches, and not once it records a failure.
    record(project.path(), &registry, SuiteStatus::Pass)?;
    assert_eq!(registry.open_manifest(project.path()), None);
    let snapshot = registry.snapshot(EPOCH);
    assert_eq!(
        usable(snapshot.facts.get("claude").cloned())?.compat,
        Compat::Verified
    );
    assert!(snapshot.observations["claude"].verified);
    assert_eq!(
        registry.fact(Agent::Claude).as_ref(),
        snapshot.facts.get("claude")
    );
    record(project.path(), &registry, SuiteStatus::Fail)?;
    registry.open_manifest(project.path());
    let snapshot = registry.snapshot(EPOCH);
    assert!(matches!(
        usable(snapshot.facts.get("claude").cloned())?.compat,
        Compat::Failed(_)
    ));
    assert!(!snapshot.observations["claude"].verified);
    // An agent not wanted is not in the snapshot, whatever was seen of it.
    registry.want(&wanted(&["codex"]));
    let snapshot = registry.snapshot(EPOCH);
    assert_eq!(snapshot.facts.keys().collect::<Vec<_>>(), ["codex"]);
    Ok(())
}

#[test]
fn a_manifest_missing_unreadable_or_not_schema_valid_is_empty_and_leftovers_go() -> R {
    // Decision 10 ("清单只由 host 写，放在注册表里"): a missing manifest is empty; one that cannot be read or is not
    // schema-valid is empty too, with a `compat.manifest_unreadable` diagnostic; temporary files a crashed publish left
    // in the same directory are deleted, nothing else.
    let bin = tempfile::tempdir()?;
    claude(bin.path(), "A")?;
    let project = tempfile::tempdir()?;
    let hoh = project.path().join(".hoh");
    std::fs::create_dir_all(&hoh)?;
    let leftover = compat::manifest_temp(project.path(), "123-4");
    std::fs::write(&leftover, "{")?;
    std::fs::write(hoh.join("other.tmp"), "kept")?;
    let registry = Registry::new(path_of(bin.path())).with_suite_set(&suite_set());
    assert_eq!(
        registry.open_manifest(project.path()),
        None,
        "a missing manifest"
    );
    assert!(!leftover.exists(), "a leftover temporary manifest was kept");
    assert!(hoh.join("other.tmp").exists());
    registry.want(&wanted(&["claude"]));
    registry.refresh();
    let compat = |registry: &Registry| usable(registry.fact(Agent::Claude)).map(|u| u.compat);
    assert!(matches!(compat(&registry)?, Compat::Pending(_)));
    record(project.path(), &registry, SuiteStatus::Pass)?;
    assert_eq!(registry.open_manifest(project.path()), None);
    assert_eq!(compat(&registry)?, Compat::Verified);
    let manifest = hoh.join("compat-manifest.json");
    let valid = std::fs::read(&manifest)?;
    let mut invalid: serde_json::Value = serde_json::from_slice(&valid)?;
    invalid["agents"]["claude"]["suite"]["fixture_set_sha256"] = serde_json::json!("not hex");
    for (what, bytes) in [
        ("not JSON", b"{".to_vec()),
        ("not schema-valid", serde_json::to_vec(&invalid)?),
    ] {
        std::fs::write(&manifest, &bytes)?;
        let said = registry.open_manifest(project.path());
        assert!(
            said.as_ref().is_some_and(
                |d| d.kind == hoh_core::kinds::ProducedEventKind::CompatManifestUnreadable
            ),
            "{what}: {said:?}"
        );
        assert!(matches!(compat(&registry)?, Compat::Pending(_)), "{what}");
    }
    std::fs::write(&manifest, &valid)?;
    assert_eq!(registry.open_manifest(project.path()), None);
    assert_eq!(compat(&registry)?, Compat::Verified);
    std::fs::remove_file(&manifest)?;
    assert_eq!(registry.open_manifest(project.path()), None);
    assert!(matches!(compat(&registry)?, Compat::Pending(_)));
    Ok(())
}

#[test]
fn a_snapshot_has_each_looked_at_agents_probe_for_the_evidence() -> R {
    // docs/adr/ADR-030.md decision 5: the evidence of a Block or a Switch names, for each candidate, what its look found;
    // the snapshot carries it beside the fact, read under the same lock: a failed look's class and detail, a ready
    // agent's version, launcher, hashes, capabilities and compat verdict, with the look's identity (host_epoch, n).
    let bin = tempfile::tempdir()?;
    claude(bin.path(), "A")?;
    let project = tempfile::tempdir()?;
    let registry = Registry::new(path_of(bin.path())).with_suite_set(&suite_set());
    registry.open_manifest(project.path());
    registry.want(&wanted(&["claude", "pi"]));
    registry.refresh();
    let snapshot = registry.snapshot(EPOCH);
    let pi = snapshot.probes.get("pi").ok_or("no probe of pi")?;
    assert_eq!(pi["class"], "NotFound", "{pi}");
    assert!(
        pi["detail"].as_str().is_some_and(|d| d.contains("PATH")),
        "{pi}"
    );
    assert_eq!(
        pi["observation"],
        serde_json::json!({"host_epoch": EPOCH, "n": snapshot.observations["pi"].n})
    );
    let claude = snapshot.probes.get("claude").ok_or("no probe of claude")?;
    let ready = registry.seen(Agent::Claude).ok_or("not seen")??;
    assert_eq!(claude["class"], serde_json::Value::Null, "{claude}");
    assert_eq!(claude["cli_version"], ready.entry.cli_version.as_str());
    assert_eq!(claude["launcher_path"], ready.entry.launcher_path.as_str());
    assert_eq!(
        claude["implementation_sha256"],
        ready.entry.implementation_sha256.as_str()
    );
    assert_eq!(claude["help_sha256"], ready.entry.help_sha256.as_str());
    assert_eq!(
        claude["capabilities"],
        serde_json::to_value(&ready.entry.capabilities)?
    );
    assert!(claude["compat"].get("pending").is_some(), "{claude}");
    assert_eq!(
        claude["observation"],
        serde_json::json!({"host_epoch": EPOCH, "n": snapshot.observations["claude"].n})
    );
    registry.want(&wanted(&["claude"]));
    assert!(
        !registry.snapshot(EPOCH).probes.contains_key("pi"),
        "not wanted"
    );
    Ok(())
}

/// Run R's qa as the store reads it: bound to pi at epoch 1, ACTIVE with no session, `order` its order.
fn qa(order: &[&str]) -> Staffed {
    Staffed {
        run_id: "R".to_owned(),
        role: "qa".to_owned(),
        role_epoch: 1,
        agent: "pi".to_owned(),
        model: None,
        preferred: "pi".to_owned(),
        preferred_model: None,
        state: BindingState::Active,
        blocked_reason: None,
        missing: Vec::new(),
        session: None,
        live: false,
        order: order.iter().map(|a| (*a).to_owned()).collect(),
        required: required("qa", Some("qa")),
        excluded: Vec::new(),
        pending: None,
    }
}

/// pi not installed, claude usable and verified, with what their looks found.
fn pi_gone_claude_verified() -> Snapshot {
    let launcher = FileStamp {
        dev: 1,
        ino: 2,
        ctime_sec: 3,
        ctime_nsec: 4,
    };
    // Command execution as claude 2.1.318's probe measures it from the recorded help (ADR-030 decision 12): qa needs it.
    let session =
        serde_json::json!({"structured_events": true, "resume": true, "command_execution": true});
    let mut snapshot = Snapshot::default();
    snapshot.facts.insert(
        "pi".to_owned(),
        Fact::NotInstalled("pi is not on PATH".to_owned()),
    );
    snapshot.facts.insert(
        "claude".to_owned(),
        Fact::Usable(Box::new(Usable {
            version: "2.1.318 (Claude Code)".to_owned(),
            identity: AgentIdentity {
                launcher_path: "/bin/claude".to_owned(),
                launcher_sha256: "1".repeat(64),
                implementation_path: "/bin/claude".to_owned(),
                implementation_sha256: "1".repeat(64),
            },
            stamp: Stamp {
                launcher,
                implementation: launcher,
            },
            generation: (EPOCH, 1),
            granted: hoh_core::decision::granted_capabilities(&session),
            session,
            withheld: Default::default(),
            compat: Compat::Verified,
        })),
    );
    snapshot.probes.insert(
        "pi".to_owned(),
        serde_json::json!({"class": "NotFound", "detail": "pi is not on PATH"}),
    );
    snapshot.probes.insert(
        "claude".to_owned(),
        serde_json::json!({"class": null, "cli_version": "2.1.318 (Claude Code)"}),
    );
    snapshot
}

#[tokio::test]
async fn a_judgment_whose_evidence_cannot_be_kept_writes_nothing() -> R {
    // docs/adr/ADR-030.md decision 5: a Block or a Switch keeps its evidence first, each evaluated candidate with what
    // its look found, as an object of the project; when the object cannot be written the judgment is not written this
    // tick (no evidence, no switch and no block).
    let snapshot = pi_gone_claude_verified();
    let project = tempfile::tempdir()?;
    let Some(StaffWrite::Block {
        reason,
        missing,
        evidence,
    }) = write_of(
        &qa(&["pi"]),
        judge(&qa(&["pi"]), &snapshot),
        &snapshot,
        project.path(),
        hoh_core::space::DEFAULT_MIN_FREE_BYTES,
        None,
    )
    .await
    else {
        return Err("no block".into());
    };
    assert_eq!(
        (reason, missing),
        (
            hoh_core::protocol::BlockedReason::AgentUnavailable,
            vec!["pi:not_installed".to_owned()]
        )
    );
    let kept: serde_json::Value =
        serde_json::from_slice(&hoh_core::objects::get(project.path(), &evidence.sha256)?)?;
    assert_eq!(
        kept,
        serde_json::json!([{"agent": "pi", "line": "pi:not_installed",
                             "probe": {"class": "NotFound", "detail": "pi is not on PATH"}}])
    );
    let Some(StaffWrite::Switch { to, evidence, .. }) = write_of(
        &qa(&["pi", "claude"]),
        judge(&qa(&["pi", "claude"]), &snapshot),
        &snapshot,
        project.path(),
        hoh_core::space::DEFAULT_MIN_FREE_BYTES,
        None,
    )
    .await
    else {
        return Err("no switch".into());
    };
    assert_eq!(to, "claude");
    let kept: serde_json::Value =
        serde_json::from_slice(&hoh_core::objects::get(project.path(), &evidence.sha256)?)?;
    assert_eq!(
        kept.as_array()
            .map(|items| items.iter().map(|i| i["line"].clone()).collect::<Vec<_>>()),
        Some(vec![
            serde_json::json!("pi:not_installed"),
            serde_json::json!("claude:usable")
        ])
    );
    // The objects cannot be written where `.hoh/objects` is a file.
    let broken = tempfile::tempdir()?;
    std::fs::create_dir_all(broken.path().join(".hoh"))?;
    std::fs::write(broken.path().join(".hoh/objects"), "not a directory")?;
    for order in [&["pi"][..], &["pi", "claude"][..]] {
        let written = write_of(
            &qa(order),
            judge(&qa(order), &snapshot),
            &snapshot,
            broken.path(),
            hoh_core::space::DEFAULT_MIN_FREE_BYTES,
            None,
        )
        .await;
        assert_eq!(written, None, "{order:?}");
    }
    // Non-default 64 MiB reserve at 48 MiB available refuses evidence write (M4T03B-100).
    let low_dir = tempfile::tempdir()?;
    assert_eq!(
        write_of(
            &qa(&["pi"]),
            judge(&qa(&["pi"]), &snapshot),
            &snapshot,
            low_dir.path(),
            64 << 20,
            Some(48 << 20),
        )
        .await,
        None
    );
    Ok(())
}

/// Decision 4's judgment of `staffed` under `snapshot`.
fn judge(staffed: &Staffed, snapshot: &Snapshot) -> Judgment {
    hoh_core::staffing::judge(staffed, &snapshot.facts, &staffed.excluded)
}

#[test]
fn a_prepared_turn_runs_as_the_current_identity_at_the_current_generation() -> R {
    // Decision 2 (M2T15D-07): what a turn prepared now runs as is the identity of the agent's current look and the
    // registry's generation (host_epoch, n) of the agent now, as the snapshot's observation names it; a login look
    // after it moves the generation on, so a turn prepared before a visible recovery is older than it.
    let bin = tempfile::tempdir()?;
    claude(bin.path(), "A")?;
    let project = tempfile::tempdir()?;
    let registry =
        Registry::new(path_of(bin.path())).with_timings(Duration::from_secs(20), Duration::ZERO);
    registry.open_manifest(project.path());
    registry.want(&wanted(&["claude"]));
    assert!(
        registry.prepared(Agent::Claude).is_none(),
        "not looked at yet"
    );
    registry.refresh();
    // The tick's snapshot names the host's epoch before any dispatch (runner.rs), as `ran` takes it.
    let seen = self::ran(&registry)?;
    let Current { ready, ran, .. } = registry.prepared(Agent::Claude).ok_or("not looked at")??;
    assert_eq!(ran, seen);
    assert_eq!(ran.identity, ready.entry.identity());
    assert_eq!(Some(ready), registry.seen(Agent::Claude).transpose()?);
    login(bin.path(), "out")?;
    registry.refresh();
    login(bin.path(), "in")?;
    registry.refresh();
    let later = registry
        .prepared(Agent::Claude)
        .ok_or("not looked at")??
        .ran;
    assert!(later.generation > ran.generation, "{later:?} {ran:?}");
    assert_eq!(later.identity, ran.identity);
    Ok(())
}

/// A registry for a fresh project whose claude (`note` its identity, the fake in the returned directory) was looked at
/// and verified: its manifest entry is the look's, PASS under [`suite_set`].
fn verified_claude(note: &str) -> R<(tempfile::TempDir, tempfile::TempDir, Registry)> {
    let bin = tempfile::tempdir()?;
    claude(bin.path(), note)?;
    let project = tempfile::tempdir()?;
    let registry = Registry::new(path_of(bin.path())).with_suite_set(&suite_set());
    registry.open_manifest(project.path());
    registry.want(&wanted(&["claude"]));
    registry.refresh();
    record(project.path(), &registry, SuiteStatus::Pass)?;
    registry.open_manifest(project.path());
    Ok((bin, project, registry))
}

/// The compat of claude's fact in a snapshot, in `fact` and in `prepared`, and the snapshot observation's `verified`.
fn compats(registry: &Registry) -> R<(Compat, Compat, Compat, bool)> {
    compats_of(registry, Agent::Claude)
}

/// The compat of `agent`'s fact in a snapshot, in `fact` and in `prepared`, and the snapshot observation's `verified`.
fn compats_of(registry: &Registry, agent: Agent) -> R<(Compat, Compat, Compat, bool)> {
    let snapshot = registry.snapshot(EPOCH);
    let seen = usable(snapshot.facts.get(agent.as_str()).cloned())?.compat;
    let now = usable(registry.fact(agent))?.compat;
    let current = registry.prepared(agent).ok_or("not looked at")??;
    usable(Some(current.fact.clone()))?;
    let verified = snapshot.observations[agent.as_str()].verified;
    Ok((seen, now, current.compat, verified))
}

/// A fake pi laid out under `root` as pi's installer lays it out: the launcher `root/bin/pi` answering `--version` and
/// `--help` (the recorded help), each of `versions` a release `install/releases/<version>` whose `node_modules/.bin/pi`
/// links to its own script, and `install/current-version` naming `current`. The launcher.
pub(in crate::host) fn pi_install(root: &Path, versions: &[&str], current: &str) -> R<PathBuf> {
    for version in versions {
        let release = root.join("install/releases").join(version);
        let bundle = release.join("node_modules/pi-coding-agent/dist/bundle");
        std::fs::create_dir_all(&bundle)?;
        std::fs::write(bundle.join("cli.js"), format!("#!/bin/sh\n# {version}\n"))?;
        std::fs::set_permissions(
            bundle.join("cli.js"),
            std::fs::Permissions::from_mode(0o755),
        )?;
        std::fs::create_dir_all(release.join("node_modules/.bin"))?;
        std::os::unix::fs::symlink(
            "../pi-coding-agent/dist/bundle/cli.js",
            release.join("node_modules/.bin/pi"),
        )?;
    }
    std::fs::write(root.join("install/current-version"), format!("{current}\n"))?;
    std::fs::create_dir_all(root.join("bin"))?;
    let launcher = root.join("bin/pi");
    let help = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../tests/fixtures/protocol/pi/1.5.0/help.txt"
    );
    std::fs::write(
        &launcher,
        format!(
            "#!/bin/sh\ncase \"$1\" in\n --version) echo '1.5.0';;\n --help) cat '{help}';;\n *) exit 2;;\nesac\n"
        ),
    )?;
    std::fs::set_permissions(&launcher, std::fs::Permissions::from_mode(0o755))?;
    Ok(launcher)
}

/// A registry of the pi found on `path` (no pi settings, so no login check) for a fresh project, looked at and
/// verified: its manifest entry is the look's, PASS under this build's suite set, its read_only case too. The project
/// and the registry.
pub(in crate::host) fn verified_pi(path: OsString) -> R<(tempfile::TempDir, Arc<Registry>)> {
    let project = tempfile::tempdir()?;
    let registry = Registry::with_pi_dir(path, None);
    registry.open_manifest(project.path());
    registry.want(&wanted(&["pi"]));
    registry.refresh();
    verify(project.path(), &registry, Agent::Pi)?;
    Ok((project, Arc::new(registry)))
}

/// `project`'s manifest with `agent`'s entry as `registry`'s last look found it, PASS under this build's suite set
/// with a passed read_only case (as every suite of this build has it), opened by `registry`.
fn verify(project: &Path, registry: &Registry, agent: Agent) -> R {
    let mut entry = registry.seen(agent).ok_or("not seen")??.entry;
    entry.suite = Suite {
        status: SuiteStatus::Pass,
        fixture_set_sha256: compat::SUITE_SET_SHA256.as_str().to_owned(),
        run_at: Some(Some("2026-11-14T00:00:00Z".to_owned())),
        cases: Some(vec![compat::SuiteCase {
            case: compat::suite::READ_ONLY_CASE.to_owned(),
            status: SuiteStatus::Pass,
        }]),
    };
    std::fs::create_dir_all(project.join(".hoh"))?;
    std::fs::write(
        project.join(".hoh/compat-manifest.json"),
        serde_json::to_vec_pretty(&CompatManifest::new([(agent, entry)].into()))?,
    )?;
    registry.open_manifest(project);
    Ok(())
}

#[test]
fn a_pi_whose_current_version_moved_is_pending_though_none_of_its_files_changed() -> R {
    // M2T15R-01 (docs/adr/ADR-030.md decisions 1, 2 and 13 (b), the CTO's design correction): "this agent is still
    // what its last look found" is one predicate, the look's own: the launcher found on the PATH now, the
    // implementation resolved for it now and their stamps, against the look's. pi's install/current-version moved from
    // A to B with A's files kept: no stamp of the look's files changed, yet the snapshot, `fact` and `prepared` say
    // Pending naming both implementation paths and the observation is not verified, until a look probes B. Moved back
    // to A: Verified again without a look. Another pi earlier on the PATH: Pending naming both launchers.
    let dir = tempfile::tempdir()?;
    let root = dir.path().canonicalize()?;
    let launcher = pi_install(&root, &["A", "B"], "A")?;
    let early = root.join("early");
    std::fs::create_dir_all(&early)?;
    let (_project, registry) = verified_pi(
        format!(
            "{}:{}:/usr/bin:/bin",
            early.display(),
            root.join("bin").display()
        )
        .into(),
    )?;
    let verified = (Compat::Verified, Compat::Verified, Compat::Verified, true);
    assert_eq!(compats_of(&registry, Agent::Pi)?, verified, "unchanged");
    let looked = usable(registry.fact(Agent::Pi))?;
    let a = looked.identity.implementation_path.clone();
    assert!(
        a.ends_with("/install/releases/A/node_modules/pi-coding-agent/dist/bundle/cli.js"),
        "{a}"
    );
    let b = a.replace("/install/releases/A/", "/install/releases/B/");
    std::fs::write(root.join("install/current-version"), "B\n")?;
    // None of the look's files changed: their stamps alone would call A current.
    assert_eq!(file_stamp(Path::new(&a))?, looked.stamp.implementation);
    assert_eq!(file_stamp(&launcher)?, looked.stamp.launcher);
    let names = |compat: &Compat, was: &str, is: &str| {
        matches!(compat, Compat::Pending(why)
            if why.contains("files changed since the last look") && why.contains(was) && why.contains(is))
    };
    let (seen, now, current, observed) = compats_of(&registry, Agent::Pi)?;
    assert!(
        names(&seen, &a, &b) && names(&now, &a, &b) && names(&current, &a, &b) && !observed,
        "{seen:?} {now:?} {current:?} {observed}"
    );
    let after = usable(registry.fact(Agent::Pi))?;
    assert_eq!(
        (&after.identity, after.stamp),
        (&looked.identity, looked.stamp),
        "the fact is still the look's"
    );
    std::fs::write(root.join("install/current-version"), "A\n")?;
    assert_eq!(compats_of(&registry, Agent::Pi)?, verified, "moved back");
    // Another pi earlier on the PATH (resolving the same implementation).
    std::fs::copy(&launcher, early.join("pi"))?;
    let (was, is) = (
        launcher.display().to_string(),
        early.join("pi").display().to_string(),
    );
    let (seen, now, current, observed) = compats_of(&registry, Agent::Pi)?;
    assert!(
        names(&seen, &was, &is)
            && names(&now, &was, &is)
            && names(&current, &was, &is)
            && !observed,
        "{seen:?} {now:?} {current:?} {observed}"
    );
    Ok(())
}

#[test]
fn a_probe_that_found_other_files_than_its_look_is_a_temporary_failure() -> R {
    // M2T15R-01: a look's fact is current while the agent is what that look found, so what its probe identified must be
    // the files the look found. A probe whose entry names other paths (here a launcher in a directory whose name is not
    // UTF-8: the entry's paths are its lossy text, which no file found later has, nor the gate's re-resolution) is no
    // fact of the look's but a temporary probe failure saying so.
    use std::os::unix::ffi::OsStrExt as _;
    let dir = tempfile::tempdir()?;
    let bin = dir.path().join(std::ffi::OsStr::from_bytes(b"bin-\xff"));
    std::fs::create_dir(&bin)?;
    claude(&bin, "not UTF-8")?;
    let project = tempfile::tempdir()?;
    let mut path = bin.into_os_string();
    path.push(":/usr/bin:/bin");
    let registry = Registry::new(path);
    registry.open_manifest(project.path());
    registry.want(&wanted(&["claude"]));
    registry.refresh();
    let fact = registry.fact(Agent::Claude);
    assert!(
        matches!(&fact, Some(Fact::ProbeFailed(why)) if why.contains("files changed while it was probed")),
        "{fact:?}"
    );
    Ok(())
}

#[test]
fn a_file_changed_since_the_last_look_makes_its_fact_pending() -> R {
    // docs/adr/ADR-030.md decision 1 (implementation correction of S6c): the one fact constructor re-stats a ready
    // agent's launcher and implementation under the registry's lock; once their (dev, ino, ctime) is not the look's (a
    // file renamed onto the path, a chmod to the same mode, a file gone), the fact's compat is Pending ("files changed
    // since the last look") in the snapshot, in `fact` and in `prepared`, and the observation is not verified, until
    // the next look probes the files again; its identity and stamp stay the look's. Unchanged files: Verified.
    let changed = |compat: &Compat| matches!(compat, Compat::Pending(why) if why.contains("files changed since the last look"));
    for case in ["renamed", "chmod", "removed"] {
        let (bin, _project, registry) = verified_claude(case)?;
        assert_eq!(
            compats(&registry)?,
            (Compat::Verified, Compat::Verified, Compat::Verified, true),
            "{case}: unchanged"
        );
        let looked = usable(registry.fact(Agent::Claude))?;
        let launcher = bin.path().join("claude");
        match case {
            "renamed" => {
                let other = bin.path().join(".claude-B");
                let mut text = std::fs::read_to_string(&launcher)?;
                text.push_str("# B\n");
                std::fs::write(&other, text)?;
                std::fs::set_permissions(&other, std::fs::Permissions::from_mode(0o755))?;
                std::fs::rename(&other, &launcher)?;
            }
            "chmod" => {
                let before = file_stamp(&launcher)?;
                let end = std::time::Instant::now() + Duration::from_secs(5);
                while file_stamp(&launcher)? == before {
                    assert!(std::time::Instant::now() < end, "the ctime never moved");
                    std::thread::sleep(Duration::from_millis(10));
                    std::fs::set_permissions(&launcher, std::fs::Permissions::from_mode(0o755))?;
                }
            }
            _ => std::fs::remove_file(&launcher)?,
        }
        let (seen, now, current, verified) = compats(&registry)?;
        assert!(
            changed(&seen) && changed(&now) && changed(&current) && !verified,
            "{case}: {seen:?} {now:?} {current:?} {verified}"
        );
        let after = usable(registry.fact(Agent::Claude))?;
        assert_eq!(
            (&after.identity, after.stamp, &after.version),
            (&looked.identity, looked.stamp, &looked.version),
            "{case}"
        );
    }
    Ok(())
}

#[test]
fn the_supervisors_looks_keep_an_agent_verified_only_while_the_registry_still_has_the_snapshots_fact()
-> R {
    // docs/adr/ADR-030.md decision 11 (the note of 2026-11-17): the supervisor and its allocation judge by the tick's
    // snapshot, which staffing judged the bindings by, as the registry still holds it when they run. An agent verified
    // in the snapshot stays so only while its fact now is the snapshot's identity, usable and verified: another file
    // on its path (not looked at yet), another identity looked at (its suite pending), or another identity verified
    // since (its binding not yet rebound) make it unverified there. Nothing unverified in the snapshot is made verified.
    let renamed = |bin: &Path| -> R {
        let launcher = bin.join("claude");
        let other = bin.join(".claude-B");
        let mut text = std::fs::read_to_string(&launcher)?;
        text.push_str("# B\n");
        std::fs::write(&other, text)?;
        std::fs::set_permissions(&other, std::fs::Permissions::from_mode(0o755))?;
        std::fs::rename(&other, &launcher)?;
        Ok(())
    };
    // Whether claude is still verified for the supervisor; whatever it says, the rest of its observation is the
    // snapshot's (its availability and login stay the snapshot's, SVW-52).
    let verified_now = |registry: &Registry, snapshot: &Snapshot| -> bool {
        let now = registry.still_verified(snapshot)["claude"];
        let then = snapshot.observations["claude"];
        assert_eq!(
            Observation {
                verified: then.verified,
                ..now
            },
            then,
            "only `verified` may differ"
        );
        now.verified
    };
    // Unchanged: verified, as in the snapshot (the same observation otherwise).
    let (_bin, _project, registry) = verified_claude("unchanged")?;
    let snapshot = registry.snapshot(EPOCH);
    assert!(snapshot.observations["claude"].verified);
    let still = registry.still_verified(&snapshot);
    assert_eq!(still["claude"], snapshot.observations["claude"]);
    // Another file on the path, not looked at yet; then looked at, its suite not run.
    let (bin, _project, registry) = verified_claude("changed")?;
    let snapshot = registry.snapshot(EPOCH);
    renamed(bin.path())?;
    assert!(
        !verified_now(&registry, &snapshot),
        "another file, not looked at"
    );
    registry.refresh();
    assert!(
        !verified_now(&registry, &snapshot),
        "another identity looked at, pending"
    );
    // Another identity looked at and verified since the snapshot: its binding is still the snapshot's identity's.
    let (bin, project, registry) = verified_claude("verified")?;
    let snapshot = registry.snapshot(EPOCH);
    renamed(bin.path())?;
    registry.refresh();
    record(project.path(), &registry, SuiteStatus::Pass)?;
    registry.open_manifest(project.path());
    assert!(usable(registry.fact(Agent::Claude))?.compat == Compat::Verified);
    assert!(
        !verified_now(&registry, &snapshot),
        "another identity, verified since"
    );
    // Never more than the snapshot: unverified there, verified now, still unverified.
    let later = registry.snapshot(EPOCH);
    assert!(later.observations["claude"].verified);
    let (bin, project, registry) = verified_claude("pending")?;
    renamed(bin.path())?;
    registry.refresh();
    let pending = registry.snapshot(EPOCH);
    assert!(!pending.observations["claude"].verified);
    record(project.path(), &registry, SuiteStatus::Pass)?;
    registry.open_manifest(project.path());
    assert!(usable(registry.fact(Agent::Claude))?.compat == Compat::Verified);
    assert!(!verified_now(&registry, &pending), "not made verified");
    Ok(())
}

const PROTOCOL: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../tests/fixtures/protocol");

/// A fake codex 0.166.0 in `bin` answering the probe from its recording, whose `codex sandbox` acts out what the file
/// `bin/sandbox-mode` says (confined, unconfined, else unavailable), counting its checks in `bin/checks`.
fn fake_codex_sandbox(bin: &Path, mode: &str) -> R {
    std::fs::write(bin.join("sandbox-mode"), mode)?;
    let script = bin.join("codex");
    std::fs::write(
        &script,
        format!(
            "#!/bin/bash\nf='{PROTOCOL}/codex/0.166.0'\nb='{bin}'\ncase \"$1\" in\n --version) echo 'codex-cli 0.166.0'; exit 0;;\n \
             --help) cat \"$f/help.txt\"; exit 0;;\n exec) [ \"$2\" = --help ] && {{ cat \"$f/help-exec.txt\"; exit 0; }}; exit 2;;\n \
             app-server) case \"$2\" in\n  --help) cat \"$f/help-app-server.txt\"; exit 0;;\n  generate-json-schema) \
             [ \"$3\" = --out ] && mkdir -p \"$4\" && cp -R \"$f/app-server-schema/.\" \"$4/\"; exit 0;;\n esac;;\n \
             sandbox) echo x >> \"$b/checks\"; case \"$(cat \"$b/sandbox-mode\")\" in\n  confined) cat \"$5/token\"; exit 1;;\n  \
             unconfined) shift 6; exec \"$@\";;\n  *) echo 'bwrap: unshare user ns: Operation not permitted' >&2; exit 1;;\n esac;;\n\
             esac\nexit 2\n",
            bin = bin.display()
        ),
    )?;
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755))?;
    Ok(())
}

fn checks(bin: &Path) -> usize {
    std::fs::read_to_string(bin.join("checks"))
        .map(|s| s.lines().count())
        .unwrap_or(0)
}

#[test]
fn codexs_host_check_takes_the_read_only_profile_from_granted_only() -> R {
    // docs/adr/ADR-032.md decision 4 (-101, -201) and decision 10 (A): an unavailable (or unconfined) host check, or a
    // degrade to exec, withholds read_only_workspace from what is granted, with the host named as its source; the
    // session record keeps it, so a session stays fresh. Not confined, the check runs again after its interval and a
    // recovery shows; confined, it is not run again until codex's files change.
    let bin = tempfile::tempdir()?;
    let project = tempfile::tempdir()?;
    fake_codex_sandbox(bin.path(), "unavailable")?;
    let registry =
        Registry::with_pi_dir(path_of(bin.path()), None).with_host_check_every(Duration::ZERO);
    registry.open_manifest(project.path());
    registry.want(&wanted(&["codex"]));
    registry.refresh();
    verify(project.path(), &registry, Agent::Codex)?;
    let codex = usable(registry.fact(Agent::Codex))?;
    assert_eq!(
        codex.session[READ_ONLY_WORKSPACE], true,
        "{}",
        codex.session
    );
    assert!(
        !codex.granted.contains(READ_ONLY_WORKSPACE),
        "{:?}",
        codex.granted
    );
    assert_eq!(codex.withheld, [READ_ONLY_WORKSPACE.to_owned()].into());
    let probes = registry.snapshot(EPOCH).probes.clone();
    assert_eq!(
        probes["codex"]["host_check"]["check"], "unavailable",
        "{}",
        probes["codex"]
    );
    assert_eq!(checks(bin.path()), 1);
    // The host fixed: the next refresh past the interval finds it, and the profile is granted again.
    std::fs::write(bin.path().join("sandbox-mode"), "confined")?;
    registry.refresh();
    let codex = usable(registry.fact(Agent::Codex))?;
    assert!(codex.granted.contains(READ_ONLY_WORKSPACE));
    assert!(codex.withheld.is_empty());
    assert_eq!(checks(bin.path()), 2);
    // Confined is not run again by time.
    std::fs::write(bin.path().join("sandbox-mode"), "unavailable")?;
    registry.refresh();
    assert_eq!(checks(bin.path()), 2);
    assert!(
        usable(registry.fact(Agent::Codex))?
            .granted
            .contains(READ_ONLY_WORKSPACE)
    );
    // A degrade to exec of this identity withholds it, as a host fact; one of another identity does nothing.
    let mut other = codex.identity.clone();
    other.implementation_sha256 = "0".repeat(64);
    registry.exec_degraded(Agent::Codex, other);
    assert!(
        usable(registry.fact(Agent::Codex))?
            .granted
            .contains(READ_ONLY_WORKSPACE)
    );
    registry.exec_degraded(Agent::Codex, codex.identity.clone());
    let degraded = usable(registry.fact(Agent::Codex))?;
    assert_eq!(degraded.withheld, [READ_ONLY_WORKSPACE.to_owned()].into());
    assert_eq!(
        degraded.session, codex.session,
        "the session record is unchanged"
    );
    assert_eq!(
        registry.snapshot(EPOCH).probes["codex"]["exec_degraded"],
        true
    );
    // Unconfined from the start: withheld too.
    let bin = tempfile::tempdir()?;
    fake_codex_sandbox(bin.path(), "unconfined")?;
    let registry = Registry::with_pi_dir(path_of(bin.path()), None);
    registry.open_manifest(project.path());
    registry.want(&wanted(&["codex"]));
    registry.refresh();
    verify(project.path(), &registry, Agent::Codex)?;
    let codex = usable(registry.fact(Agent::Codex))?;
    assert_eq!(codex.withheld, [READ_ONLY_WORKSPACE.to_owned()].into());
    Ok(())
}

#[test]
fn the_session_has_read_only_workspace_only_while_the_manifests_read_only_case_passed() -> R {
    // docs/adr/ADR-032.md decision 4, item 3: a verified agent's session record has read_only_workspace as the probe
    // rule, the builder and its manifest entry's read_only case together. A PASS keeps the probe's true, a FAIL makes it
    // false, a NOT_RUN or no such case leaves it unknown; granted follows, and the agent stays verified for every other
    // role. Before any manifest verifies it the probe's value stands (its compat verdict is what waits, ADR-030
    // decision 11). A manifest adopted later (a suite run) moves it too.
    let case = |status| compat::SuiteCase {
        case: "read_only".to_owned(),
        status,
    };
    for (cases, want) in [
        (vec![case(SuiteStatus::Pass)], serde_json::json!(true)),
        (vec![case(SuiteStatus::Fail)], serde_json::json!(false)),
        (vec![case(SuiteStatus::NotRun)], serde_json::Value::Null),
        (Vec::new(), serde_json::Value::Null),
    ] {
        let bin = tempfile::tempdir()?;
        claude(bin.path(), "A")?;
        let project = tempfile::tempdir()?;
        let registry = Registry::new(path_of(bin.path())).with_suite_set(&suite_set());
        registry.open_manifest(project.path());
        registry.want(&wanted(&["claude"]));
        registry.refresh();
        let probed = registry.seen(Agent::Claude).ok_or("not seen")??;
        assert_eq!(
            probed.entry.capabilities.get(READ_ONLY_WORKSPACE),
            Some(&Some(true)),
            "the probe rule holds for the recorded help"
        );
        let pending = usable(registry.fact(Agent::Claude))?;
        assert!(matches!(pending.compat, Compat::Pending(_)));
        assert_eq!(
            pending.session[READ_ONLY_WORKSPACE],
            serde_json::json!(true)
        );
        record_cases(project.path(), &registry, SuiteStatus::Pass, cases.clone())?;
        registry.open_manifest(project.path());
        let fact = usable(registry.fact(Agent::Claude))?;
        assert_eq!(fact.compat, Compat::Verified, "{cases:?}");
        assert_eq!(fact.session[READ_ONLY_WORKSPACE], want, "{cases:?}");
        assert_eq!(
            fact.granted.contains(READ_ONLY_WORKSPACE),
            want == serde_json::json!(true),
            "{cases:?}"
        );
        assert!(fact.granted.contains("command_execution"), "{cases:?}");
        // The suite runs again and passes the case: the adopted manifest moves the session record.
        record_cases(
            project.path(),
            &registry,
            SuiteStatus::Pass,
            vec![case(SuiteStatus::Pass)],
        )?;
        registry.adopt(serde_json::from_slice(&std::fs::read(
            project.path().join(".hoh/compat-manifest.json"),
        )?)?)?;
        let fact = usable(registry.fact(Agent::Claude))?;
        assert_eq!(fact.session[READ_ONLY_WORKSPACE], serde_json::json!(true));
        assert!(fact.granted.contains(READ_ONLY_WORKSPACE));
    }
    Ok(())
}
