//! The product's requirement trace (REQ-032; docs/adr/ADR-039.md decisions 1 and 2): the chain REQ→AC→Task→
//! candidate→TEST→evidence→result projected from the store's rows and the candidate's spec file, with what is broken,
//! orphaned and stale. Pure: no store, no file, no git; `persistence` reads the rows and the spec object.
//! `scripts/product/traceability.py` (`checks_of`, `chain`) is its mirror and must keep the same rules.

use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

/// TEST id → scenario check of spec file `spec` (REQ-032 behaviour 6, failure mode 3): `None` when it has no
/// `scenarios` key (HoH's own `contracts/requirements.json` layout, which only the repository's traceability tool
/// reads with `contracts/acceptance-scenarios.json`; the product never opens a project's `contracts/`). An entry
/// without a text `id` and `check_id` names nothing.
pub fn checks(spec: &Value) -> Option<BTreeMap<String, String>> {
    let scenarios = spec.get("scenarios")?;
    Some(
        scenarios
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|s| {
                Some((
                    s.get("id")?.as_str()?.to_owned(),
                    s.get("check_id")?.as_str()?.to_owned(),
                ))
            })
            .collect(),
    )
}

/// A TEST of the spec: its AC, requirement and scenario check (none: broken, missing check).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TestNode {
    pub test_id: String,
    pub ac_id: String,
    pub requirement_id: String,
    pub check_id: Option<String>,
}

/// Every TEST of spec file `spec`, in the order of its requirements and their ACs, each with its check by [`checks`]:
/// a TEST the scenarios do not name, or a spec without them, has none.
pub fn tests(spec: &Value) -> Vec<TestNode> {
    let checks = checks(spec).unwrap_or_default();
    let mut out = Vec::new();
    for requirement in spec["requirements"].as_array().into_iter().flatten() {
        let requirement_id = requirement["id"].as_str().unwrap_or_default();
        for ac in requirement["acceptance"].as_array().into_iter().flatten() {
            let Some(test_id) = ac["test_id"].as_str() else {
                continue;
            };
            out.push(TestNode {
                test_id: test_id.to_owned(),
                ac_id: ac["id"].as_str().unwrap_or_default().to_owned(),
                requirement_id: requirement_id.to_owned(),
                check_id: checks.get(test_id).cloned(),
            });
        }
    }
    out
}

/// Where the export's spec file came from: the current candidate's frozen spec object, or the run's revision rebuilt
/// from the rows its approval wrote (no current candidate, or its object unreadable).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpecSource {
    Candidate,
    Revision,
}

impl SpecSource {
    pub fn as_str(self) -> &'static str {
        match self {
            SpecSource::Candidate => "candidate",
            SpecSource::Revision => "revision",
        }
    }
}

/// A task of the run: its id and the requirements it references.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskRow {
    pub task_id: String,
    pub requirement_ids: Vec<String>,
}

/// A candidate of the run: its id and state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CandidateRow {
    pub candidate_id: String,
    pub state: String,
}

/// An evidence row on one of the run's candidates.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EvidenceRow {
    pub evidence_id: String,
    pub candidate_id: String,
    pub check_id: String,
    pub outcome: String,
}

/// An `acceptance_results` row on one of the run's candidates, with its specification's revision.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResultRow {
    pub ac_id: String,
    pub spec_revision: i64,
    pub candidate_id: String,
    pub evidence_id: String,
    pub status: String,
}

/// What the export is projected from.
#[derive(Debug, Clone, PartialEq)]
pub struct Input {
    pub run_id: String,
    pub spec_revision: Option<i64>,
    pub spec_source: SpecSource,
    /// The spec file (an index: `requirements`, `scenarios`).
    pub spec: Value,
    /// Why the spec file could not be read (it is then null), if it could not.
    pub spec_error: Option<String>,
    /// The run's current candidate: its latest, bound to the current revision's digest.
    pub candidate_id: Option<String>,
    /// The run's tasks, candidates, evidence and results, in their rows' order.
    pub tasks: Vec<TaskRow>,
    pub candidates: Vec<CandidateRow>,
    pub evidence: Vec<EvidenceRow>,
    pub results: Vec<ResultRow>,
}

