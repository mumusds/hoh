//! The compat suite against docs/adr/ADR-030.md decision 10 ("PASS 取决于被测二进制", M2T15D-02, -50, -52) and the test
//! plan's "兼容套件" entries: the recorded versions pass (positive controls), and each counter-example changes one fact
//! of the tested binary that the probe alone does not see (the owner's request), or leaves the suite unable to decide.
//! The tested binaries are fake CLIs serving the recorded helps and schema export (tests/fixtures/protocol), changed
//! where a counter-example says.

use super::*;
use crate::compat::{CompatManifest, admission, verdict};
use hoh_core::staffing::Compat;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

type R = Result<(), Box<dyn std::error::Error>>;

fn protocol() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/protocol")
}

fn recorded(rel: &str) -> String {
    std::fs::read_to_string(protocol().join(rel)).unwrap_or_else(|e| panic!("{rel}: {e}"))
}

/// `text` with `from` replaced by `to`; `from` must be there, so a counter-example never silently equals the original.
fn changed(text: &str, from: &str, to: &str) -> String {
    assert!(text.contains(from), "the recorded text has no {from:?}");
    text.replacen(from, to, 1)
}

/// A PATH sandbox of fake CLIs and the files they serve.
struct Bin {
    tmp: tempfile::TempDir,
}

impl Bin {
    fn new() -> Result<Bin, Box<dyn std::error::Error>> {
        let tmp = tempfile::tempdir()?;
        std::fs::create_dir(tmp.path().join("bin"))?;
        Ok(Bin { tmp })
    }

    /// A file of the sandbox's own, outside its PATH.
    fn file(&self, name: &str, text: &str) -> Result<PathBuf, Box<dyn std::error::Error>> {
        let path = self.tmp.path().join(name);
        std::fs::write(&path, text)?;
        Ok(path)
    }

    fn script(&self, name: &str, script: &str) -> R {
        let path = self.tmp.path().join("bin").join(name);
        std::fs::write(&path, script)?;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755))?;
        Ok(())
    }

    fn env(&self) -> ProbeEnv {
        ProbeEnv {
            path: format!("{}:/usr/bin:/bin", self.tmp.path().join("bin").display()).into(),
            fixture_root: None,
            timeout: Duration::from_secs(30),
            log: None,
            deadline: None,
            cancel: None,
            spawner: hoh_core::spawn::Direct::shared(),
        }
    }

    /// A copy of the recorded 0.166.0 schema export, `edit` applied to it.
    fn export(&self, edit: impl FnOnce(&Path)) -> Result<PathBuf, Box<dyn std::error::Error>> {
        let to = self.tmp.path().join("export");
        let status = std::process::Command::new("cp")
            .arg("-R")
            .arg(protocol().join("codex/0.166.0/app-server-schema"))
            .arg(&to)
            .status()?;
        assert!(status.success());
        edit(&to);
        Ok(to)
    }

    /// The recorded codex 0.166.0, its App Server's schema export served from `export`.
    fn codex(&self, export: &Path) -> R {
        let f = protocol().join("codex/0.166.0");
        self.script(
            "codex",
            &format!(
                "#!/bin/sh\ncase \"$1\" in\n --version) echo 'codex-cli 0.166.0';;\n --help) cat '{f}/help.txt';;\n \
                 exec) [ \"$2\" = --help ] && cat '{f}/help-exec.txt';;\n \
                 app-server) case \"$2\" in\n  --help) cat '{f}/help-app-server.txt';;\n  \
                 generate-json-schema) [ \"$3\" = --out ] && mkdir -p \"$4\" && cp -R '{export}/.' \"$4/\";;\n  \
                 *) exit 2;;\n esac;;\n *) echo \"unknown command $1\" >&2; exit 2;;\nesac\n",
                f = f.display(),
                export = export.display()
            ),
        )
    }

    /// [`Bin::codex`] answering `exec resume --help` with `resume_help` (the recorded [`recorded_resume_help`], or an
    /// edit of it), so exec's supplemental request conformance can hold.
    fn codex_with_exec_resume(&self, export: &Path, resume_help: &Path) -> R {
        let f = protocol().join("codex/0.166.0");
        self.script(
            "codex",
            &format!(
                "#!/bin/sh\ncase \"$1\" in\n --version) echo 'codex-cli 0.166.0';;\n --help) cat '{f}/help.txt';;\n \
                 exec) case \"$2\" in\n  --help) cat '{f}/help-exec.txt';;\n  \
                 resume) [ \"$3\" = --help ] && cat '{resume}';;\n  *) exit 2;;\n esac;;\n \
                 app-server) case \"$2\" in\n  --help) cat '{f}/help-app-server.txt';;\n  \
                 generate-json-schema) [ \"$3\" = --out ] && mkdir -p \"$4\" && cp -R '{export}/.' \"$4/\";;\n  \
                 *) exit 2;;\n esac;;\n *) echo \"unknown command $1\" >&2; exit 2;;\nesac\n",
                f = f.display(),
                resume = resume_help.display(),
                export = export.display()
            ),
        )
    }

    /// The recorded codex 0.166.0 whose `--help` lists no app-server, so exec is its transport. Its `exec resume
    /// --help` is the recorded [`recorded_resume_help`] (0.166.0 has none recorded).
    fn codex_exec(&self) -> R {
        let f = protocol().join("codex/0.166.0");
        self.script(
            "codex",
            &format!(
                "#!/bin/sh\ncase \"$1\" in\n --version) echo 'codex-cli 0.166.0';;\n \
                 --help) grep -v '^  app-server ' '{f}/help.txt';;\n \
                 exec) case \"$2\" in\n  --help) cat '{f}/help-exec.txt';;\n  \
                 resume) [ \"$3\" = --help ] && cat '{resume}';;\n  *) exit 2;;\n esac;;\n \
                 *) echo \"unknown command $1\" >&2; exit 2;;\nesac\n",
                f = f.display(),
                resume = recorded_resume_help().display()
            ),
        )
    }

    /// A claude 2.1.318 whose `--help` is `help`.
    fn claude(&self, help: &str) -> R {
        let help = self.file("claude-help.txt", help)?;
        self.script(
            "claude",
            &format!(
                "#!/bin/sh\ncase \"$1\" in\n --version) echo '2.1.318 (Claude Code)';;\n --help) cat '{}';;\n \
                 *) exit 2;;\nesac\n",
                help.display()
            ),
        )
    }

    /// A pi 1.5.0 whose `--help` is `help`.
    fn pi(&self, help: &str) -> R {
        let help = self.file("pi-help.txt", help)?;
        self.script(
            "pi",
            &format!(
                "#!/bin/sh\ncase \"$1\" in\n --version) echo '1.5.0';;\n --help) cat '{}';;\n *) exit 2;;\nesac\n",
                help.display()
            ),
        )
    }

    /// The registry's look at `agent` (a probe) and the suite run on what it found.
    fn suite(
        &self,
        agent: Agent,
    ) -> Result<(AgentEntry, Result<SuiteResult, Discarded>), Box<dyn std::error::Error>> {
        let looked = probe::probe(agent, &self.env())?;
        let ran = run(agent, &looked, &self.env(), &ProbeStop::default());
        Ok((looked, ran))
    }
}

/// The `codex exec resume --help` the fakes answer with: recorded from the agent snapshot's codex 0.174.0 copy in the
/// E-probe environment (ADR-045 S2-b, `tools/agent_snapshot.py probe`; provenance beside it), in the role the synthetic
/// minimal help had (T11S1D-106, S1-d Q2).
fn recorded_resume_help() -> PathBuf {
    protocol().join("_snapshot-probes/codex/0.174.0/exec-resume-help.txt")
}

/// `file` of an export, edited as JSON.
fn edit_json(export: &Path, file: &str, edit: impl FnOnce(&mut Value)) {
    let path = export.join(file);
    let mut value: Value =
        serde_json::from_slice(&std::fs::read(&path).expect("the file")).expect("JSON");
    edit(&mut value);
    std::fs::write(&path, serde_json::to_vec(&value).expect("JSON")).expect("write");
}

/// The cases a run gives, in order.
fn names(result: &SuiteResult) -> Vec<&str> {
    result.cases.iter().map(|c| c.case.as_str()).collect()
}

