//! TEST-011-05's admission then-clauses (docs/adr/ADR-043.md decision 1, CR-049 AC-011-05): the predicate on manifests
//! of the test's own making, built through the one constructor. Product evidence, synthetic records; never live.

use super::testing::*;
use super::*;
use crate::compat::{SUITE_SET_SHA256, Suite};

fn granted(admission: &Admission, transport: Transport) -> Option<String> {
    admission
        .grant(transport)
        .granted()
        .map(|g| g.family_id.clone())
}

fn refused(admission: &Admission, transport: Transport) -> Unverified {
    match admission.grant(transport).unverified() {
        Some(unverified) => unverified.clone(),
        None => panic!("{transport:?} was admitted: {admission:?}"),
    }
}

fn with(mut cases: Vec<SuiteCase>, more: Vec<SuiteCase>) -> Vec<SuiteCase> {
    cases.extend(more);
    cases
}

fn without(cases: Vec<SuiteCase>, name: &str) -> Vec<SuiteCase> {
    let before = cases.len();
    let kept: Vec<SuiteCase> = cases.into_iter().filter(|c| c.case != name).collect();
    assert_eq!(kept.len() + 1, before, "{name} was recorded once");
    kept
}

fn set(cases: Vec<SuiteCase>, name: &str, status: SuiteStatus) -> Vec<SuiteCase> {
    let mut found = false;
    let cases = cases
        .into_iter()
        .map(|mut c| {
            if c.case == name {
                c.status = status;
                found = true;
            }
            c
        })
        .collect();
    assert!(found, "{name} was recorded");
    cases
}

#[test]
fn test_011_05_a_version_off_the_old_list_is_admitted_after_its_own_verification() {
    // Versions the old patch list never named, each verified as itself (its own identity, help, schema and this
    // build's suite set) with its transport's public group PASS: admitted for the transport's family.
    for (agent, transport, version, family, expected_rev) in [
        (
            Agent::Claude,
            Transport::StreamJson,
            "2.1.333 (Claude Code)",
            "claude-stream-json-v1",
            4,
        ),
        (Agent::Pi, Transport::Rpc, "1.6.1", "pi-rpc-v1", 3),
        (
            Agent::Codex,
            Transport::AppServer,
            "codex-cli 0.171.0",
            "codex-app-server-v1",
            3,
        ),
        // exec of the moderation-capable 0.171.0 and 0.174.0 is withdrawn (M4-T11 S2-b3 fix 1: their suites record
        // display_decision_absent FAIL); the predicate admits a record whose every exec case PASSes, as 0.166.0's do.
        (
            Agent::Codex,
            Transport::Exec,
            "codex-cli 0.166.0",
            "codex-exec-v1",
            2,
        ),
    ] {
        let probed = probed(agent, transport, version);
        let admission = admission(
            agent,
            &probed,
            with(core_cases(), group(transport, SuiteStatus::Pass)),
        );
        assert_eq!(admission.verdict(), &Compat::Verified, "{version}");
        assert_eq!(
            granted(&admission, transport).as_deref(),
            Some(family),
            "{version} {transport:?}"
        );
        let grant = admission.grant(transport);
        assert_eq!(grant.transport(), transport);
        // Mapping revision 3 for families adding context_used (DC-CTXUSE C4); codex-exec-v1 stays 2;
        // claude-stream-json-v1 is 4 since S2-b5 fix 1e mapped is_api_error_message (S2B5-LEAD-01).
        assert_eq!(
            grant.granted().map(|g| g.mapping_revision),
            Some(expected_rev)
        );
    }
}

