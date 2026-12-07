//! The public-stream admission (docs/adr/ADR-043.md decision 1, B+; CR-049): the one value every consumer of a native
//! public channel reads. [`Admission::of`] is its only constructor: it computes the fact F's core verdict itself
//! (`compat::verdict`, or `Pending` when the registry found the files changed since the look), adds I(F)'s transport
//! clause (the manifest's entry was recorded for the transport this look probed) and keeps the manifest entry's cases
//! only then. [`Admission::grant`] evaluates the admission predicate for the transport a turn actually runs:
//!
//! ```text
//! admit(F,T,f) = I(F) AND unique_family(F,T,f) AND P(F,T,f) AND
//!   ((T = F.entry.transport)
//!    OR (agent = codex AND F.entry.transport = app-server AND T = exec AND supplemental_exec(F) = PASS))
//! ```
//!
//! No version string decides anything here: the version line is shown, never compared with a list or a range. An
//! [`Authorization`] has no public constructor; the offline suite's normaliser core is no authorization either.

use crate::compat::public::{self, Summary};
use crate::compat::{
    Agent, AgentEntry, CompatManifest, SuiteCase, SuiteStatus, Transport, fixtures,
};
use hoh_core::staffing::Compat;
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};

#[cfg(test)]
mod tests;

/// The prefix of exec's supplemental core cases (decision 1's namespace table): recorded for an App Server entry, the
/// same implementation's exec request conformance and its six replays, summarised apart from `suite.status`.
pub const SUPPLEMENTAL: &str = "supplemental/exec/";

/// exec's supplemental request conformance: every exec launch variant built by the product's builder from the tested
/// `exec --help` and `exec resume --help`.
pub const REQUEST_CONFORMANCE: &str = "supplemental/exec/request_conformance";

/// The supplemental replay case of `class` (one of the six of REQ-027 behaviour 3).
pub fn replay_case(class: &str) -> String {
    format!("{SUPPLEMENTAL}replay/{class}")
}

/// Every supplemental case an App Server entry records, in order: the request conformance, then the six replays.
pub fn supplemental_cases() -> Vec<String> {
    std::iter::once(REQUEST_CONFORMANCE.to_owned())
        .chain(fixtures::CASES.iter().map(|class| replay_case(class)))
        .collect()
}

/// Whether `case` is a supplemental case: never a core case of the verdict.
pub fn is_supplemental(case: &str) -> bool {
    case.starts_with(SUPPLEMENTAL)
}

/// A group summarised from the manifest's `{case, status}` list alone (restart reads the same set, never a boolean).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Group {
    pub status: SuiteStatus,
    pub missing: Vec<String>,
    pub failed: Vec<String>,
    pub not_run: Vec<String>,
    /// Why the record cannot be trusted, if so (a case twice, a case the group does not have).
    pub why: Option<String>,
}

/// exec's supplemental group from `cases`: PASS only when each of [`supplemental_cases`] is recorded once and PASS;
/// FAIL when one FAILs and the record is otherwise consistent; NOT_RUN otherwise (missing, duplicate, unknown cases).
pub fn supplemental(cases: &[SuiteCase]) -> Group {
    let required = supplemental_cases();
    let mut group = Group {
        status: SuiteStatus::NotRun,
        missing: Vec::new(),
        failed: Vec::new(),
        not_run: Vec::new(),
        why: None,
    };
    let mut by_case: BTreeMap<&str, SuiteStatus> = BTreeMap::new();
    for case in cases.iter().filter(|c| is_supplemental(&c.case)) {
        if !required.contains(&case.case) {
            group.why = Some(format!("{} is no supplemental case", case.case));
        } else if by_case.insert(&case.case, case.status).is_some() {
            group.why = Some(format!("{} is recorded more than once", case.case));
        }
    }
    for case in &required {
        match by_case.get(case.as_str()) {
            None => group.missing.push(case.clone()),
            Some(SuiteStatus::Fail) => group.failed.push(case.clone()),
            Some(SuiteStatus::NotRun) => group.not_run.push(case.clone()),
            Some(SuiteStatus::Pass) => {}
        }
    }
    group.status = if group.why.is_some() {
        SuiteStatus::NotRun
    } else if !group.failed.is_empty() {
        SuiteStatus::Fail
    } else if group.missing.is_empty() && group.not_run.is_empty() {
        SuiteStatus::Pass
    } else {
        SuiteStatus::NotRun
    };
    group
}