fn the_cases() -> Vec<&'static str> {
    std::iter::once(PROBE_CASE)
        .chain(fixtures::CASES)
        .chain([LIVE_CASE, READ_ONLY_CASE])
        .collect()
}

/// The public cases decision 2's table requires of `transport`'s family, in the family table's order, by name.
fn public_cases(transport: Transport) -> Vec<String> {
    let (family, extra): (&str, &[&str]) = match transport {
        Transport::StreamJson => (
            "claude-stream-json-v1",
            &["delta_absent", "wait_absent", "reviewed_keys"],
        ),
        Transport::AppServer => (
            "codex-app-server-v1",
            &["delta", "wait_absent", "schema_closed", "reviewed_keys"],
        ),
        Transport::Exec => (
            "codex-exec-v1",
            &[
                "delta_absent",
                "wait_absent",
                "reviewed_keys",
                "display_decision_absent",
            ],
        ),
        Transport::Rpc => ("pi-rpc-v1", &["delta", "wait_absent", "reviewed_keys"]),
    };
    [
        "family_selection",
        "message",
        "tool_start",
        "tool_end",
        "error",
        "usage",
        "compaction",
        "retry",
        "malformed",
        "unknown",
        "interrupted",
    ]
    .iter()
    .chain(extra)
    .map(|case| public::case_name(transport, family, case))
    .collect()
}

/// The App Server cases `codex-app-server-v2` requires (CR-054: codex-app-server-v1's and the final-answer hold's), by
/// name, in the family table's order.
fn held_app_server_cases() -> Vec<String> {
    let v1 = public_cases(Transport::AppServer);
    v1.iter()
        .map(|c| c.replace("/codex-app-server-v1/", "/codex-app-server-v2/"))
        .chain(
            [
                "hold_show",
                "hold_hide",
                "hold_block",
                "hold_restricted",
                "hold_unfinished",
                "hold_streamed_restricted",
                "tool_output_reread",
                "tool_output_reread_second_member",
                "tool_output_reread_duplicate_key",
                "tool_output_reread_refused",
                "tool_output_reread_changed_copy",
            ]
            .iter()
            .map(|case| public::case_name(Transport::AppServer, "codex-app-server-v2", case)),
        )
        .collect()
}

/// Every case a run of an App Server entry selecting `codex-app-server-v2` records, in order.
fn every_held_case() -> Vec<String> {
    let mut cases: Vec<String> = the_cases().into_iter().map(str::to_owned).collect();
    cases.extend(held_app_server_cases());
    cases.extend(public_cases(Transport::Exec));
    cases.extend(admission::supplemental_cases());
    cases
}

/// Every case a run of `transport` records, in order: the core cases, live, read_only, then the public groups (the
/// transport's own, and for an App Server entry exec's too).
fn every_case(transport: Transport) -> Vec<String> {
    let mut cases: Vec<String> = the_cases().into_iter().map(str::to_owned).collect();
    cases.extend(public_cases(transport));
    if transport == Transport::AppServer {
        cases.extend(public_cases(Transport::Exec));
        cases.extend(admission::supplemental_cases());
    }
    cases
}

/// The manifest holding `entry` for `agent`.
fn manifest(agent: Agent, entry: &AgentEntry) -> CompatManifest {
    CompatManifest::new([(agent, entry.clone())].into())
}

fn status(result: &SuiteResult, case: &str) -> SuiteStatus {
    result
        .case(case)
        .unwrap_or_else(|| panic!("no case {case}"))
        .status
}

/// The findings of `case`'s `part` with `truth`.
fn found<'a>(result: &'a SuiteResult, case: &str, part: Part, truth: Truth) -> Vec<&'a Finding> {
    result
        .case(case)
        .unwrap_or_else(|| panic!("no case {case}"))
        .of(part)
        .filter(|f| f.truth == truth)
        .collect()
}

/// Assert the run is one that earned `status`, entry and cases as the manifest records them.
fn assert_recorded(agent: Agent, looked: &AgentEntry, result: &SuiteResult, want: SuiteStatus) {
    let entry = &result.entry;
    assert_eq!(entry.suite.status, want, "{agent:?}: {:#?}", result.cases);
    assert_eq!(entry.suite.fixture_set_sha256, *SUITE_SET_SHA256);
    assert!(
        matches!(&entry.suite.run_at, Some(Some(at)) if !at.is_empty()),
        "{:?}",
        entry.suite.run_at
    );
    assert_eq!(names(result), every_case(entry.transport));
    assert_eq!(
        entry.suite.cases,
        Some(
            result
                .cases
                .iter()
                .map(|c| SuiteCase {
                    case: c.case.clone(),
                    status: c.status,
                })
                .collect()
        )
    );
    assert_eq!(status(result, PROBE_CASE), SuiteStatus::Pass);
    assert_eq!(status(result, LIVE_CASE), SuiteStatus::NotRun);
    // The entry is the probe's, as the registry's look found it.
    assert_eq!(entry.identity(), looked.identity());
    assert_eq!(
        (
            &entry.cli_version,
            entry.transport,
            &entry.help_sha256,
            &entry.schema_sha256
        ),
        (
            &looked.cli_version,
            looked.transport,
            &looked.help_sha256,
            &looked.schema_sha256
        )
    );
    let document = manifest(agent, entry);
    let valid = hoh_core::schema::compat_manifest()
        .validate(&serde_json::to_value(&document).unwrap_or_default());
    assert!(valid.is_ok(), "{valid:?}");
}

#[test]
fn the_recorded_versions_pass_the_suite() -> R {
    // Positive controls: the recorded codex 0.166.0 (help and schema export), claude 2.1.318 and pi 1.5.0; and the
    // recorded codex without its App Server, on exec.
    let bin = Bin::new()?;
    let export = bin.export(|_| {})?;
    bin.codex(&export)?;
    bin.claude(&recorded("claude/2.1.318/help.txt"))?;
    bin.pi(&recorded("pi/1.5.0/help.txt"))?;
    let exec = Bin::new()?;
    exec.codex_exec()?;
    for (bin, agent, transport) in [
        (&bin, Agent::Codex, Transport::AppServer),
        (&bin, Agent::Claude, Transport::StreamJson),
        (&bin, Agent::Pi, Transport::Rpc),
        (&exec, Agent::Codex, Transport::Exec),
    ] {
        let (looked, ran) = bin.suite(agent)?;
        assert_eq!(looked.transport, transport);
        let result = ran.map_err(|d| format!("{agent:?}: {d}"))?;
        assert_recorded(agent, &looked, &result, SuiteStatus::Pass);
        for case in fixtures::CASES {
            assert_eq!(status(&result, case), SuiteStatus::Pass, "{agent:?} {case}");
            let checked = result
                .case(case)
                .map_or(0, |c| c.of(Part::Requests).count());
            assert!(checked > 0, "{agent:?} {case}: no request checked");
        }
        assert_eq!(
            verdict(
                Some(&manifest(agent, &result.entry)),
                agent.as_str(),
                &looked,
                &SUITE_SET_SHA256
            ),
            Compat::Verified,
            "{agent:?}"
        );
    }
    // The App Server's checks: what each case sends, named, and the embedded notifications accepted by the recorded
    // ServerNotification.json.
    let (_, ran) = bin.suite(Agent::Codex)?;
    let result = ran?;
    for case in fixtures::CASES {
        let requests: Vec<&str> = found(&result, case, Part::Requests, Truth::Yes)
            .iter()
            .map(|f| f.detail.as_str())
            .collect();
        let thread = if case == "compaction" {
            "thread/resume"
        } else {
            "thread/start"
        };
        for method in ["initialize", "initialized", thread, "turn/start"] {
            assert!(
                requests.iter().any(|d| d.contains(method)),
                "{case}: {method} in {requests:#?}"
            );
        }
        assert!(
            !found(&result, case, Part::Frames, Truth::Yes).is_empty(),
            "{case}: frames accepted"
        );
    }
    let tool: Vec<&str> = found(&result, "tool", Part::Requests, Truth::Yes)
        .iter()
        .map(|f| f.detail.as_str())
        .collect();
    for sent in ["turn/steer"]
        .into_iter()
        .chain(crate::compat::TOOL_SERVER_REQUESTS.map(|(method, _)| method))
    {
        assert!(tool.iter().any(|d| d.contains(sent)), "{sent} in {tool:#?}");
    }
    Ok(())
}