#[test]
fn test_011_05_unverified_identities_are_never_admitted() {
    // Each variant of F that is not the current implementation verified under this build's suite set and recorded for
    // the probed transport gets no public channel, whatever its public cases say (all PASS here).
    let agent = Agent::Claude;
    let transport = Transport::StreamJson;
    let probed = probed(agent, transport, "2.1.333 (Claude Code)");
    let cases = with(core_cases(), group(transport, SuiteStatus::Pass));
    let full = recorded(&probed, cases.clone());
    let admit = |manifest: Option<CompatManifest>, probed: &AgentEntry, changed: Option<&str>| {
        Admission::of(manifest.as_ref(), agent, probed, &SUITE_SET_SHA256, changed)
    };
    // The positive control: the same record admits.
    assert!(
        granted(
            &admit(Some(manifest(agent, full.clone())), &probed, None),
            transport
        )
        .is_some()
    );
    let mut variants: Vec<(&str, Admission)> = Vec::new();
    variants.push(("no manifest", admit(None, &probed, None)));
    variants.push((
        "no entry for the agent",
        admit(Some(manifest(Agent::Pi, full.clone())), &probed, None),
    ));
    let mut probe_only = full.clone();
    probe_only.suite = Suite {
        status: SuiteStatus::NotRun,
        fixture_set_sha256: SUITE_SET_SHA256.clone(),
        run_at: None,
        cases: Some(cases.clone()),
    };
    variants.push((
        "probed only",
        admit(Some(manifest(agent, probe_only)), &probed, None),
    ));
    let mut old_suite = full.clone();
    old_suite.suite.fixture_set_sha256 = "9".repeat(64);
    variants.push((
        "an old suite set",
        admit(Some(manifest(agent, old_suite)), &probed, None),
    ));
    let mut other_hash = probed.clone();
    other_hash.implementation_sha256 = "8".repeat(64);
    variants.push((
        "the same version, another implementation hash",
        admit(Some(manifest(agent, full.clone())), &other_hash, None),
    ));
    let mut other_help = probed.clone();
    other_help.help_sha256 = "7".repeat(64);
    variants.push((
        "another help",
        admit(Some(manifest(agent, full.clone())), &other_help, None),
    ));
    variants.push((
        "files changed since the look",
        admit(
            Some(manifest(agent, full.clone())),
            &probed,
            Some("the launcher changed"),
        ),
    ));
    // A manifest recorded for another transport of the same identity (codex: exec recorded, App Server probed): the
    // core verdict does not compare transports, I(F) does.
    let codex = probed_codex_app_server();
    let mut cross = recorded(
        &codex,
        with(core_cases(), group(Transport::AppServer, SuiteStatus::Pass)),
    );
    cross.transport = Transport::Exec;
    let crossed = Admission::of(
        Some(&manifest(Agent::Codex, cross)),
        Agent::Codex,
        &codex,
        &SUITE_SET_SHA256,
        None,
    );
    assert_eq!(crossed.verdict(), &Compat::Verified);
    let why = refused(&crossed, Transport::AppServer).why;
    assert!(why.contains("transport"), "{why}");
    variants.push(("a manifest of another transport", crossed));
    // An old-list version with no verification of its own.
    let old = probed_with_version(agent, transport, "2.1.318 (Claude Code)");
    variants.push(("an old-list version, unverified", admit(None, &old, None)));
    for (name, admission) in &variants {
        let t = admission.probed();
        let unverified = refused(admission, t);
        assert!(!unverified.why.is_empty(), "{name}");
        if *name != "a manifest of another transport" {
            assert!(
                matches!(admission.verdict(), Compat::Pending(_)),
                "{name}: {:?}",
                admission.verdict()
            );
            assert_eq!(unverified.verdict, "Pending", "{name}");
        }
    }
    let old_set = refused(&variants[3].1, transport);
    assert_eq!(old_set.recorded_suite_set, Some("9".repeat(64)));
}

fn probed_codex_app_server() -> AgentEntry {
    probed(Agent::Codex, Transport::AppServer, "codex-cli 0.171.0")
}

fn probed_with_version(agent: Agent, transport: Transport, version: &str) -> AgentEntry {
    probed(agent, transport, version)
}

#[test]
fn test_011_05_exec_main_branch_needs_its_own_group() {
    // An exec entry (main branch): exec's own public group PASS admits exec; without it (an App Server group recorded
    // instead, or one exec case short of PASS) exec is unsupported; and an exec entry never admits the App Server. The
    // record is the test's own (a suite records display_decision_absent PASS only from an App Server schema of the
    // implementation, M4-T11 S2-b3 fix 1); 0.171.0's exec is withdrawn, so the version shown is 0.166.0.
    let codex = probed(Agent::Codex, Transport::Exec, "codex-cli 0.166.0");
    let own = admission(
        Agent::Codex,
        &codex,
        with(core_cases(), group(Transport::Exec, SuiteStatus::Pass)),
    );
    assert_eq!(
        granted(&own, Transport::Exec).as_deref(),
        Some("codex-exec-v1")
    );
    let other = admission(
        Agent::Codex,
        &codex,
        with(core_cases(), group(Transport::AppServer, SuiteStatus::Pass)),
    );
    let unverified = refused(&other, Transport::Exec);
    assert_eq!(unverified.group, Some(SuiteStatus::NotRun));
    let short = admission(
        Agent::Codex,
        &codex,
        with(
            core_cases(),
            set(
                group(Transport::Exec, SuiteStatus::Pass),
                "public_stream/exec/codex-exec-v1/tool_end",
                SuiteStatus::NotRun,
            ),
        ),
    );
    assert_eq!(refused(&short, Transport::Exec).not_run, ["tool_end"]);
    let both = admission(
        Agent::Codex,
        &codex,
        with(
            with(core_cases(), group(Transport::Exec, SuiteStatus::Pass)),
            group(Transport::AppServer, SuiteStatus::Pass),
        ),
    );
    refused(&both, Transport::AppServer);
}