/// The admission of one agent's fact F: built once, from the manifest the registry holds and the entry its look
/// probed, under this build's suite set.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Admission {
    agent: Agent,
    cli_version: String,
    implementation_sha256: String,
    probed: Transport,
    suite_set: String,
    /// The suite set the manifest's entry for the agent was recorded under, when it has one.
    recorded_suite_set: Option<String>,
    verdict: Compat,
    /// I(F): the manifest entry's cases when the verdict is Verified and the entry was recorded for the probed
    /// transport; why not otherwise.
    verified: Result<Vec<SuiteCase>, String>,
}

impl Admission {
    /// The admission of `agent` as its look probed it (`entry`) against `manifest` under `suite_set`; `changed` is why
    /// the agent is no longer what that look found (the registry's one predicate of it), which makes F `Pending`.
    pub fn of(
        manifest: Option<&CompatManifest>,
        agent: Agent,
        entry: &AgentEntry,
        suite_set: &str,
        changed: Option<&str>,
    ) -> Admission {
        let verdict = match changed {
            Some(why) => Compat::Pending(why.to_owned()),
            None => crate::compat::verdict(manifest, agent.as_str(), entry, suite_set),
        };
        let recorded = manifest.and_then(|m| m.agents.get(&agent));
        let verified = match (&verdict, recorded) {
            (Compat::Verified, Some(recorded)) if recorded.transport == entry.transport => {
                Ok(recorded.suite.cases.clone().unwrap_or_default())
            }
            (Compat::Verified, Some(recorded)) => Err(format!(
                "the manifest's entry was recorded for transport {}, this look probed {}",
                public::transport_name(recorded.transport),
                public::transport_name(entry.transport)
            )),
            _ => Err(format!(
                "the core compat verdict is {}",
                verdict_text(&verdict)
            )),
        };
        Admission {
            agent,
            cli_version: entry.cli_version.clone(),
            implementation_sha256: entry.implementation_sha256.clone(),
            probed: entry.transport,
            suite_set: suite_set.to_owned(),
            recorded_suite_set: manifest
                .and_then(|m| m.agents.get(&agent))
                .map(|r| r.suite.fixture_set_sha256.clone()),
            verdict,
            verified,
        }
    }

    /// F's core verdict: the one prepare and the gate check (the public groups never change it).
    pub fn verdict(&self) -> &Compat {
        &self.verdict
    }

    /// The agent it admits.
    pub fn agent(&self) -> Agent {
        self.agent
    }

    /// The transport F's look probed (the manifest entry's when verified).
    pub fn probed(&self) -> Transport {
        self.probed
    }

    /// The transports a turn of this agent can run, each with its own admission: codex on an App Server entry has
    /// exec too (its supplementary branch).
    pub fn transports(&self) -> Vec<Transport> {
        let mut transports = vec![self.probed];
        if self.agent == Agent::Codex && self.probed == Transport::AppServer {
            transports.push(Transport::Exec);
        }
        transports
    }

    /// Whether the verified record proves that the implementation makes no final-answer display decision a turn on
    /// `transport` would drop (CR-054 sections 1 and 4, S2BP-R-302): `transport` is a branch a turn of this admission
    /// can run on, as [`Admission::grant`] decides it (S2BP-R-551), the transport's public group names one family of
    /// this build that requires `display_decision_absent`, and that case and the group's `family_selection` are
    /// recorded PASS. Not proven (a record not verified, no such branch, either case FAIL, NOT_RUN or missing, no family
    /// that requires it): exec may print a hidden or blocked answer verbatim, so its final text is never used as the
    /// turn's answer.
    pub fn display_decision_absent(&self, transport: Transport) -> bool {
        let Ok(cases) = &self.verified else {
            return false;
        };
        if !self.branch(transport) {
            return false;
        }
        let summary = public::summarize(cases, transport);
        let required = summary.family.as_deref().is_some_and(|family| {
            public::table().is_ok_and(|table| {
                table
                    .family(family)
                    .is_some_and(|f| f.cases.iter().any(|c| c == public::DISPLAY_DECISION_ABSENT))
            })
        });
        let short = [&summary.failed, &summary.not_run, &summary.missing]
            .iter()
            .any(|cases| {
                cases
                    .iter()
                    .any(|c| c == public::DISPLAY_DECISION_ABSENT || c == public::FAMILY_SELECTION)
            });
        summary.why.is_none() && required && !short
    }

    /// Whether a turn of this admission can run on `transport` (decision 1's branches): its probed transport (the main
    /// branch), or exec beside a codex App Server entry (the supplementary branch).
    fn branch(&self, transport: Transport) -> bool {
        let main = transport == self.probed;
        let supplementary = self.agent == Agent::Codex
            && self.probed == Transport::AppServer
            && transport == Transport::Exec;
        main || supplementary
    }