/// The export of `input` (docs/adr/ADR-039.md decision 2): the chain's nodes with their links, and what is broken,
/// orphaned and stale.
pub fn export(input: &Input) -> Value {
    let revision = input.spec_revision;
    let tests = tests(&input.spec);
    let mut acceptance = Vec::new();
    let mut requirements = Vec::new();
    for requirement in input.spec["requirements"].as_array().into_iter().flatten() {
        let id = requirement["id"].as_str().unwrap_or_default();
        let mut ac_ids = Vec::new();
        for ac in requirement["acceptance"].as_array().into_iter().flatten() {
            let ac_id = ac["id"].as_str().unwrap_or_default();
            ac_ids.push(ac_id);
            let statuses: Vec<&str> = input
                .results
                .iter()
                .filter(|r| {
                    r.ac_id == ac_id
                        && Some(r.spec_revision) == revision
                        && input.candidate_id.as_deref() == Some(r.candidate_id.as_str())
                })
                .map(|r| r.status.as_str())
                .collect();
            acceptance.push(
                json!({"ac_id": ac_id, "requirement_id": id, "test_id": ac["test_id"],
                "spec_revision": revision, "statuses": statuses}),
            );
        }
        let task_ids: Vec<&str> = input
            .tasks
            .iter()
            .filter(|t| t.requirement_ids.iter().any(|r| r == id))
            .map(|t| t.task_id.as_str())
            .collect();
        requirements.push(json!({"requirement_id": id, "ac_ids": ac_ids, "task_ids": task_ids}));
    }
    let states: BTreeMap<&str, &str> = input
        .candidates
        .iter()
        .map(|c| (c.candidate_id.as_str(), c.state.as_str()))
        .collect();
    let task_ids: Vec<&str> = input.tasks.iter().map(|t| t.task_id.as_str()).collect();
    let evidence_ids: BTreeSet<&str> = input
        .evidence
        .iter()
        .map(|e| e.evidence_id.as_str())
        .collect();
    let mut broken = Vec::new();
    for a in &acceptance {
        if a["test_id"].as_str().is_none() {
            broken.push(json!({"node": "acceptance", "id": a["ac_id"], "missing": "test"}));
        }
    }
    for t in &tests {
        if t.check_id.is_none() {
            broken.push(json!({"node": "test", "id": t.test_id, "missing": "check"}));
        }
        let evidenced = input.results.iter().any(|r| {
            r.ac_id == t.ac_id
                && Some(r.spec_revision) == revision
                && evidence_ids.contains(r.evidence_id.as_str())
        });
        if !evidenced {
            broken.push(json!({"node": "test", "id": t.test_id, "missing": "evidence"}));
        }
    }
    for e in &input.evidence {
        if !states.contains_key(e.candidate_id.as_str()) {
            broken.push(json!({"node": "evidence", "id": e.evidence_id, "missing": "candidate"}));
        }
    }
    for t in &input.tasks {
        if t.requirement_ids.is_empty() {
            broken.push(json!({"node": "task", "id": t.task_id, "missing": "requirement"}));
        }
    }
    let mut orphan = Vec::new();
    let mut stale_nodes = Vec::new();
    let mut results = Vec::new();
    for r in &input.results {
        let binding = Binding {
            revision,
            candidate_state: states.get(r.candidate_id.as_str()).copied(),
            current: input.candidate_id.as_deref() == Some(r.candidate_id.as_str()),
        };
        // The export writes a result's stale and orphan (ADR-039 decision 2), neither of which reads its evidence; it
        // lists no ArtifactRef, so it binds none here and writes no broken result.
        let facts = result_facts(&binding, r.spec_revision, &r.status, &[]);
        let node = json!({"ac_id": r.ac_id, "spec_revision": r.spec_revision, "candidate_id": r.candidate_id,
            "evidence_id": r.evidence_id, "status": r.status});
        if facts.orphan() {
            orphan.push(node.clone());
        }
        if facts.stale() {
            stale_nodes.push(node.clone());
        }
        let mut node = node;
        node["stale"] = json!(facts.stale());
        results.push(node);
    }
    json!({
        "run_id": input.run_id,
        "spec_revision": revision,
        "spec_source": input.spec_source.as_str(),
        "spec_error": input.spec_error,
        "candidate_id": input.candidate_id,
        "requirements": requirements,
        "acceptance": acceptance,
        "tasks": input.tasks.iter().map(|t| json!({"task_id": t.task_id, "requirement_ids": t.requirement_ids}))
            .collect::<Vec<_>>(),
        "candidates": input.candidates.iter().map(|c| json!({"candidate_id": c.candidate_id, "state": c.state,
            "current": input.candidate_id.as_deref() == Some(c.candidate_id.as_str()), "task_ids": task_ids}))
            .collect::<Vec<_>>(),
        "tests": tests.iter().map(|t| json!({"test_id": t.test_id, "ac_id": t.ac_id, "check_id": t.check_id}))
            .collect::<Vec<_>>(),
        "evidence": input.evidence.iter().map(|e| json!({"evidence_id": e.evidence_id, "candidate_id": e.candidate_id,
            "check_id": e.check_id, "outcome": e.outcome})).collect::<Vec<_>>(),
        "results": results,
        "broken": broken,
        "orphan": orphan,
        "stale": stale_nodes,
    })
}