#[test]
fn test_011_05_exec_supplementary_branch_needs_its_own_core_and_public_groups() {
    // An App Server entry, a turn on exec (supplementary branch): exec's own public group and the supplemental core
    // group (request conformance and six replays) all PASS admit exec; one supplemental case missing, FAIL or twice, or
    // exec's group short of PASS, leaves exec unsupported, the App Server still admitted. Shown as 0.166.0, whose exec
    // stays admitted (0.171.0's is withdrawn, M4-T11 S2-b3 fix 1).
    let codex = probed(Agent::Codex, Transport::AppServer, "codex-cli 0.166.0");
    let full = || {
        let mut cases = with(core_cases(), group(Transport::AppServer, SuiteStatus::Pass));
        cases.extend(group(Transport::Exec, SuiteStatus::Pass));
        cases.extend(supplemental_group(SuiteStatus::Pass));
        cases
    };
    let admitted = admission(Agent::Codex, &codex, full());
    assert_eq!(
        granted(&admitted, Transport::Exec).as_deref(),
        Some("codex-exec-v1")
    );
    assert_eq!(
        granted(&admitted, Transport::AppServer).as_deref(),
        Some("codex-app-server-v1")
    );
    let replay_tool = replay_case("tool");
    let mut twice = full();
    twice.push(SuiteCase {
        case: replay_tool.clone(),
        status: SuiteStatus::Pass,
    });
    for (name, cases, missing, failed) in [
        (
            "no request conformance",
            without(full(), REQUEST_CONFORMANCE),
            vec![REQUEST_CONFORMANCE.to_owned()],
            vec![],
        ),
        (
            "a replay FAIL",
            set(full(), &replay_tool, SuiteStatus::Fail),
            vec![],
            vec![replay_tool.clone()],
        ),
        ("a replay twice", twice, vec![], vec![]),
        (
            "exec's group short",
            set(
                full(),
                "public_stream/exec/codex-exec-v1/message",
                SuiteStatus::Fail,
            ),
            vec![],
            vec!["message".to_owned()],
        ),
    ] {
        let admission = admission(Agent::Codex, &codex, cases);
        let unverified = refused(&admission, Transport::Exec);
        assert_eq!(unverified.missing, missing, "{name}");
        assert_eq!(unverified.failed, failed, "{name}");
        assert!(
            granted(&admission, Transport::AppServer).is_some(),
            "{name}: the App Server keeps its own admission"
        );
        assert_eq!(admission.verdict(), &Compat::Verified, "{name}");
    }
}

#[test]
fn test_011_05_an_app_server_pass_never_admits_exec() {
    // The App Server's public group PASS (and the supplemental core group PASS) with no exec group of its own: exec
    // stays unsupported. No other agent's turn is admitted on a transport that is not its probed one.
    let codex = probed_codex_app_server();
    let mut cases = with(core_cases(), group(Transport::AppServer, SuiteStatus::Pass));
    cases.extend(supplemental_group(SuiteStatus::Pass));
    let app_only = admission(Agent::Codex, &codex, cases);
    assert!(granted(&app_only, Transport::AppServer).is_some());
    let unverified = refused(&app_only, Transport::Exec);
    assert_eq!(unverified.transport, "exec");
    assert_eq!(unverified.group, Some(SuiteStatus::NotRun));
    let claude = admitted(Transport::StreamJson);
    for transport in [Transport::AppServer, Transport::Exec, Transport::Rpc] {
        refused(&claude, transport);
    }
}