#[test]
fn a_probe_that_passes_with_a_schema_the_adapters_requests_violate_fails_the_suite() -> R {
    // The owner's counter-example: the recorded 0.166.0 schema with only `danger-full-access` taken out of
    // `SandboxMode` (methods and envelopes unchanged). The probe opens `params`, so it does not see it; the suite does.
    let bin = Bin::new()?;
    let export = bin.export(|dir| {
        edit_json(dir, "ClientRequest.json", |v| {
            let modes = v["definitions"]["SandboxMode"]["enum"]
                .as_array_mut()
                .expect("SandboxMode.enum");
            let before = modes.len();
            modes.retain(|m| m != "danger-full-access");
            assert_eq!(modes.len(), before - 1);
        });
    })?;
    bin.codex(&export)?;
    let looked = probe::probe(Agent::Codex, &bin.env())?;
    assert_eq!(looked.transport, Transport::AppServer);
    let (looked, ran) = bin.suite(Agent::Codex)?;
    let result = ran?;
    assert_recorded(Agent::Codex, &looked, &result, SuiteStatus::Fail);
    assert_eq!(status(&result, "success"), SuiteStatus::Fail);
    let refused = found(&result, "success", Part::Requests, Truth::No);
    assert!(
        refused.iter().any(|f| f.detail.contains("thread/start")),
        "{refused:#?}"
    );
    assert!(
        matches!(
            verdict(
                Some(&manifest(Agent::Codex, &result.entry)),
                "codex",
                &looked,
                &SUITE_SET_SHA256
            ),
            Compat::Failed(_)
        ),
        "a failed suite"
    );
    Ok(())
}

#[test]
fn a_turn_start_with_a_new_required_property_fails_the_suite() -> R {
    let bin = Bin::new()?;
    let export = bin.export(|dir| {
        edit_json(dir, "ClientRequest.json", |v| {
            let params = &mut v["definitions"]["TurnStartParams"];
            params["properties"]["hohRequiredNow"] = serde_json::json!({"type": "string"});
            params["required"]
                .as_array_mut()
                .expect("TurnStartParams.required")
                .push(Value::from("hohRequiredNow"));
        });
    })?;
    bin.codex(&export)?;
    let (looked, ran) = bin.suite(Agent::Codex)?;
    assert_eq!(looked.transport, Transport::AppServer);
    let result = ran?;
    assert_recorded(Agent::Codex, &looked, &result, SuiteStatus::Fail);
    for case in fixtures::CASES {
        assert_eq!(status(&result, case), SuiteStatus::Fail, "{case}");
        let refused = found(&result, case, Part::Requests, Truth::No);
        assert!(
            refused.iter().all(|f| f.detail.contains("turn/start")) && !refused.is_empty(),
            "{case}: {refused:#?}"
        );
    }
    Ok(())
}

#[test]
fn a_turn_completed_of_another_status_set_fails_frame_acceptance() -> R {
    // The turn's status values change (`completed` is `succeeded` now): the version no longer sends the shape the
    // adapter reads, though every request still conforms and the probe sees nothing.
    let bin = Bin::new()?;
    let export = bin.export(|dir| {
        edit_json(dir, "ServerNotification.json", |v| {
            let statuses = v["definitions"]["TurnStatus"]["enum"]
                .as_array_mut()
                .expect("TurnStatus.enum");
            let completed = statuses
                .iter_mut()
                .find(|s| *s == "completed")
                .expect("completed");
            *completed = Value::from("succeeded");
        });
    })?;
    bin.codex(&export)?;
    let (looked, ran) = bin.suite(Agent::Codex)?;
    assert_eq!(looked.transport, Transport::AppServer);
    let result = ran?;
    assert_recorded(Agent::Codex, &looked, &result, SuiteStatus::Fail);
    assert_eq!(status(&result, "success"), SuiteStatus::Fail);
    let refused = found(&result, "success", Part::Frames, Truth::No);
    assert!(
        !refused.is_empty() && refused.iter().all(|f| f.detail.contains("turn/completed")),
        "{refused:#?}"
    );
    assert!(found(&result, "success", Part::Requests, Truth::No).is_empty());
    assert!(found(&result, "success", Part::Replay, Truth::No).is_empty());
    // A turn that ends interrupted or failed still has the shape the adapter reads.
    assert_eq!(status(&result, "cancel"), SuiteStatus::Pass);
    assert_eq!(status(&result, "failure"), SuiteStatus::Pass);
    Ok(())
}

#[test]
fn a_claude_help_without_the_yolo_flag_fails_the_suite() -> R {
    // The help still has what `interface_missing` asks for, so the probe succeeds; the adapter's builder refuses the
    // product's YOLO launch.
    let help = changed(
        &recorded("claude/2.1.318/help.txt"),
        "  --dangerously-skip-permissions        Bypass all permission checks.\n",
        "",
    );
    assert!(!crate::adapter::offers(&help, crate::claude::YOLO_FLAG));
    assert_eq!(crate::claude::interface_missing(&help), None);
    let bin = Bin::new()?;
    bin.claude(&help)?;
    let (looked, ran) = bin.suite(Agent::Claude)?;
    assert_eq!(looked.transport, Transport::StreamJson);
    let result = ran?;
    assert_recorded(Agent::Claude, &looked, &result, SuiteStatus::Fail);
    for case in fixtures::CASES {
        assert_eq!(status(&result, case), SuiteStatus::Fail, "{case}");
        let refused = found(&result, case, Part::Requests, Truth::No);
        assert!(
            !refused.is_empty()
                && refused
                    .iter()
                    .all(|f| f.detail.contains(crate::claude::YOLO_FLAG)),
            "{case}: {refused:#?}"
        );
    }
    Ok(())
}

#[test]
fn a_pi_help_without_model_fails_its_model_variants() -> R {
    let help = recorded("pi/1.5.0/help.txt");
    let model = help
        .lines()
        .find(|l| l.starts_with("  --model "))
        .expect("the recorded help declares --model");
    let help = changed(&help, &format!("{model}\n"), "");
    assert!(!crate::adapter::offers(&help, "--model"));
    assert_eq!(crate::pi::interface_missing(&help), None);
    let bin = Bin::new()?;
    bin.pi(&help)?;
    let (looked, ran) = bin.suite(Agent::Pi)?;
    assert_eq!(looked.transport, Transport::Rpc);
    let result = ran?;
    assert_recorded(Agent::Pi, &looked, &result, SuiteStatus::Fail);
    for case in fixtures::CASES {
        assert_eq!(status(&result, case), SuiteStatus::Fail, "{case}");
        for finding in result
            .case(case)
            .map(|c| c.of(Part::Requests))
            .into_iter()
            .flatten()
        {
            let with_model = finding.detail.contains("-model");
            let want = if with_model { Truth::No } else { Truth::Yes };
            assert_eq!(finding.truth, want, "{case}: {finding:?}");
        }
        assert!(!found(&result, case, Part::Requests, Truth::Yes).is_empty());
        assert!(!found(&result, case, Part::Requests, Truth::No).is_empty());
    }
    Ok(())
}