/// Facts a chain already has. The classifier does not discover them and does not rewrite [`export`].
///
/// Its fields are private (DC-T06S2c): in this module only [`result_facts`], [`evidence_facts`], the export's copied
/// broken shape and the merge of one node's facts build one (a source guard checks that); outside it, under any name,
/// no struct literal, functional update or field write compiles. Codex's alias spelling (M4T06S2-301):
///
/// ```compile_fail,E0451
/// use hoh_core::trace::ChainFacts as ReviewerFacts;
/// fn reviewer_alternate_facts(f: ReviewerFacts) -> ReviewerFacts {
///     ReviewerFacts { broken: false, ..f }
/// }
/// ```
///
/// ```compile_fail,E0451
/// let _ = hoh_core::trace::ChainFacts { stale: false, orphan: false, broken: false };
/// ```
///
/// ```compile_fail,E0616
/// fn again(mut f: hoh_core::trace::ChainFacts) -> hoh_core::trace::ChainFacts {
///     f.broken = false;
///     f
/// }
/// ```
///
/// Its facts are read through its accessors:
///
/// ```
/// use hoh_core::trace::{Binding, EvidenceChain, TraceLabel, evidence_facts, label};
/// let facts = evidence_facts(&EvidenceChain {
///     binding: Binding { revision: Some(1), candidate_state: Some("FROZEN"), current: true },
///     outcome: "PASS",
///     artifact: false,
///     results: &[(1, "PASS")],
/// });
/// assert!(facts.broken() && !facts.stale() && !facts.orphan());
/// assert_eq!(label(facts), TraceLabel::Broken);
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChainFacts {
    stale: bool,
    orphan: bool,
    broken: bool,
}

impl ChainFacts {
    /// Under another revision than the run's, or on a STALE candidate.
    pub fn stale(self) -> bool {
        self.stale
    }

    /// A PASS or DEGRADED bound to a candidate that is not the current one, or to another revision.
    pub fn orphan(self) -> bool {
        self.orphan
    }

    /// A link of the chain is missing or unusable.
    pub fn broken(self) -> bool {
        self.broken
    }

    /// One node's facts with another's of the same node: each fact either holds. Derives nothing.
    fn merged(self, other: Self) -> Self {
        Self {
            stale: self.stale || other.stale,
            orphan: self.orphan || other.orphan,
            broken: self.broken || other.broken,
        }
    }
}