#[test]
fn test_011_05_a_group_short_of_pass_keeps_the_agent_verified_and_the_channel_unsupported() {
    // Core Verified with the transport's group FAIL, NOT_RUN, a case missing, only the sentinel, two families or a case
    // twice: the verdict stays Verified (the agent runs), only the channel is unsupported.
    let agent = Agent::Pi;
    let transport = Transport::Rpc;
    let pi = probed(agent, transport, "1.6.1");
    let base = || group(transport, SuiteStatus::Pass);
    let usage = "public_stream/rpc/pi-rpc-v1/usage";
    let mut twice = base();
    twice.push(SuiteCase {
        case: usage.to_owned(),
        status: SuiteStatus::Pass,
    });
    let mut two_families = base();
    two_families.push(SuiteCase {
        case: "public_stream/rpc/pi-rpc-v2/family_selection".to_owned(),
        status: SuiteStatus::Pass,
    });
    let sentinel = vec![SuiteCase {
        case: public::case_name(transport, public::SENTINEL, public::FAMILY_SELECTION),
        status: SuiteStatus::NotRun,
    }];
    for (name, public_cases, status) in [
        (
            "a FAIL",
            set(base(), usage, SuiteStatus::Fail),
            SuiteStatus::Fail,
        ),
        (
            "a NOT_RUN",
            set(base(), usage, SuiteStatus::NotRun),
            SuiteStatus::NotRun,
        ),
        (
            "a case missing",
            without(base(), usage),
            SuiteStatus::NotRun,
        ),
        ("only the sentinel", sentinel, SuiteStatus::NotRun),
        ("two families", two_families, SuiteStatus::NotRun),
        ("a case twice", twice, SuiteStatus::NotRun),
    ] {
        let admission = admission(agent, &pi, with(core_cases(), public_cases));
        assert_eq!(admission.verdict(), &Compat::Verified, "{name}");
        let unverified = refused(&admission, transport);
        assert_eq!(unverified.verdict, "Verified", "{name}");
        assert_eq!(unverified.group, Some(status), "{name}");
    }
}

#[test]
fn test_011_05_the_unverified_diagnostic_names_version_transport_hashes_and_cases() {
    // decision 5: the version line, the transport, the family candidate, the implementation and suite set hashes, the
    // core verdict and the NOT_RUN case, in the diagnostic's text.
    let codex = probed_codex_app_server();
    let cases = with(
        core_cases(),
        set(
            group(Transport::AppServer, SuiteStatus::Pass),
            "public_stream/app-server/codex-app-server-v1/schema_closed",
            SuiteStatus::NotRun,
        ),
    );
    let unverified = refused(
        &admission(Agent::Codex, &codex, cases),
        Transport::AppServer,
    );
    assert_eq!(unverified.not_run, ["schema_closed"]);
    assert_eq!(unverified.families, ["codex-app-server-v1"]);
    let text = unverified.text();
    for needle in [
        "codex-cli 0.171.0",
        "app-server",
        "codex-app-server-v1",
        &"2".repeat(64),
        SUITE_SET_SHA256.as_str(),
        "Verified",
        "NOT_RUN",
        "schema_closed",
    ] {
        assert!(text.contains(needle), "{needle} missing from {text}");
    }
    // A pending one says pending and why; its family candidate is the transport's active family.
    let pending = refused(&unverified_admission(), Transport::StreamJson);
    let text = pending.text();
    assert!(text.contains("Pending"), "{text}");
    assert!(text.contains("there is no compat manifest"), "{text}");
    assert_eq!(pending.families, ["claude-stream-json-v1"]);
    for keyword in ["authorization:", "bearer ", "secret", "token="] {
        assert!(!text.to_ascii_lowercase().contains(keyword), "{text}");
    }
}

fn unverified_admission() -> Admission {
    unverified(Transport::StreamJson)
}

#[test]
fn test_011_05_supplemental_group_summary_from_its_recorded_cases() {
    // The supplemental group from {case, status} alone: all seven once PASS; missing, FAIL, twice or an unknown case
    // name are not.
    assert_eq!(
        supplemental(&supplemental_group(SuiteStatus::Pass)).status,
        SuiteStatus::Pass
    );
    assert_eq!(supplemental(&[]).status, SuiteStatus::NotRun);
    assert_eq!(
        supplemental(&set(
            supplemental_group(SuiteStatus::Pass),
            REQUEST_CONFORMANCE,
            SuiteStatus::Fail
        ))
        .status,
        SuiteStatus::Fail
    );
    let mut unknown = supplemental_group(SuiteStatus::Pass);
    unknown.push(SuiteCase {
        case: format!("{SUPPLEMENTAL}replay/streaming"),
        status: SuiteStatus::Pass,
    });
    assert_eq!(supplemental(&unknown).status, SuiteStatus::NotRun);
    assert_eq!(supplemental_cases().len(), 7);
}