    /// The authorization of a turn that actually runs on `transport`.
    pub fn grant(&self, transport: Transport) -> Authorization {
        let cases = match &self.verified {
            Ok(cases) => cases,
            Err(why) => return self.unsupported(transport, None, None, why.clone()),
        };
        if !self.branch(transport) {
            return self.unsupported(
                transport,
                None,
                None,
                format!(
                    "{} was verified on {}; no branch admits a turn on {}",
                    self.agent.as_str(),
                    public::transport_name(self.probed),
                    public::transport_name(transport)
                ),
            );
        }
        // A branch other than the probed transport's own is the supplementary one.
        let supplementary = transport != self.probed;
        // P(F,T,f): the actual transport's own group, never another transport's.
        let summary = public::summarize(cases, transport);
        let family = match (&summary.status, &summary.family) {
            (SuiteStatus::Pass, Some(family)) => family.clone(),
            _ => {
                // A record that cannot be trusted says so first; then a display decision the transport drops.
                let why = summary
                    .why
                    .clone()
                    .or_else(|| public::display_why(&summary))
                    .unwrap_or_else(|| {
                        format!(
                            "the public group of {} is not PASS",
                            public::transport_name(transport)
                        )
                    });
                return self.unsupported(transport, Some(&summary), None, why);
            }
        };
        if supplementary {
            let group = supplemental(cases);
            if group.status != SuiteStatus::Pass {
                let why = group.why.clone().unwrap_or_else(|| {
                    "exec's public stream is not verified: its supplemental request conformance and six replays \
                     are not all PASS"
                        .to_owned()
                });
                return self.unsupported(transport, Some(&summary), Some(&group), why);
            }
        }
        let Some(revision) = public::table()
            .ok()
            .and_then(|table| table.family(&family))
            .map(|f| f.mapping_revision)
        else {
            return self.unsupported(
                transport,
                Some(&summary),
                None,
                format!("this build has no family {family}"),
            );
        };
        Authorization {
            transport,
            outcome: Outcome::Granted(Grant {
                family_id: family,
                mapping_revision: revision,
            }),
        }
    }

    fn unsupported(
        &self,
        transport: Transport,
        summary: Option<&Summary>,
        supplemental: Option<&Group>,
        why: String,
    ) -> Authorization {
        let mut failed = Vec::new();
        let mut not_run = Vec::new();
        let mut missing = Vec::new();
        if let Some(summary) = summary {
            failed.extend(summary.failed.iter().cloned());
            not_run.extend(summary.not_run.iter().cloned());
            missing.extend(summary.missing.iter().cloned());
        }
        if let Some(group) = supplemental {
            failed.extend(group.failed.iter().cloned());
            not_run.extend(group.not_run.iter().cloned());
            missing.extend(group.missing.iter().cloned());
        }
        Authorization {
            transport,
            outcome: Outcome::Unsupported(Box::new(Unverified {
                agent: self.agent.as_str().to_owned(),
                cli_version: self.cli_version.clone(),
                transport: public::transport_name(transport).to_owned(),
                families: self.candidates(transport),
                implementation_sha256: self.implementation_sha256.clone(),
                suite_set: self.suite_set.clone(),
                recorded_suite_set: self
                    .recorded_suite_set
                    .clone()
                    .filter(|recorded| *recorded != self.suite_set),
                verdict: verdict_name(&self.verdict).to_owned(),
                group: summary.map(|s| s.status),
                failed,
                not_run,
                missing,
                why,
            })),
        }
    }

    /// The family candidates of `transport` (docs/adr/ADR-043.md decisions 1 and 3): every family the record's public
    /// cases of the transport name, sorted and once each, never the `_unselected` sentinel (a record naming only it has
    /// none); a record naming none of the transport (no public case of it, or no verified record) has the transport's
    /// one active family of this build (schema-less transports; a schema transport's is known only from its suite).
    fn candidates(&self, transport: Transport) -> Vec<String> {
        let prefix = format!("{}{}/", public::PREFIX, public::transport_name(transport));
        if let Ok(cases) = &self.verified {
            let named: BTreeSet<&str> = cases
                .iter()
                .filter_map(|c| c.case.strip_prefix(&prefix))
                .filter_map(|rest| rest.split_once('/').map(|(family, _)| family))
                .collect();
            if !named.is_empty() {
                return named
                    .into_iter()
                    .filter(|family| *family != public::SENTINEL)
                    .map(str::to_owned)
                    .collect();
            }
        }
        let Ok(table) = public::table() else {
            return Vec::new();
        };
        match public::select(table, transport, None).as_slice() {
            [one] => vec![one.clone()],
            _ => Vec::new(),
        }
    }
}