/// An export `broken` entry's node: broken by the export's own statement, copied as it is.
const LISTED_BROKEN: ChainFacts = ChainFacts {
    stale: false,
    orphan: false,
    broken: true,
};

/// The one trace label (REQ-013 AC-013-03). Priority is stale, then orphan, then broken, then current.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TraceLabel {
    Stale,
    Orphan,
    Broken,
    Current,
}

impl TraceLabel {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Stale => "stale",
            Self::Orphan => "orphan",
            Self::Broken => "broken",
            Self::Current => "current",
        }
    }

    /// Only a current chain counts as accepted. Stale, orphan and broken do not.
    pub fn counts_as_accepted(self) -> bool {
        matches!(self, Self::Current)
    }
}

/// One label for `facts`. A new revision's stale fact wins over an old PASS that is also orphan or broken.
pub fn label(facts: ChainFacts) -> TraceLabel {
    if facts.stale {
        TraceLabel::Stale
    } else if facts.orphan {
        TraceLabel::Orphan
    } else if facts.broken {
        TraceLabel::Broken
    } else {
        TraceLabel::Current
    }
}

/// What a chain is bound to: the run's current revision and a candidate, as one reader sees them (the evidence route at
/// its watermark, the trace export at its read).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Binding<'a> {
    /// The run's current spec revision.
    pub revision: Option<i64>,
    /// The candidate's state; `None` when the candidate is not known (no row, or not frozen at the reader's watermark).
    pub candidate_state: Option<&'a str>,
    /// Whether the candidate is the run's current one.
    pub current: bool,
}

/// The facts of one acceptance result of spec revision `spec_revision` with `status` under `binding`, bound to the
/// evidence rows `evidence` (its row's evidence_id: one, or none when that row is missing): the one rule of the trace
/// export's `stale` and `orphan`, the evidence route's per-result flags, the result nodes' labels (DC-T06S2b) and the
/// acceptance count (DC-T06S2c). Stale: under another revision than the run's, or on a STALE candidate (REQ-032
/// behaviour 5, every acceptance node of an old revision). Orphan: a PASS or DEGRADED bound to a candidate that is not
/// the current one, or to another revision. Broken: a status that is not PASS or DEGRADED (CR-028 §3 rule 2: only PASS,
/// or a compliant DEGRADED, counts), no evidence row, or a bound evidence row broken by its own facts
/// ([`evidence_facts`]: its candidate unknown or INVALID, its outcome not PASS or DEGRADED, its ArtifactRef unresolved):
/// a result's chain is its evidence's too (AC-013-03, CR-028 §3: a broken reference is no usable evidence). Stale and
/// orphan read only the result's own row.
pub fn result_facts(
    binding: &Binding<'_>,
    spec_revision: i64,
    status: &str,
    evidence: &[EvidenceChain<'_>],
) -> ChainFacts {
    let passing = matches!(status, "PASS" | "DEGRADED");
    let other_revision = Some(spec_revision) != binding.revision;
    ChainFacts {
        stale: other_revision || binding.candidate_state == Some("STALE"),
        orphan: passing && (!binding.current || other_revision),
        broken: !passing
            || evidence.is_empty()
            || evidence.iter().any(|e| evidence_facts(e).broken),
    }
}

/// An evidence row as its chain is made: its candidate's binding, its outcome, whether its ArtifactRef resolves, and
/// the (spec revision, status) of each of its acceptance results (none when only its own facts are wanted: a result's
/// bound evidence).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EvidenceChain<'a> {
    pub binding: Binding<'a>,
    pub outcome: &'a str,
    pub artifact: bool,
    pub results: &'a [(i64, &'a str)],
}