#[test]
fn test_011_05_the_diagnostic_lists_every_recorded_family_candidate_never_the_sentinel() {
    // T11S1D-101 (docs/adr/ADR-043.md decisions 1 and 3): `_unselected` is a reserved sentinel, never a family, so a
    // record naming only it has no family candidate (none); a record naming several families lists each of them, sorted
    // and once, not the first; the sentinel beside a family lists the family alone. The diagnostic's payload and its
    // text say the same.
    let codex = probed_codex_app_server();
    let transport = Transport::AppServer;
    let sentinel = SuiteCase {
        case: public::case_name(transport, public::SENTINEL, public::FAMILY_SELECTION),
        status: SuiteStatus::NotRun,
    };
    let named = |family: &str, case: &str| SuiteCase {
        case: public::case_name(transport, family, case),
        status: SuiteStatus::Pass,
    };
    let two = vec![
        named("codex-app-server-v2", public::FAMILY_SELECTION),
        named("codex-app-server-v1", public::FAMILY_SELECTION),
        named("codex-app-server-v2", "message"),
    ];
    let beside = vec![
        sentinel.clone(),
        named("codex-app-server-v1", public::FAMILY_SELECTION),
    ];
    for (name, public_cases, want) in [
        ("only the sentinel", vec![sentinel.clone()], vec![]),
        (
            "two families",
            two,
            vec!["codex-app-server-v1", "codex-app-server-v2"],
        ),
        (
            "the sentinel and a family",
            beside,
            vec!["codex-app-server-v1"],
        ),
    ] {
        let admission = admission(Agent::Codex, &codex, with(core_cases(), public_cases));
        assert_eq!(admission.verdict(), &Compat::Verified, "{name}");
        let unverified = refused(&admission, transport);
        let payload = serde_json::to_value(&unverified).expect("the diagnostic's payload");
        assert_eq!(
            payload["families"],
            serde_json::json!(want),
            "{name}: {payload}"
        );
        let text = unverified.text();
        let shown = match want.is_empty() {
            true => "族候选 （无）；".to_owned(),
            false => format!("族候选 {}；", want.join(", ")),
        };
        assert!(text.contains(&shown), "{name}: {shown} missing from {text}");
        assert!(
            !payload.to_string().contains(public::SENTINEL),
            "{name}: the sentinel is named as a family candidate: {payload}"
        );
    }
}

#[test]
fn test_011_05_a_supplemental_not_run_never_admits_exec() {
    // T11S1D-103: a supplemental case recorded NOT_RUN (the request conformance when `exec resume --help` timed out, a
    // replay that could not be bound, or all seven) is no PASS: the supplemental group is NOT_RUN, exec stays
    // unsupported with those cases listed NOT_RUN, and the App Server keeps its own admission.
    let codex = probed_codex_app_server();
    let full = |supplemental: SuiteStatus| {
        let mut cases = with(core_cases(), group(Transport::AppServer, SuiteStatus::Pass));
        cases.extend(group(Transport::Exec, SuiteStatus::Pass));
        cases.extend(supplemental_group(supplemental));
        cases
    };
    let replay_cancel = replay_case("cancel");
    for (name, cases, not_run) in [
        (
            "the request conformance NOT_RUN",
            set(
                full(SuiteStatus::Pass),
                REQUEST_CONFORMANCE,
                SuiteStatus::NotRun,
            ),
            vec![REQUEST_CONFORMANCE.to_owned()],
        ),
        (
            "a replay NOT_RUN",
            set(full(SuiteStatus::Pass), &replay_cancel, SuiteStatus::NotRun),
            vec![replay_cancel.clone()],
        ),
        (
            "all seven NOT_RUN",
            full(SuiteStatus::NotRun),
            supplemental_cases(),
        ),
    ] {
        assert_eq!(supplemental(&cases).status, SuiteStatus::NotRun, "{name}");
        let admission = admission(Agent::Codex, &codex, cases);
        let unverified = refused(&admission, Transport::Exec);
        assert_eq!(unverified.not_run, not_run, "{name}");
        assert!(
            unverified.failed.is_empty() && unverified.missing.is_empty(),
            "{name}"
        );
        assert!(
            granted(&admission, Transport::AppServer).is_some(),
            "{name}: the App Server keeps its own admission"
        );
    }
}