/// What a turn on one transport may publish: granted for a family, or unsupported with its diagnostic.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Authorization {
    transport: Transport,
    outcome: Outcome,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Outcome {
    Granted(Grant),
    Unsupported(Box<Unverified>),
}

/// A granted public channel: the family whose reviewed mapping its normaliser applies.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Grant {
    pub family_id: String,
    pub mapping_revision: u32,
}

impl Authorization {
    /// The transport it is for.
    pub fn transport(&self) -> Transport {
        self.transport
    }

    /// The grant, when admitted.
    pub fn granted(&self) -> Option<&Grant> {
        match &self.outcome {
            Outcome::Granted(grant) => Some(grant),
            Outcome::Unsupported(_) => None,
        }
    }

    /// The diagnostic, when not admitted.
    pub fn unverified(&self) -> Option<&Unverified> {
        match &self.outcome {
            Outcome::Granted(_) => None,
            Outcome::Unsupported(unverified) => Some(unverified),
        }
    }
}

/// Why a transport's public channel is unsupported, for the user (docs/adr/ADR-043.md decision 5): the version line,
/// the transport, the family candidates, the implementation and suite set hashes, the core verdict and the failing,
/// NOT_RUN or missing cases.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Unverified {
    pub agent: String,
    pub cli_version: String,
    pub transport: String,
    /// The family candidates, sorted (decisions 1 and 3): never the `_unselected` sentinel; empty when there is none.
    pub families: Vec<String>,
    pub implementation_sha256: String,
    pub suite_set: String,
    /// The manifest entry's suite set when it is not this build's.
    pub recorded_suite_set: Option<String>,
    /// The core verdict: `Verified`, `Pending`, `Failed` or `Undecided`.
    pub verdict: String,
    /// The transport's public group as recorded, when the core verdict let it be read.
    pub group: Option<SuiteStatus>,
    pub failed: Vec<String>,
    pub not_run: Vec<String>,
    pub missing: Vec<String>,
    pub why: String,
}

impl Unverified {
    /// One line for the public diagnostic and doctor (no raw frame, no secret keyword).
    pub fn text(&self) -> String {
        let mut text = format!(
            "公开流 unsupported：{} {} / {}；族候选 {}；实现 sha256 {}；套件摘要 {}",
            self.agent,
            self.cli_version,
            self.transport,
            if self.families.is_empty() {
                "（无）".to_owned()
            } else {
                self.families.join(", ")
            },
            self.implementation_sha256,
            self.suite_set,
        );
        if let Some(recorded) = &self.recorded_suite_set {
            text.push_str(&format!("（清单记录 {recorded}）"));
        }
        text.push_str(&format!("；核心判定 {}", self.verdict));
        if let Some(group) = self.group {
            text.push_str(&format!("；公开组 {}", status_name(group)));
        }
        for (label, cases) in [
            ("FAIL", &self.failed),
            ("NOT_RUN", &self.not_run),
            ("缺项", &self.missing),
        ] {
            if !cases.is_empty() {
                text.push_str(&format!("；{label}: {}", cases.join(", ")));
            }
        }
        text.push_str(&format!("；原因：{}", self.why));
        text
    }
}

fn status_name(status: SuiteStatus) -> &'static str {
    match status {
        SuiteStatus::Pass => "PASS",
        SuiteStatus::Fail => "FAIL",
        SuiteStatus::NotRun => "NOT_RUN",
    }
}

fn verdict_name(verdict: &Compat) -> &'static str {
    match verdict {
        Compat::Verified => "Verified",
        Compat::Pending(_) => "Pending",
        Compat::Failed(_) => "Failed",
        Compat::Undecided(_) => "Undecided",
    }
}

fn verdict_text(verdict: &Compat) -> String {
    match verdict {
        Compat::Verified => "Verified".to_owned(),
        Compat::Pending(why) | Compat::Failed(why) | Compat::Undecided(why) => {
            format!("{} ({why})", verdict_name(verdict))
        }
    }
}

/// Admissions built through [`Admission::of`] from a manifest of the test's own making (the real constructor, never a
/// forged grant), for this crate's tests of the consumers.
#[cfg(test)]
pub(crate) mod testing {
    use super::*;
    use crate::compat::{SUITE_SET_SHA256, Suite};