#[test]
fn a_thread_start_nested_beyond_the_validators_depth_is_undecided() -> R {
    // `ThreadStartParams` reached through a chain of 70 references: the validator gives `Unknown` past 64 levels. The
    // cases that send thread/start are NOT_RUN, the suite NOT_RUN with `run_at` set, and the verdict Undecided (it is
    // never a PASS).
    let bin = Bin::new()?;
    let export = bin.export(|dir| {
        edit_json(dir, "ClientRequest.json", |v| {
            let definitions = v["definitions"].as_object_mut().expect("definitions");
            let original = definitions
                .remove("ThreadStartParams")
                .expect("ThreadStartParams");
            let link = |n: usize| serde_json::json!({"$ref": format!("#/definitions/HohDeep{n}")});
            definitions.insert("ThreadStartParams".to_owned(), link(1));
            for n in 1..70 {
                definitions.insert(format!("HohDeep{n}"), link(n + 1));
            }
            definitions.insert("HohDeep70".to_owned(), original);
        });
    })?;
    bin.codex(&export)?;
    let (looked, ran) = bin.suite(Agent::Codex)?;
    assert_eq!(looked.transport, Transport::AppServer);
    let result = ran?;
    assert_recorded(Agent::Codex, &looked, &result, SuiteStatus::NotRun);
    for case in fixtures::CASES {
        assert!(
            found(&result, case, Part::Requests, Truth::No).is_empty(),
            "{case}"
        );
        if case == "compaction" {
            assert_eq!(status(&result, case), SuiteStatus::Pass, "thread/resume");
            continue;
        }
        assert_eq!(status(&result, case), SuiteStatus::NotRun, "{case}");
        let unknown = found(&result, case, Part::Requests, Truth::Unknown);
        assert!(
            !unknown.is_empty() && unknown.iter().all(|f| f.detail.contains("thread/start")),
            "{case}: {unknown:#?}"
        );
    }
    assert!(
        matches!(
            verdict(
                Some(&manifest(Agent::Codex, &result.entry)),
                "codex",
                &looked,
                &SUITE_SET_SHA256
            ),
            Compat::Undecided(_)
        ),
        "undecided"
    );
    Ok(())
}

#[test]
fn an_export_without_a_needed_response_schema_cannot_decide_the_tool_case() -> R {
    // The headless answer to a file change's approval has no schema to be checked against in this export.
    let bin = Bin::new()?;
    let export = bin.export(|dir| {
        std::fs::remove_file(dir.join("FileChangeRequestApprovalResponse.json")).expect("remove");
    })?;
    bin.codex(&export)?;
    let (looked, ran) = bin.suite(Agent::Codex)?;
    let result = ran?;
    assert_recorded(Agent::Codex, &looked, &result, SuiteStatus::NotRun);
    assert_eq!(status(&result, "tool"), SuiteStatus::NotRun);
    let unknown = found(&result, "tool", Part::Requests, Truth::Unknown);
    assert!(
        !unknown.is_empty()
            && unknown
                .iter()
                .all(|f| f.detail.contains("item/fileChange/requestApproval")),
        "{unknown:#?}"
    );
    for case in fixtures::CASES.iter().filter(|c| **c != "tool") {
        assert_eq!(status(&result, case), SuiteStatus::Pass, "{case}");
    }
    Ok(())
}

#[test]
fn a_run_whose_probe_finds_another_entry_or_that_is_stopped_is_discarded() -> R {
    let bin = Bin::new()?;
    bin.pi(&recorded("pi/1.5.0/help.txt"))?;
    let looked = probe::probe(Agent::Pi, &bin.env())?;
    let mut other = looked.clone();
    other.help_sha256 = "0".repeat(64);
    let discarded = run(Agent::Pi, &other, &bin.env(), &ProbeStop::default());
    assert!(
        matches!(&discarded, Err(Discarded(why)) if why.contains("help_sha256")),
        "{discarded:?}"
    );
    let mut moved = looked.clone();
    moved.implementation_path = "/elsewhere/pi".to_owned();
    let discarded = run(Agent::Pi, &moved, &bin.env(), &ProbeStop::default());
    assert!(
        matches!(&discarded, Err(Discarded(why)) if why.contains("identity")),
        "{discarded:?}"
    );
    let stop = ProbeStop::default();
    stop.stop();
    let stopped = run(Agent::Pi, &looked, &bin.env(), &stop);
    assert!(matches!(stopped, Err(Discarded(_))), "{stopped:?}");
    assert!(run(Agent::Pi, &looked, &bin.env(), &ProbeStop::default()).is_ok());
    Ok(())
}

/// The read_only case of `result` and the entry's read_only_workspace.
fn read_only(result: &SuiteResult) -> (SuiteStatus, Option<bool>) {
    (
        status(result, READ_ONLY_CASE),
        result
            .entry
            .capabilities
            .get("read_only_workspace")
            .copied()
            .flatten(),
    )
}

#[test]
fn the_read_only_case_decides_read_only_workspace_and_never_the_suite() -> R {
    // ADR-032 decision 4 ("按档的符合性"): the recorded versions take the read-only profile; codex on exec never does
    // (decision 10 (A)); a help or schema without one read-only fact fails the read_only case alone, so the suite's
    // status, the gate of every role, stays PASS while read_only_workspace is false.
    let bin = Bin::new()?;
    bin.codex(&bin.export(|_| {})?)?;
    bin.claude(&recorded("claude/2.1.318/help.txt"))?;
    bin.pi(&recorded("pi/1.5.0/help.txt"))?;
    for agent in [Agent::Codex, Agent::Claude, Agent::Pi] {
        let result = bin.suite(agent)?.1.map_err(|d| format!("{agent:?}: {d}"))?;
        assert_eq!(result.entry.suite.status, SuiteStatus::Pass, "{agent:?}");
        assert_eq!(
            read_only(&result),
            (SuiteStatus::Pass, Some(true)),
            "{agent:?}: {:#?}",
            result.case(READ_ONLY_CASE)
        );
        // Every read-only variant was built and checked.
        assert!(
            found(&result, READ_ONLY_CASE, Part::Requests, Truth::Yes).len() >= 4,
            "{agent:?}"
        );
    }
    let exec = Bin::new()?;
    exec.codex_exec()?;
    let result = exec.suite(Agent::Codex)?.1?;
    assert_eq!(result.entry.suite.status, SuiteStatus::Pass);
    assert_eq!(read_only(&result), (SuiteStatus::Fail, Some(false)));
    assert!(
        found(&result, READ_ONLY_CASE, Part::Requests, Truth::No)
            .iter()
            .all(|f| f.detail.contains("refuses") && f.detail.contains("read-only")),
        "{:#?}",
        result.case(READ_ONLY_CASE)
    );
    // One fact missing: not supported (the builder refuses), named.
    for (agent, help, missing) in [
        (
            Agent::Claude,
            changed(
                &recorded("claude/2.1.318/help.txt"),
                "  --strict-mcp-config   ",
                "  --strict-mcp-cfg      ",
            ),
            "--strict-mcp-config",
        ),
        (
            Agent::Pi,
            changed(
                &recorded("pi/1.5.0/help.txt"),
                "  --no-extensions, -ne ",
                "  --no-extensionz, -nz ",
            ),
            "--no-extensions",
        ),
    ] {
        let bin = Bin::new()?;
        match agent {
            Agent::Claude => bin.claude(&help)?,
            _ => bin.pi(&help)?,
        }
        let result = bin.suite(agent)?.1?;
        assert_eq!(result.entry.suite.status, SuiteStatus::Pass, "{agent:?}");
        for case in fixtures::CASES {
            assert_eq!(status(&result, case), SuiteStatus::Pass, "{agent:?} {case}");
        }
        assert_eq!(
            read_only(&result),
            (SuiteStatus::Fail, Some(false)),
            "{agent:?}"
        );
        let refused = found(&result, READ_ONLY_CASE, Part::Requests, Truth::No);
        assert!(
            refused.len() == 4
                && refused
                    .iter()
                    .all(|f| f.detail.contains("refuses") && f.detail.contains(missing)),
            "{agent:?}: {refused:#?}"
        );
    }
    // The schema without read-only among SandboxMode's values: the read-only requests do not conform.
    let bin = Bin::new()?;
    bin.codex(&bin.export(|export| {
        edit_json(export, "ClientRequest.json", |v| {
            let modes = v["definitions"]["SandboxMode"]["enum"]
                .as_array_mut()
                .expect("SandboxMode.enum");
            modes.retain(|m| m != "read-only");
        })
    })?)?;
    let result = bin.suite(Agent::Codex)?.1?;
    assert_eq!(result.entry.suite.status, SuiteStatus::Pass);
    assert_eq!(read_only(&result), (SuiteStatus::Fail, Some(false)));
    assert!(
        found(&result, READ_ONLY_CASE, Part::Requests, Truth::No)
            .iter()
            .any(|f| f.detail.contains("thread/")),
        "{:#?}",
        result.case(READ_ONLY_CASE)
    );
    Ok(())
}

/// The codex 0.171.0 as recorded (its helps), its App Server's schema export served from `export`.
fn codex_0_171_0(bin: &Bin, export: &Path) -> R {
    codex_as_recorded(bin, "0.171.0", export)
}