#[test]
fn test_011_05_s2b3_fix1_an_exec_record_short_of_the_display_case_is_unsupported_with_its_reason() {
    // M4-T11 S2-b3 fix 1 (the lead's exec withdrawal): exec's group records display_decision_absent FAIL when the
    // implementation makes a final-answer display decision exec drops (0.171.0 and 0.174.0: agentMessage.moderation),
    // NOT_RUN when no App Server schema shows whether it makes one. Either way exec is unsupported on both branches, the
    // diagnosis names the case and the reason, and an App Server entry keeps its own admission.
    let display = "public_stream/exec/codex-exec-v1/display_decision_absent";
    for (version, status, reason) in [
        (
            "codex-cli 0.171.0",
            SuiteStatus::Fail,
            "drops the final-answer display decision",
        ),
        (
            "codex-cli 0.174.0",
            SuiteStatus::Fail,
            "drops the final-answer display decision",
        ),
        ("codex-cli 0.166.0", SuiteStatus::NotRun, "not proven"),
    ] {
        let exec = || set(group(Transport::Exec, SuiteStatus::Pass), display, status);
        let mut cases = with(core_cases(), group(Transport::AppServer, SuiteStatus::Pass));
        cases.extend(exec());
        cases.extend(supplemental_group(SuiteStatus::Pass));
        let supplementary = admission(
            Agent::Codex,
            &probed(Agent::Codex, Transport::AppServer, version),
            cases,
        );
        assert!(
            granted(&supplementary, Transport::AppServer).is_some(),
            "{version}"
        );
        let main = admission(
            Agent::Codex,
            &probed(Agent::Codex, Transport::Exec, version),
            with(core_cases(), exec()),
        );
        for admission in [supplementary, main] {
            let unverified = refused(&admission, Transport::Exec);
            let listed = match status {
                SuiteStatus::Fail => &unverified.failed,
                _ => &unverified.not_run,
            };
            assert_eq!(listed, &["display_decision_absent"], "{version}");
            assert!(
                unverified.why.contains(reason),
                "{version}: {}",
                unverified.why
            );
            let text = unverified.text();
            for needle in [version, "exec", "display_decision_absent", reason] {
                assert!(text.contains(needle), "{needle} missing from {text}");
            }
        }
    }
}

/// The exec public group's display case (the one family of this build that requires it: `codex-exec-v1`).
const DISPLAY_CASE: &str = "public_stream/exec/codex-exec-v1/display_decision_absent";

/// Whether `admission` proves display decision absence for `transport`, asked of the admission and of its public
/// channels (every mode of the channel reads the same start-time admission).
fn absence(admission: &Admission, transport: Transport) -> (bool, bool) {
    use crate::public_stream::{Mode, channel};
    let mode = match transport {
        Transport::StreamJson => Mode::Claude,
        Transport::AppServer => Mode::CodexAppServer,
        Transport::Exec => Mode::CodexExec,
        Transport::Rpc => Mode::Pi,
    };
    let (publisher, _receiver) = channel(Mode::CodexAppServer, admission);
    let (own, _own_receiver) = channel(mode, admission);
    assert_eq!(
        publisher.display_decision_absent(mode),
        own.display_decision_absent(mode),
        "{transport:?}: the channel's mode does not decide"
    );
    (
        admission.display_decision_absent(transport),
        own.display_decision_absent(mode),
    )
}

/// A codex App Server record (0.166.0) with every core, App Server, exec and supplemental case PASS.
fn codex_full() -> Vec<SuiteCase> {
    let mut cases = with(core_cases(), group(Transport::AppServer, SuiteStatus::Pass));
    cases.extend(group(Transport::Exec, SuiteStatus::Pass));
    cases.extend(supplemental_group(SuiteStatus::Pass));
    cases
}