    /// A probe's entry of `agent` on `transport` with version line `version` (suite not run, as `probe` gives it).
    pub(crate) fn probed(agent: Agent, transport: Transport, version: &str) -> AgentEntry {
        AgentEntry {
            cli_version: version.to_owned(),
            launcher_path: format!("/opt/{}/bin/{}", agent.as_str(), agent.as_str()),
            launcher_sha256: "1".repeat(64),
            implementation_path: format!("/opt/{}/lib/{}", agent.as_str(), agent.as_str()),
            implementation_sha256: "2".repeat(64),
            transport,
            help_sha256: "3".repeat(64),
            schema_sha256: (transport == Transport::AppServer).then(|| "4".repeat(64)),
            capabilities: BTreeMap::new(),
            suite: Suite {
                status: SuiteStatus::NotRun,
                fixture_set_sha256: "e".repeat(64),
                run_at: None,
                cases: None,
            },
        }
    }

    /// The core cases of a PASS run: probe, the six, live NOT_RUN, read_only PASS.
    pub(crate) fn core_cases() -> Vec<SuiteCase> {
        std::iter::once(("probe", SuiteStatus::Pass))
            .chain(fixtures::CASES.iter().map(|c| (*c, SuiteStatus::Pass)))
            .chain([
                ("live", SuiteStatus::NotRun),
                ("read_only", SuiteStatus::Pass),
            ])
            .map(|(case, status)| SuiteCase {
                case: case.to_owned(),
                status,
            })
            .collect()
    }

    /// Every required case of `transport`'s one family of this build's table, each `status`.
    pub(crate) fn group(transport: Transport, status: SuiteStatus) -> Vec<SuiteCase> {
        let table = public::table().expect("this build's family table");
        let family = public::select(table, transport, None)
            .into_iter()
            .next()
            .or_else(|| table.of(transport).find(|f| f.active).map(|f| f.id.clone()))
            .expect("a family of the transport");
        let family = table.family(&family).expect("the family");
        family
            .cases
            .iter()
            .map(|case| SuiteCase {
                case: public::case_name(transport, &family.id, case),
                status,
            })
            .collect()
    }

    /// exec's supplemental group, each case `status`.
    pub(crate) fn supplemental_group(status: SuiteStatus) -> Vec<SuiteCase> {
        supplemental_cases()
            .into_iter()
            .map(|case| SuiteCase { case, status })
            .collect()
    }

    /// The manifest entry a PASS run of `probed` records under this build's suite set, with `cases`.
    pub(crate) fn recorded(probed: &AgentEntry, cases: Vec<SuiteCase>) -> AgentEntry {
        let mut entry = probed.clone();
        entry.suite = Suite {
            status: SuiteStatus::Pass,
            fixture_set_sha256: SUITE_SET_SHA256.clone(),
            run_at: Some(Some("2026-12-03T00:00:00Z".to_owned())),
            cases: Some(cases),
        };
        entry
    }

    pub(crate) fn manifest(agent: Agent, recorded: AgentEntry) -> CompatManifest {
        CompatManifest::new([(agent, recorded)].into())
    }

    /// The admission of `probed` against a manifest recording `cases` for it.
    pub(crate) fn admission(agent: Agent, probed: &AgentEntry, cases: Vec<SuiteCase>) -> Admission {
        Admission::of(
            Some(&manifest(agent, recorded(probed, cases))),
            agent,
            probed,
            &SUITE_SET_SHA256,
            None,
        )
    }

    /// The agent and a version line of `transport`'s reference family.
    pub(crate) fn reference(transport: Transport) -> (Agent, &'static str) {
        match transport {
            Transport::StreamJson => (Agent::Claude, "2.1.318 (Claude Code)"),
            Transport::AppServer => (Agent::Codex, "codex-cli 0.166.0"),
            Transport::Exec => (Agent::Codex, "codex-cli 0.166.0"),
            Transport::Rpc => (Agent::Pi, "1.6.0"),
        }
    }

    /// An admission whose own transport `transport` is verified with every core and public case PASS (an App Server
    /// one with exec's groups too).
    pub(crate) fn admitted(transport: Transport) -> Admission {
        let (agent, version) = reference(transport);
        let probed = probed(agent, transport, version);
        let mut cases = core_cases();
        cases.extend(group(transport, SuiteStatus::Pass));
        if transport == Transport::AppServer {
            cases.extend(group(Transport::Exec, SuiteStatus::Pass));
            cases.extend(supplemental_group(SuiteStatus::Pass));
        }
        admission(agent, &probed, cases)
    }

    /// An admission of `transport` whose manifest has no entry (Pending).
    pub(crate) fn unverified(transport: Transport) -> Admission {
        let (agent, version) = reference(transport);
        Admission::of(
            None,
            agent,
            &probed(agent, transport, version),
            &SUITE_SET_SHA256,
            None,
        )
    }
}