/// A codex `version` as recorded (its helps), its App Server's schema export served from `export`.
fn codex_as_recorded(bin: &Bin, version: &str, export: &Path) -> R {
    let f = protocol().join("codex").join(version);
    bin.script(
        "codex",
        &format!(
            "#!/bin/sh\ncase \"$1\" in\n --version) echo 'codex-cli {version}';;\n --help) cat '{f}/help.txt';;\n \
             exec) [ \"$2\" = --help ] && cat '{f}/help-exec.txt';;\n \
             app-server) case \"$2\" in\n  --help) cat '{f}/help-app-server.txt';;\n  \
             generate-json-schema) [ \"$3\" = --out ] && mkdir -p \"$4\" && cp -R '{export}/.' \"$4/\";;\n  \
             *) exit 2;;\n esac;;\n *) echo \"unknown command $1\" >&2; exit 2;;\nesac\n",
            f = f.display(),
            export = export.display()
        ),
    )
}

/// The status the core cases alone give (`probe` and the six), as `run` computes `suite.status`.
fn core_status(result: &SuiteResult) -> SuiteStatus {
    let core: Vec<SuiteStatus> = std::iter::once(PROBE_CASE)
        .chain(fixtures::CASES)
        .map(|case| status(result, case))
        .collect();
    if core.contains(&SuiteStatus::Fail) {
        SuiteStatus::Fail
    } else if core.contains(&SuiteStatus::NotRun) {
        SuiteStatus::NotRun
    } else {
        SuiteStatus::Pass
    }
}

#[test]
fn test_027_01_public_groups_never_change_the_core_status_or_verdict() -> R {
    // ADR-043 decisions 1 and 2 (CR049-200/206): the recorded versions' public groups are appended after the summary,
    // each transport's own (an App Server entry has exec's too); the manifest stays valid and the verdict Verified;
    // a public case PASS, FAIL, NOT_RUN or missing changes the group's summary and nothing else: not suite.status,
    // not the verdict, not the capabilities (public_stream is no session capability).
    let bin = Bin::new()?;
    bin.codex(&bin.export(|_| {})?)?;
    bin.claude(&recorded("claude/2.1.318/help.txt"))?;
    bin.pi(&recorded("pi/1.5.0/help.txt"))?;
    let exec = Bin::new()?;
    exec.codex_exec()?;
    for (bin, agent, transport) in [
        (&bin, Agent::Codex, Transport::AppServer),
        (&bin, Agent::Claude, Transport::StreamJson),
        (&bin, Agent::Pi, Transport::Rpc),
        (&exec, Agent::Codex, Transport::Exec),
    ] {
        let (looked, ran) = bin.suite(agent)?;
        let result = ran.map_err(|d| format!("{agent:?}: {d}"))?;
        assert_recorded(agent, &looked, &result, SuiteStatus::Pass);
        assert_eq!(core_status(&result), result.entry.suite.status);
        assert!(!result.entry.capabilities.contains_key("public_stream"));
        let mut groups = vec![transport];
        if transport == Transport::AppServer {
            groups.push(Transport::Exec);
        }
        // exec as the entry's own transport has no App Server schema of its implementation: whether that makes a
        // final-answer display decision exec would drop is unknown (M4-T11 S2-b3 fix 1), its group NOT_RUN.
        let exec_main = transport == Transport::Exec;
        for group in groups {
            for case in public_cases(group) {
                let c = result.case(&case).expect("the public case");
                let want = match exec_main && case.ends_with("/display_decision_absent") {
                    true => SuiteStatus::NotRun,
                    false => SuiteStatus::Pass,
                };
                assert_eq!(c.status, want, "{agent:?} {case}: {:#?}", c.findings);
            }
            let cases = result.entry.suite.cases.clone().unwrap_or_default();
            assert_eq!(
                public::summarize(&cases, group).status,
                match exec_main {
                    true => SuiteStatus::NotRun,
                    false => SuiteStatus::Pass,
                },
                "{group:?}"
            );
        }
        // Change only public cases of the recorded entry: the verdict and the status stay, the summary follows.
        let verified = |entry: &AgentEntry| {
            verdict(
                Some(&manifest(agent, entry)),
                agent.as_str(),
                &looked,
                &SUITE_SET_SHA256,
            )
        };
        assert_eq!(verified(&result.entry), Compat::Verified);
        let name = public_cases(transport)[2].clone();
        for (change, want) in [
            (Some(SuiteStatus::Fail), SuiteStatus::Fail),
            (Some(SuiteStatus::NotRun), SuiteStatus::NotRun),
            (None, SuiteStatus::NotRun),
        ] {
            let mut entry = result.entry.clone();
            let cases = entry.suite.cases.as_mut().expect("cases");
            match change {
                Some(status) => cases
                    .iter_mut()
                    .filter(|c| c.case == name)
                    .for_each(|c| c.status = status),
                None => cases.retain(|c| c.case != name),
            }
            assert_eq!(
                public::summarize(cases, transport).status,
                want,
                "{change:?}"
            );
            assert_eq!(verified(&entry), Compat::Verified, "{change:?}");
            assert_eq!(entry.suite.status, SuiteStatus::Pass);
        }
        // A core FAIL is reported with the core cases only, never the public ones.
        let mut entry = result.entry.clone();
        entry.suite.status = SuiteStatus::Fail;
        for c in entry.suite.cases.as_mut().expect("cases") {
            if c.case == "tool" || public::is_public(&c.case) {
                c.status = SuiteStatus::Fail;
            }
        }
        match verified(&entry) {
            Compat::Failed(why) => assert!(!why.contains("public_stream/"), "{why}"),
            other => panic!("{other:?}"),
        }
    }
    Ok(())
}

#[test]
fn test_027_01_codex_0_171_0_selects_the_family_but_its_public_group_is_not_run() -> R {
    // The recorded 0.171.0 (helps and schema export): its agentMessage has moderation, so it selects
    // codex-app-server-v2 (CR-054), whose reviewed snapshot is 0.174.0's; 0.171.0's subgraph differs from it
    // (AgentMessageModeration without promptWellbeingResults, CodexErrorInfo's older variants), so schema_closed stays
    // NOT_RUN and its App Server group NOT_RUN (CR-054 section 6: 0.171.0's source was not verified) while the core
    // cases decide the status on their own.
    let bin = Bin::new()?;
    let export = protocol().join("codex/0.171.0/app-server-schema");
    codex_0_171_0(&bin, &export)?;
    let (looked, ran) = bin.suite(Agent::Codex)?;
    let result = ran?;
    assert_eq!(looked.transport, Transport::AppServer);
    assert_eq!(names(&result), every_held_case());
    assert_eq!(core_status(&result), result.entry.suite.status);
    let closed = result
        .case(&public::case_name(
            Transport::AppServer,
            "codex-app-server-v2",
            "schema_closed",
        ))
        .expect("schema_closed");
    assert_eq!(closed.status, SuiteStatus::NotRun, "{:#?}", closed.findings);
    for named in [
        "def/AgentMessageModeration",
        "promptWellbeingResults",
        "def/CodexErrorInfo",
    ] {
        assert!(
            closed.findings[0].detail.contains(named),
            "{named}: {:#?}",
            closed.findings
        );
    }
    let selection = result
        .case(&public::case_name(
            Transport::AppServer,
            "codex-app-server-v2",
            "family_selection",
        ))
        .expect("family_selection");
    let detail: Value = serde_json::from_str(&selection.findings[0].detail)?;
    assert_eq!(detail["hits"], serde_json::json!(["codex-app-server-v2"]));
    assert_eq!(detail["transport"], "app-server");
    assert_eq!(
        detail["implementation_sha256"],
        looked.implementation_sha256.as_str()
    );
    assert_eq!(detail["suite_set"], SUITE_SET_SHA256.as_str());
    let cases = result.entry.suite.cases.clone().unwrap_or_default();
    let summary = public::summarize(&cases, Transport::AppServer);
    assert_eq!(summary.status, SuiteStatus::NotRun);
    assert_eq!(summary.not_run, ["schema_closed"]);
    // exec's group of the same implementation is its own: it fails on the display decision exec drops (its schema's
    // agentMessage.moderation; M4-T11 S2-b3 fix 1), every other exec case passes.
    let exec = public::summarize(&cases, Transport::Exec);
    assert_eq!(
        (exec.status, exec.failed, exec.not_run, exec.missing),
        (
            SuiteStatus::Fail,
            vec!["display_decision_absent".to_owned()],
            vec![],
            vec![]
        )
    );
    Ok(())
}