#[test]
fn test_011_05_s2bp_fix3_r550_display_decision_absent_is_proven_only_by_its_own_verified_exec_case()
{
    // S2BP-R-550 (review B3, mutants M5-M8): Admission::display_decision_absent and Publisher::display_decision_absent
    // (S2BP-R-302: a codex exec turn's final text is its own only when they prove it) answer yes only for exec of a
    // verified codex record whose exec group names codex-exec-v1 and records its display_decision_absent PASS once;
    // NOT_RUN (M5), a missing case (M6), a case of another transport, family or the sentinel, a duplicate or an unknown
    // case (M7), a transport whose family does not require the case (M8), and an unverified, expired or changed
    // record all answer no. Synthetic records; never live.
    let app = probed(Agent::Codex, Transport::AppServer, "codex-cli 0.166.0");
    let exec = probed(Agent::Codex, Transport::Exec, "codex-cli 0.166.0");
    let exec_main = || with(core_cases(), group(Transport::Exec, SuiteStatus::Pass));
    let others = [Transport::AppServer, Transport::StreamJson, Transport::Rpc];
    // The positive controls: an App Server entry (exec its supplementary branch) and an exec entry (its main branch).
    for (label, admission) in [
        (
            "an App Server entry",
            admission(Agent::Codex, &app, codex_full()),
        ),
        ("an exec entry", admission(Agent::Codex, &exec, exec_main())),
    ] {
        assert_eq!(
            absence(&admission, Transport::Exec),
            (true, true),
            "{label}"
        );
        // No other transport's family requires the case (M8: a family that does not require it proves nothing).
        for transport in others {
            assert_eq!(
                absence(&admission, transport),
                (false, false),
                "{label} on {transport:?}"
            );
        }
    }
    let sentinel = SuiteCase {
        case: public::case_name(Transport::Exec, public::SENTINEL, public::FAMILY_SELECTION),
        status: SuiteStatus::NotRun,
    };
    let pass = |case: &str| SuiteCase {
        case: case.to_owned(),
        status: SuiteStatus::Pass,
    };
    let app_only = || {
        let mut cases = with(core_cases(), group(Transport::AppServer, SuiteStatus::Pass));
        cases.extend(supplemental_group(SuiteStatus::Pass));
        cases
    };
    let of = |manifest: Option<CompatManifest>, probed: &AgentEntry, changed: Option<&str>| {
        Admission::of(
            manifest.as_ref(),
            Agent::Codex,
            probed,
            &SUITE_SET_SHA256,
            changed,
        )
    };
    let mut negatives: Vec<(&str, Admission)> = vec![
        (
            "NOT_RUN (M5)",
            admission(
                Agent::Codex,
                &app,
                set(codex_full(), DISPLAY_CASE, SuiteStatus::NotRun),
            ),
        ),
        (
            "NOT_RUN on an exec entry (M5)",
            admission(
                Agent::Codex,
                &exec,
                set(exec_main(), DISPLAY_CASE, SuiteStatus::NotRun),
            ),
        ),
        (
            "FAIL",
            admission(
                Agent::Codex,
                &app,
                set(codex_full(), DISPLAY_CASE, SuiteStatus::Fail),
            ),
        ),
        (
            "missing (M6)",
            admission(Agent::Codex, &app, without(codex_full(), DISPLAY_CASE)),
        ),
        (
            "missing on an exec entry (M6)",
            admission(Agent::Codex, &exec, without(exec_main(), DISPLAY_CASE)),
        ),
        (
            "an empty exec group",
            admission(Agent::Codex, &app, app_only()),
        ),
        (
            "only the sentinel",
            admission(Agent::Codex, &app, with(app_only(), vec![sentinel.clone()])),
        ),
        (
            "the sentinel beside a PASS display case (M7)",
            admission(Agent::Codex, &app, with(codex_full(), vec![sentinel])),
        ),
        (
            "the display case twice (M7)",
            admission(
                Agent::Codex,
                &app,
                with(codex_full(), vec![pass(DISPLAY_CASE)]),
            ),
        ),
        (
            "the display case PASS and FAIL",
            admission(
                Agent::Codex,
                &app,
                with(
                    codex_full(),
                    vec![SuiteCase {
                        case: DISPLAY_CASE.to_owned(),
                        status: SuiteStatus::Fail,
                    }],
                ),
            ),
        ),
        (
            "an unknown exec case (M7)",
            admission(
                Agent::Codex,
                &app,
                with(
                    codex_full(),
                    vec![pass("public_stream/exec/codex-exec-v1/extra_case")],
                ),
            ),
        ),
        (
            "the case under another family (M7)",
            admission(
                Agent::Codex,
                &app,
                with(
                    app_only(),
                    vec![pass(
                        "public_stream/exec/codex-app-server-v1/display_decision_absent",
                    )],
                ),
            ),
        ),
        (
            "the case under another transport (M7)",
            admission(
                Agent::Codex,
                &app,
                with(
                    app_only(),
                    vec![pass(
                        "public_stream/app-server/codex-exec-v1/display_decision_absent",
                    )],
                ),
            ),
        ),
        ("no manifest (unverified)", of(None, &app, None)),
        (
            "files changed since the look",
            of(
                Some(manifest(Agent::Codex, recorded(&app, codex_full()))),
                &app,
                Some("the launcher changed"),
            ),
        ),
    ];
    let mut expired = recorded(&app, codex_full());
    expired.suite.fixture_set_sha256 = "9".repeat(64);
    negatives.push((
        "an old suite set (expired)",
        of(Some(manifest(Agent::Codex, expired)), &app, None),
    ));
    let mut probe_only = recorded(&app, codex_full());
    probe_only.suite = Suite {
        status: SuiteStatus::NotRun,
        fixture_set_sha256: SUITE_SET_SHA256.clone(),
        run_at: None,
        cases: Some(codex_full()),
    };
    negatives.push((
        "probed only (unverified)",
        of(Some(manifest(Agent::Codex, probe_only)), &app, None),
    ));
    let mut crossed = recorded(&app, codex_full());
    crossed.transport = Transport::Exec;
    negatives.push((
        "a record of another transport",
        of(Some(manifest(Agent::Codex, crossed)), &app, None),
    ));
    for (agent, transport) in [
        (Agent::Claude, Transport::StreamJson),
        (Agent::Pi, Transport::Rpc),
    ] {
        let (_, version) = reference(transport);
        negatives.push((
            if agent == Agent::Claude {
                "a verified Claude record (M8)"
            } else {
                "a verified Pi record (M8)"
            },
            admission(
                agent,
                &probed(agent, transport, version),
                with(core_cases(), group(transport, SuiteStatus::Pass)),
            ),
        ));
    }
    for (label, admission) in &negatives {
        for transport in [
            Transport::Exec,
            Transport::AppServer,
            Transport::StreamJson,
            Transport::Rpc,
        ] {
            assert_eq!(
                absence(admission, transport),
                (false, false),
                "{label} on {transport:?}"
            );
        }
    }
}