/// The facts of one evidence row (REQ-013 AC-013-03; DC-T06S2b): the one derivation the evidence route's diagnostic and
/// the trace's evidence nodes share. Stale and orphan are its results' ([`result_facts`]), and stale also when its
/// candidate is STALE. Broken: its candidate is unknown or INVALID (vetoed), its outcome is not PASS or DEGRADED, or its
/// ArtifactRef does not resolve.
pub fn evidence_facts(chain: &EvidenceChain<'_>) -> ChainFacts {
    let state = chain.binding.candidate_state;
    let mut facts = ChainFacts {
        stale: state == Some("STALE"),
        orphan: false,
        broken: matches!(state, None | Some("INVALID"))
            || !matches!(chain.outcome, "PASS" | "DEGRADED")
            || !chain.artifact,
    };
    for &(spec_revision, status) in chain.results {
        // Its results' stale and orphan, which read only their rows; their broken is this row's own (above), so they
        // are bound to no evidence here.
        let result = result_facts(&chain.binding, spec_revision, status, &[]);
        facts.stale |= result.stale;
        facts.orphan |= result.orphan;
    }
    facts
}

/// Evidence row `row` of an export as its own link, as a result binds it: its candidate's binding (`binding` of its
/// candidate), its outcome and whether its ArtifactRef resolves (`artifact_of` its id), with no results.
fn evidence_link<'a>(
    row: &'a Value,
    binding: impl Fn(&str) -> Binding<'a>,
    artifact_of: impl Fn(&str) -> bool,
) -> EvidenceChain<'a> {
    EvidenceChain {
        binding: binding(row["candidate_id"].as_str().unwrap_or_default()),
        outcome: row["outcome"].as_str().unwrap_or_default(),
        artifact: artifact_of(row["evidence_id"].as_str().unwrap_or_default()),
        results: &[],
    }
}

/// The node of [`export`] a label is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum NodeKind {
    /// An `acceptance_results` row (`results`).
    Result,
    /// A TEST of the spec.
    Test,
    /// An AC of the spec.
    Acceptance,
    /// An evidence row.
    Evidence,
    /// A task of the run.
    Task,
}

impl NodeKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Result => "result",
            Self::Test => "test",
            Self::Acceptance => "acceptance",
            Self::Evidence => "evidence",
            Self::Task => "task",
        }
    }

    /// The kind of an [`export`] `broken` entry's `node`.
    fn of_broken(node: &str) -> Option<Self> {
        match node {
            "test" => Some(Self::Test),
            "acceptance" => Some(Self::Acceptance),
            "evidence" => Some(Self::Evidence),
            "task" => Some(Self::Task),
            _ => None,
        }
    }
}

/// One node's identity and original seq, kept as given, with the single label of its facts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LabelledNode {
    pub kind: NodeKind,
    pub id: String,
    /// The seq of the event that recorded the node; `None` when no event records it (a TEST without evidence, an AC
    /// without a TEST). Never made up.
    pub seq: Option<i64>,
    pub label: TraceLabel,
}

pub fn label_node(kind: NodeKind, id: &str, seq: Option<i64>, facts: ChainFacts) -> LabelledNode {
    LabelledNode {
        kind,
        id: id.to_owned(),
        seq,
        label: label(facts),
    }
}

/// The id of a result node: its AC, revision, candidate and evidence (the row's key).
pub fn result_id(result: &Value) -> String {
    format!(
        "{}@{}/{}/{}",
        result["ac_id"].as_str().unwrap_or_default(),
        result["spec_revision"].as_i64().unwrap_or_default(),
        result["candidate_id"].as_str().unwrap_or_default(),
        result["evidence_id"].as_str().unwrap_or_default()
    )
}