#[test]
fn test_027_01_s2bp_codex_0_174_0_selects_codex_app_server_v2_and_its_app_server_group_passes() -> R
{
    // M4-T11 S2-b' (CR-054, ADR-043 decision 3): the agent snapshot's codex 0.174.0 as recorded (helps and schema
    // export) selects codex-app-server-v2 alone (its agentMessage has moderation); its reviewed subgraph equals v2's
    // snapshot, so schema_closed PASSes and every case of the App Server group PASSes (the final answer held until
    // item/completed among them); the core cases decide the status on their own; its exec group still fails on
    // display_decision_absent alone (M4-T11 S2-b3 fix 1: exec withdrawn). The detail is printed for the record.
    let bin = Bin::new()?;
    codex_as_recorded(
        &bin,
        "0.174.0",
        &protocol().join("codex/0.174.0/app-server-schema"),
    )?;
    let (looked, ran) = bin.suite(Agent::Codex)?;
    let result = ran?;
    assert_eq!(looked.transport, Transport::AppServer);
    assert_eq!(names(&result), every_held_case());
    assert_eq!(core_status(&result), result.entry.suite.status);
    let closed = result
        .case(&public::case_name(
            Transport::AppServer,
            "codex-app-server-v2",
            "schema_closed",
        ))
        .expect("schema_closed");
    assert_eq!(closed.status, SuiteStatus::Pass, "{:#?}", closed.findings);
    println!("codex 0.174.0 schema_closed: {}", closed.findings[0].detail);
    let selection = result
        .case(&public::case_name(
            Transport::AppServer,
            "codex-app-server-v2",
            "family_selection",
        ))
        .expect("family_selection");
    let detail: Value = serde_json::from_str(&selection.findings[0].detail)?;
    assert_eq!(detail["hits"], serde_json::json!(["codex-app-server-v2"]));
    let cases = result.entry.suite.cases.clone().unwrap_or_default();
    let summary = public::summarize(&cases, Transport::AppServer);
    assert_eq!(
        (
            summary.status,
            summary.family.as_deref(),
            summary.failed.clone(),
            summary.not_run.clone(),
            summary.missing.clone()
        ),
        (
            SuiteStatus::Pass,
            Some("codex-app-server-v2"),
            vec![],
            vec![],
            vec![]
        ),
        "{cases:#?}"
    );
    // Its exec group fails on the display decision exec drops (M4-T11 S2-b3 fix 1: exec withdrawn).
    let exec = public::summarize(&cases, Transport::Exec);
    assert_eq!(
        (exec.status, exec.failed, exec.not_run, exec.missing),
        (
            SuiteStatus::Fail,
            vec!["display_decision_absent".to_owned()],
            vec![],
            vec![]
        )
    );
    Ok(())
}

#[test]
fn test_027_01_s2b4_codex_0_177_3_selects_codex_app_server_v2_and_its_app_server_group_passes() -> R
{
    // M4-T11 S2-b4: codex 0.177.3 of the agent snapshot C'' as recorded (helps and schema export) selects
    // codex-app-server-v2 alone (its agentMessage has moderation); its reviewed subgraph equals v2's snapshot
    // (0.174.0's), so schema_closed PASSes and every case of the App Server group PASSes; the core cases decide the
    // status on their own; its exec group fails on display_decision_absent alone (exec drops the display decision, as
    // on 0.171.0 and 0.174.0: M4-T11 S2-b3 fix 1). The detail is printed for the record.
    let bin = Bin::new()?;
    codex_as_recorded(
        &bin,
        "0.177.3",
        &protocol().join("codex/0.177.3/app-server-schema"),
    )?;
    let (looked, ran) = bin.suite(Agent::Codex)?;
    let result = ran?;
    assert_eq!(looked.transport, Transport::AppServer);
    assert_eq!(names(&result), every_held_case());
    assert_eq!(core_status(&result), result.entry.suite.status);
    let closed = result
        .case(&public::case_name(
            Transport::AppServer,
            "codex-app-server-v2",
            "schema_closed",
        ))
        .expect("schema_closed");
    assert_eq!(closed.status, SuiteStatus::Pass, "{:#?}", closed.findings);
    println!("codex 0.177.3 schema_closed: {}", closed.findings[0].detail);
    let selection = result
        .case(&public::case_name(
            Transport::AppServer,
            "codex-app-server-v2",
            "family_selection",
        ))
        .expect("family_selection");
    let detail: Value = serde_json::from_str(&selection.findings[0].detail)?;
    assert_eq!(detail["hits"], serde_json::json!(["codex-app-server-v2"]));
    let cases = result.entry.suite.cases.clone().unwrap_or_default();
    let summary = public::summarize(&cases, Transport::AppServer);
    assert_eq!(
        (
            summary.status,
            summary.family.as_deref(),
            summary.failed.clone(),
            summary.not_run.clone(),
            summary.missing.clone()
        ),
        (
            SuiteStatus::Pass,
            Some("codex-app-server-v2"),
            vec![],
            vec![],
            vec![]
        ),
        "{cases:#?}"
    );
    let exec = public::summarize(&cases, Transport::Exec);
    assert_eq!(
        (exec.status, exec.failed, exec.not_run, exec.missing),
        (
            SuiteStatus::Fail,
            vec!["display_decision_absent".to_owned()],
            vec![],
            vec![]
        )
    );
    Ok(())
}

/// A codex `version` as recorded (its helps and its App Server's schema export) answering `exec resume --help` with
/// the recorded [`recorded_resume_help`], so exec's supplemental group can hold and only the display decision decides.
fn codex_recorded_with_exec_resume(bin: &Bin, version: &str) -> R {
    let f = protocol().join("codex").join(version);
    bin.script(
        "codex",
        &format!(
            "#!/bin/sh\ncase \"$1\" in\n --version) echo 'codex-cli {version}';;\n --help) cat '{f}/help.txt';;\n \
             exec) case \"$2\" in\n  --help) cat '{f}/help-exec.txt';;\n  \
             resume) [ \"$3\" = --help ] && cat '{resume}';;\n  *) exit 2;;\n esac;;\n \
             app-server) case \"$2\" in\n  --help) cat '{f}/help-app-server.txt';;\n  \
             generate-json-schema) [ \"$3\" = --out ] && mkdir -p \"$4\" && cp -R '{f}/app-server-schema/.' \"$4/\";;\n  \
             *) exit 2;;\n esac;;\n *) echo \"unknown command $1\" >&2; exit 2;;\nesac\n",
            f = f.display(),
            resume = recorded_resume_help().display()
        ),
    )
}