#[test]
fn test_011_05_s2bp_fix3_r551_display_decision_absent_needs_a_branch_of_the_record_and_its_family_selection()
 {
    // S2BP-R-551 (review B3, probe B3-P2 EDGE_A, EDGE_B1-B3): display decision absence is proven only for a transport a
    // turn of the admission can run on, as Admission::grant decides it (its main branch, or exec beside a codex App
    // Server entry), and only when the exec group's family_selection is neither FAIL, NOT_RUN nor missing.
    let claude = probed(
        Agent::Claude,
        Transport::StreamJson,
        "2.1.333 (Claude Code)",
    );
    let pi = probed(Agent::Pi, Transport::Rpc, "1.6.1");
    let app = probed(Agent::Codex, Transport::AppServer, "codex-cli 0.166.0");
    let exec_group = || group(Transport::Exec, SuiteStatus::Pass);
    let selection = "public_stream/exec/codex-exec-v1/family_selection";
    let edges: Vec<(&str, Admission)> = vec![
        (
            "EDGE_A: a verified Claude record with a stray exec display case PASS",
            admission(
                Agent::Claude,
                &claude,
                with(
                    with(
                        core_cases(),
                        group(Transport::StreamJson, SuiteStatus::Pass),
                    ),
                    vec![SuiteCase {
                        case: DISPLAY_CASE.to_owned(),
                        status: SuiteStatus::Pass,
                    }],
                ),
            ),
        ),
        (
            "EDGE_A': a verified Claude record with a whole exec group PASS",
            admission(
                Agent::Claude,
                &claude,
                with(
                    with(
                        core_cases(),
                        group(Transport::StreamJson, SuiteStatus::Pass),
                    ),
                    exec_group(),
                ),
            ),
        ),
        (
            "EDGE_A'': a verified Pi record with a whole exec group PASS",
            admission(
                Agent::Pi,
                &pi,
                with(
                    with(core_cases(), group(Transport::Rpc, SuiteStatus::Pass)),
                    exec_group(),
                ),
            ),
        ),
        (
            "EDGE_B1: only the display case PASS (family_selection missing)",
            admission(
                Agent::Codex,
                &app,
                with(
                    with(core_cases(), group(Transport::AppServer, SuiteStatus::Pass)),
                    vec![SuiteCase {
                        case: DISPLAY_CASE.to_owned(),
                        status: SuiteStatus::Pass,
                    }],
                ),
            ),
        ),
        (
            "EDGE_B2: family_selection FAIL",
            admission(
                Agent::Codex,
                &app,
                set(codex_full(), selection, SuiteStatus::Fail),
            ),
        ),
        (
            "EDGE_B3: family_selection NOT_RUN",
            admission(
                Agent::Codex,
                &app,
                set(codex_full(), selection, SuiteStatus::NotRun),
            ),
        ),
    ];
    for (label, admission) in &edges {
        assert_eq!(
            absence(admission, Transport::Exec),
            (false, false),
            "{label}"
        );
    }
    // The same shape on a legal branch still proves it (the positive control of EDGE_A).
    assert_eq!(
        absence(
            &admission(Agent::Codex, &app, codex_full()),
            Transport::Exec
        ),
        (true, true)
    );
}