/// One label per node of `export` (REQ-013 AC-013-03), one node per (kind, id): its result rows, every `broken` entry
/// (test, acceptance, evidence, task) and every evidence row. Reads only: `export` is not modified, and a row that
/// [`export`] lists in both `orphan` and `stale` is labelled stale once. A result's facts are [`result_facts`]' over
/// its evidence row, and an evidence row's [`evidence_facts`]', the derivations the evidence route and the acceptance
/// count call: so a result that is not PASS or DEGRADED, or whose evidence is broken, is broken unless stale or orphan,
/// never current, and never counts as accepted (CR-028 §3 rule 2; DC-T06S2c). `seq_of(kind, id)` is the seq of the
/// event that recorded a node, from the caller's events; a result's is its evidence's (`seq_of(Evidence,
/// evidence_id)`), the event that wrote the row. `artifact_of(evidence_id)` is whether
/// that evidence's ArtifactRef resolves, from the caller's detail read: the export lists no artifact (ADR-039
/// decision 2), as it lists no seq.
pub fn labelled_nodes(
    export: &Value,
    seq_of: impl Fn(NodeKind, &str) -> Option<i64>,
    artifact_of: impl Fn(&str) -> bool,
) -> Vec<LabelledNode> {
    let list = |key: &str| {
        export
            .get(key)
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
    };
    let revision = export["spec_revision"].as_i64();
    let current = export["candidate_id"].as_str();
    let states: BTreeMap<&str, &str> = list("candidates")
        .filter_map(|c| Some((c["candidate_id"].as_str()?, c["state"].as_str()?)))
        .collect();
    let binding = |candidate: &str| Binding {
        revision,
        candidate_state: states.get(candidate).copied(),
        current: current == Some(candidate),
    };
    // (kind, id) -> (seq, facts), in first-seen order.
    let mut order: Vec<(NodeKind, String)> = Vec::new();
    let mut facts: BTreeMap<(NodeKind, String), (Option<i64>, ChainFacts)> = BTreeMap::new();
    let mut add = |kind: NodeKind, id: String, seq: Option<i64>, f: ChainFacts| {
        let key = (kind, id);
        match facts.get_mut(&key) {
            Some((_, have)) => *have = have.merged(f),
            None => {
                order.push(key.clone());
                facts.insert(key, (seq, f));
            }
        }
    };
    for result in list("results") {
        let evidence_id = result["evidence_id"].as_str().unwrap_or_default();
        let bound: Vec<EvidenceChain<'_>> = list("evidence")
            .filter(|e| e["evidence_id"].as_str() == Some(evidence_id))
            .map(|e| evidence_link(e, &binding, &artifact_of))
            .collect();
        add(
            NodeKind::Result,
            result_id(result),
            seq_of(NodeKind::Evidence, evidence_id),
            result_facts(
                &binding(result["candidate_id"].as_str().unwrap_or_default()),
                result["spec_revision"].as_i64().unwrap_or_default(),
                result["status"].as_str().unwrap_or_default(),
                &bound,
            ),
        );
    }
    for node in list("broken") {
        let Some(kind) = node["node"].as_str().and_then(NodeKind::of_broken) else {
            continue;
        };
        let Some(id) = node["id"].as_str().filter(|id| !id.is_empty()) else {
            continue;
        };
        add(kind, id.to_owned(), seq_of(kind, id), LISTED_BROKEN);
    }
    for row in list("evidence") {
        let Some(evidence_id) = row["evidence_id"].as_str() else {
            continue;
        };
        let results: Vec<(i64, &str)> = list("results")
            .filter(|r| r["evidence_id"].as_str() == Some(evidence_id))
            .map(|r| {
                (
                    r["spec_revision"].as_i64().unwrap_or_default(),
                    r["status"].as_str().unwrap_or_default(),
                )
            })
            .collect();
        add(
            NodeKind::Evidence,
            evidence_id.to_owned(),
            seq_of(NodeKind::Evidence, evidence_id),
            evidence_facts(&EvidenceChain {
                results: &results,
                ..evidence_link(row, &binding, &artifact_of)
            }),
        );
    }
    order
        .into_iter()
        .filter_map(|key| {
            let (seq, f) = facts.remove(&key)?;
            Some(label_node(key.0, &key.1, seq, f))
        })
        .collect()
}

#[cfg(test)]
mod tests;