#[test]
fn test_011_05_s2b3_fix1_exec_of_a_moderation_capable_codex_is_unsupported_naming_the_dropped_decision()
-> R {
    // M4-T11 S2-b3 fix 1 (the lead's exec withdrawal): codex exec maps `AgentMessage { text, .. }` and drops the
    // final-answer display decision (codex-rs/exec/src/event_processor_with_jsonl_output.rs at rust-v0.174.0), so it
    // would publish the text of a hidden or blocked answer. The same implementation's App Server schema says whether it
    // makes that decision: 0.171.0 and 0.174.0 (agentMessage.moderation) record display_decision_absent FAIL and their
    // exec channel is unsupported for that reason while every other exec case and the supplemental group PASS; 0.166.0
    // stays admitted. No version string decides: the schema export does.
    for (version, admitted) in [("0.166.0", true), ("0.171.0", false), ("0.174.0", false)] {
        let bin = Bin::new()?;
        codex_recorded_with_exec_resume(&bin, version)?;
        let (looked, ran) = bin.suite(Agent::Codex)?;
        let result = ran?;
        assert_eq!(looked.transport, Transport::AppServer, "{version}");
        let name = public::case_name(Transport::Exec, "codex-exec-v1", "display_decision_absent");
        let display = result.case(&name).ok_or(format!("{version}: no {name}"))?;
        let cases = result.entry.suite.cases.clone().unwrap_or_default();
        assert_eq!(
            admission::supplemental(&cases).status,
            SuiteStatus::Pass,
            "{version}"
        );
        let summary = public::summarize(&cases, Transport::Exec);
        let admission = admission::Admission::of(
            Some(&manifest(Agent::Codex, &result.entry)),
            Agent::Codex,
            &looked,
            &SUITE_SET_SHA256,
            None,
        );
        assert_eq!(admission.verdict(), &Compat::Verified, "{version}");
        let exec = admission.grant(Transport::Exec);
        // CR-054 (S2-b'): the same implementation's App Server is admitted by its own family's group where the reviewed
        // mapping holds: 0.166.0 by codex-app-server-v1 (no moderation), 0.174.0 by codex-app-server-v2 (the final
        // answer held until item/completed); 0.171.0's App Server stays unadmitted (its subgraph is not v2's snapshot:
        // CR-054 section 6, its source was not verified). Exec stays unsupported on the moderation-capable versions.
        let app = admission.grant(Transport::AppServer);
        assert_eq!(
            app.granted().map(|g| g.family_id.as_str()),
            match version {
                "0.166.0" => Some("codex-app-server-v1"),
                "0.174.0" => Some("codex-app-server-v2"),
                _ => None,
            },
            "{version}: {app:?}"
        );
        if admitted {
            assert_eq!(
                display.status,
                SuiteStatus::Pass,
                "{version}: {:#?}",
                display.findings
            );
            assert_eq!(summary.status, SuiteStatus::Pass, "{version}");
            assert_eq!(
                exec.granted().map(|g| g.family_id.as_str()),
                Some("codex-exec-v1"),
                "{version}"
            );
            continue;
        }
        assert_eq!(
            display.status,
            SuiteStatus::Fail,
            "{version}: {:#?}",
            display.findings
        );
        let detail = &display.findings[0].detail;
        for named in ["moderation", "exec", "AgentMessage { text, .. }"] {
            assert!(detail.contains(named), "{version}: {named} in {detail}");
        }
        assert_eq!(
            (
                summary.status,
                summary.failed.clone(),
                summary.not_run.clone(),
                summary.missing.clone()
            ),
            (
                SuiteStatus::Fail,
                vec!["display_decision_absent".to_owned()],
                vec![],
                vec![]
            ),
            "{version}"
        );
        let unverified = exec
            .unverified()
            .ok_or(format!("{version}: exec was admitted"))?;
        assert_eq!(unverified.failed, ["display_decision_absent"], "{version}");
        assert!(
            unverified
                .why
                .contains("drops the final-answer display decision"),
            "{version}: {}",
            unverified.why
        );
        let text = unverified.text();
        let line = format!("codex-cli {version}");
        for needle in [line.as_str(), "exec", "display_decision_absent"] {
            assert!(text.contains(needle), "{needle} missing from {text}");
        }
    }
    Ok(())
}

#[test]
fn test_011_05_s2b3_fix1_exec_without_an_app_server_schema_has_no_proof_about_the_display_decision()
-> R {
    // exec as the entry's own transport (no App Server, so no schema of the implementation): nothing shows whether it
    // makes a final-answer display decision exec would drop, so display_decision_absent is NOT_RUN and exec stays
    // unsupported (ADR-043 decision 4: no full body under an unknown display constraint); the core status is untouched.
    let bin = Bin::new()?;
    bin.codex_exec()?;
    let (looked, ran) = bin.suite(Agent::Codex)?;
    let result = ran?;
    assert_eq!(looked.transport, Transport::Exec);
    assert_eq!(result.entry.suite.status, SuiteStatus::Pass);
    let name = public::case_name(Transport::Exec, "codex-exec-v1", "display_decision_absent");
    let display = result.case(&name).ok_or(format!("no {name}"))?;
    assert_eq!(
        display.status,
        SuiteStatus::NotRun,
        "{:#?}",
        display.findings
    );
    assert!(
        display.findings[0].detail.contains("App Server schema"),
        "{:#?}",
        display.findings
    );
    let cases = result.entry.suite.cases.clone().unwrap_or_default();
    let summary = public::summarize(&cases, Transport::Exec);
    assert_eq!(
        (summary.status, summary.not_run),
        (
            SuiteStatus::NotRun,
            vec!["display_decision_absent".to_owned()]
        )
    );
    let admission = admission::Admission::of(
        Some(&manifest(Agent::Codex, &result.entry)),
        Agent::Codex,
        &looked,
        &SUITE_SET_SHA256,
        None,
    );
    let unverified = admission
        .grant(Transport::Exec)
        .unverified()
        .cloned()
        .ok_or("exec was admitted")?;
    assert!(unverified.why.contains("not proven"), "{}", unverified.why);
    Ok(())
}

#[test]
fn test_027_01_an_export_without_a_unique_family_records_only_the_sentinel() -> R {
    // The reference export without one mapped ThreadItem variant selects no family: the one fixed sentinel case,
    // NOT_RUN, with an empty hit set; no family's cases are made up.
    let bin = Bin::new()?;
    bin.codex(&bin.export(|export| {
        edit_json(export, "ServerNotification.json", |v| {
            v["definitions"]["ThreadItem"]["oneOf"]
                .as_array_mut()
                .expect("variants")
                .retain(|b| b["properties"]["type"]["enum"][0] != "contextCompaction");
        })
    })?)?;
    let result = bin.suite(Agent::Codex)?.1?;
    let sentinel = public::case_name(
        Transport::AppServer,
        public::SENTINEL,
        public::FAMILY_SELECTION,
    );
    let app: Vec<&CaseResult> = result
        .cases
        .iter()
        .filter(|c| c.case.starts_with("public_stream/app-server/"))
        .collect();
    assert_eq!(app.len(), 1, "{app:#?}");
    assert_eq!(
        (app[0].case.as_str(), app[0].status),
        (sentinel.as_str(), SuiteStatus::NotRun)
    );
    let detail: Value = serde_json::from_str(&app[0].findings[0].detail)?;
    assert_eq!(detail["hits"], serde_json::json!([]));
    let cases = result.entry.suite.cases.clone().unwrap_or_default();
    assert_eq!(
        public::summarize(&cases, Transport::AppServer).status,
        SuiteStatus::NotRun
    );
    Ok(())
}

#[test]
fn test_011_05_an_app_server_suite_records_the_supplemental_exec_group() -> R {
    // decision 1's supplementary branch: an App Server entry's suite records the same implementation's exec request
    // conformance and six exec replays, apart from suite.status. With exec's resume help answered they all PASS and
    // exec is admitted with exec's own public group; without it the resumed exec launches are refused by the
    // builder (FAIL): suite.status and the verdict stay, exec is unsupported, the App Server stays admitted, and a
    // core failure's reason never lists a supplemental case.
    let admitted = |looked: &AgentEntry, entry: &AgentEntry| {
        admission::Admission::of(
            Some(&manifest(Agent::Codex, entry)),
            Agent::Codex,
            looked,
            &SUITE_SET_SHA256,
            None,
        )
    };
    let bin = Bin::new()?;
    bin.codex_with_exec_resume(&bin.export(|_| {})?, &recorded_resume_help())?;
    let (looked, ran) = bin.suite(Agent::Codex)?;
    let result = ran?;
    assert_eq!(looked.transport, Transport::AppServer);
    assert_eq!(names(&result), every_case(Transport::AppServer));
    for case in admission::supplemental_cases() {
        let c = result.case(&case).expect("the supplemental case");
        assert_eq!(c.status, SuiteStatus::Pass, "{case}: {:#?}", c.findings);
    }
    assert_eq!(result.entry.suite.status, SuiteStatus::Pass);
    let both = admitted(&looked, &result.entry);
    assert_eq!(
        both.grant(Transport::Exec)
            .granted()
            .map(|g| g.family_id.clone())
            .as_deref(),
        Some("codex-exec-v1")
    );
    let bin = Bin::new()?;
    bin.codex(&bin.export(|_| {})?)?;
    let (looked, ran) = bin.suite(Agent::Codex)?;
    let result = ran?;
    let conformance = result
        .case(admission::REQUEST_CONFORMANCE)
        .expect("the request conformance");
    assert_eq!(
        conformance.status,
        SuiteStatus::Fail,
        "{:#?}",
        conformance.findings
    );
    assert!(
        conformance
            .findings
            .iter()
            .any(|f| f.truth == Truth::No && f.detail.contains("resume")),
        "{:#?}",
        conformance.findings
    );
    assert_eq!(result.entry.suite.status, SuiteStatus::Pass);
    let app_only = admitted(&looked, &result.entry);
    assert_eq!(app_only.verdict(), &Compat::Verified);
    assert!(app_only.grant(Transport::AppServer).granted().is_some());
    let exec = app_only.grant(Transport::Exec);
    let unverified = exec.unverified().expect("exec unsupported");
    assert_eq!(unverified.failed, [admission::REQUEST_CONFORMANCE]);
    let mut failed = result.entry.clone();
    failed.suite.status = SuiteStatus::Fail;
    for c in failed.suite.cases.as_mut().expect("cases") {
        if c.case == "tool" {
            c.status = SuiteStatus::Fail;
        }
    }
    match verdict(
        Some(&manifest(Agent::Codex, &failed)),
        "codex",
        &looked,
        &SUITE_SET_SHA256,
    ) {
        Compat::Failed(why) => {
            assert!(why.contains("tool"), "{why}");
            assert!(!why.contains("supplemental/"), "{why}");
        }
        other => panic!("{other:?}"),
    }
    Ok(())
}

#[test]
fn test_011_05_the_supplemental_replays_are_execs_own() {
    // T11S1D-102 (docs/adr/ADR-043.md decision 1): each of the six supplemental replays replays exec's own fixture of
    // its class, bound to the family that declares it (codex-exec-v1), and compares it with exec's expected outcome. The
    // App Server's codex fixtures expect the same outcomes, so only the replayed fixture tells the two apart: each
    // finding names it.
    let expected = fixtures::expected("codex-exec");
    let cases = supplemental_exec(&probe::Conformance::default(), "codex-cli 0.166.0");
    for class in fixtures::CASES {
        let case = cases
            .iter()
            .find(|c| c.case == admission::replay_case(class))
            .unwrap_or_else(|| panic!("no supplemental replay of {class}"));
        assert_eq!(
            case.status,
            SuiteStatus::Pass,
            "{class}: {:#?}",
            case.findings
        );
        let [finding] = &case.findings[..] else {
            panic!("{class}: one replay finding: {:#?}", case.findings);
        };
        assert_eq!(
            (finding.part, finding.truth),
            (Part::Replay, Truth::Yes),
            "{class}"
        );
        assert_eq!(
            finding.detail,
            format!(
                "crates/hoh-agents/src/compat/fixtures/codex-exec/{class}.jsonl of codex-exec-v1 replayed as \
                 expected: {:?}",
                expected[class]
            ),
            "{class}"
        );
    }
}

#[test]
fn test_011_05_the_supplemental_request_conformance_is_decided_per_class() {
    // T11S1D-103: exec's supplemental request conformance holds only when each of the six classes has a request
    // finding of its own, as the core loop checks each case: a class whose exec launch the probe did not check leaves it
    // NOT_RUN, never PASS on the other classes' findings.
    let conforming = |classes: &[&str]| {
        let mut conformance = probe::Conformance::default();
        conformance.exec = Some(Box::new(probe::Conformance::of_findings(
            classes.iter().map(|class| {
                (
                    *class,
                    Finding::new(Part::Requests, Truth::Yes, format!("{class}: conforms")),
                )
            }),
        )));
        supplemental_exec(&conformance, "codex-cli 0.166.0")
            .into_iter()
            .find(|c| c.case == admission::REQUEST_CONFORMANCE)
            .expect("the request conformance")
    };
    assert_eq!(conforming(&fixtures::CASES).status, SuiteStatus::Pass);
    for missing in fixtures::CASES {
        let classes: Vec<&str> = fixtures::CASES
            .into_iter()
            .filter(|c| *c != missing)
            .collect();
        let case = conforming(&classes);
        assert_eq!(
            case.status,
            SuiteStatus::NotRun,
            "{missing}: {:#?}",
            case.findings
        );
        assert!(
            case.findings
                .iter()
                .any(|f| f.truth == Truth::Unknown && f.detail.contains(missing)),
            "{missing}: {:#?}",
            case.findings
        );
    }
}

#[test]
fn test_011_05_the_fakes_exec_resume_help_is_recorded_and_judged() -> R {
    // T11S1D-106, ADR-045 S2-b: the help the fakes answer `codex exec resume --help` with is the one recorded from the
    // agent snapshot's codex copy: its provenance says so (recorded, the command it stands for, its sha256, the
    // snapshot and the argv relative to it), and it is none of the other recorded codex helps. The resumed launches
    // are judged by it, not by `exec --help`: without its `--model` the resumed variants with a model FAIL exec's
    // supplemental request conformance (the recorded `exec --help` still declares it).
    let path = recorded_resume_help();
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default();
    assert_eq!(name, "exec-resume-help.txt");
    let provenance: Value = serde_json::from_str(&std::fs::read_to_string(
        path.with_file_name("provenance.json"),
    )?)?;
    assert_eq!(provenance["source"], "recorded", "{provenance}");
    assert_eq!(provenance["recorded"], true, "{provenance}");
    assert_eq!(provenance["file"], name, "{provenance}");
    assert_eq!(
        provenance["argv"],
        serde_json::json!(["<C'>/bin/codex", "exec", "resume", "--help"]),
        "{provenance}"
    );
    assert_eq!(provenance["exit_code"], 0, "{provenance}");
    assert_eq!(
        provenance["version_line"], "codex-cli 0.174.0",
        "{provenance}"
    );
    let id = provenance["snapshot"]["snapshot_id"]
        .as_str()
        .unwrap_or_default();
    let closure = provenance["snapshot"]["closure_sha256"]
        .as_str()
        .unwrap_or_default();
    assert!(
        id.starts_with("snap-") && closure.len() == 64 && id.ends_with(&closure[..12]),
        "{provenance}"
    );
    assert_eq!(
        provenance["stands_for"],
        serde_json::json!(["codex", "exec", "resume", "--help"]),
        "{provenance}"
    );
    assert_eq!(
        provenance["sha256"],
        crate::adapter::sha256_file(&path)?,
        "{provenance}"
    );
    let help = std::fs::read_to_string(&path)?;
    assert!(help.contains("\nUsage: codex exec resume "), "{help}");
    for version in ["0.166.0", "0.171.0"] {
        for file in ["help.txt", "help-exec.txt", "help-app-server.txt"] {
            if let Ok(recorded) =
                std::fs::read_to_string(protocol().join(format!("codex/{version}/{file}")))
            {
                assert_ne!(recorded, help, "{version}/{file}");
            }
        }
    }
    for flag in ["--json", crate::codex::YOLO_FLAG, "--model"] {
        assert!(crate::adapter::offers(&help, flag), "{flag}");
    }
    let exec_help = recorded("codex/0.166.0/help-exec.txt");
    let no_model = "  -m, --model <MODEL>\n          Model the agent should use\n\n";
    assert!(crate::adapter::offers(&exec_help, "--model"));
    let bin = Bin::new()?;
    let resume_help = bin.file(
        "resume-help-without-model.txt",
        &changed(&help, no_model, ""),
    )?;
    bin.codex_with_exec_resume(&bin.export(|_| {})?, &resume_help)?;
    let (_, ran) = bin.suite(Agent::Codex)?;
    let result = ran?;
    let conformance = result
        .case(admission::REQUEST_CONFORMANCE)
        .expect("the request conformance");
    assert_eq!(
        conformance.status,
        SuiteStatus::Fail,
        "{:#?}",
        conformance.findings
    );
    assert!(
        conformance.findings.iter().any(|f| f.truth == Truth::No
            && f.detail.contains("resume")
            && f.detail.contains("--model")),
        "{:#?}",
        conformance.findings
    );
    assert!(
        conformance
            .findings
            .iter()
            .any(|f| f.truth == Truth::Yes && !f.detail.contains("resume")),
        "the new turns still conform to exec --help: {:#?}",
        conformance.findings
    );
    Ok(())
}
