use super::*;
use serde_json::json;

fn spec(scenarios: Option<Value>) -> Value {
    let mut spec = json!({"requirements": [
        {"id": "REQ-A", "acceptance": [{"id": "AC-A-01", "test_id": "TEST-A-01"}, {"id": "AC-A-02", "test_id": "TEST-A-02"}]},
        {"id": "REQ-B", "acceptance": [{"id": "AC-B-01", "test_id": "TEST-B-01"}]},
    ]});
    if let Some(s) = scenarios {
        spec["scenarios"] = s;
    }
    spec
}

#[test]
fn scenarios_name_each_tests_check_and_a_missing_one_has_none() {
    let spec = spec(Some(json!([
        {"id": "TEST-A-01", "check_id": "unit"},
        {"id": "TEST-B-01", "check_id": "integration"},
        {"id": "TEST-A-02"},
    ])));
    let found: Vec<(String, Option<String>)> = tests(&spec)
        .into_iter()
        .map(|t| (t.test_id, t.check_id))
        .collect();
    assert_eq!(
        found,
        [
            ("TEST-A-01".to_owned(), Some("unit".to_owned())),
            ("TEST-A-02".to_owned(), None),
            ("TEST-B-01".to_owned(), Some("integration".to_owned())),
        ]
    );
}

#[test]
fn a_spec_without_scenarios_names_no_check_and_never_falls_back() {
    assert_eq!(checks(&spec(None)), None);
    assert!(tests(&spec(None)).iter().all(|t| t.check_id.is_none()));
    // An empty list is a scenarios key: every TEST is missing its check, none is looked up elsewhere.
    assert_eq!(checks(&spec(Some(json!([])))), Some(BTreeMap::new()));
}

fn input() -> Input {
    let s = |v: &str| v.to_owned();
    Input {
        run_id: s("R"),
        spec_revision: Some(2),
        spec_source: SpecSource::Candidate,
        spec: spec(Some(json!([
            {"id": "TEST-A-01", "check_id": "unit"},
            {"id": "TEST-A-02", "check_id": "unit"},
            {"id": "TEST-B-01", "check_id": "integration"},
        ]))),
        spec_error: None,
        candidate_id: Some(s("C2")),
        tasks: vec![
            TaskRow {
                task_id: s("T1"),
                requirement_ids: vec![s("REQ-A")],
            },
            TaskRow {
                task_id: s("T2"),
                requirement_ids: vec![],
            },
        ],
        candidates: vec![
            CandidateRow {
                candidate_id: s("C1"),
                state: s("STALE"),
            },
            CandidateRow {
                candidate_id: s("C2"),
                state: s("FROZEN"),
            },
        ],
        evidence: vec![
            EvidenceRow {
                evidence_id: s("E1"),
                candidate_id: s("C2"),
                check_id: s("unit"),
                outcome: s("PASS"),
            },
            EvidenceRow {
                evidence_id: s("E2"),
                candidate_id: s("C2"),
                check_id: s("unit"),
                outcome: s("PASS"),
            },
            EvidenceRow {
                evidence_id: s("E9"),
                candidate_id: s("C0"),
                check_id: s("unit"),
                outcome: s("PASS"),
            },
        ],
        results: vec![
            // Current and whole.
            ResultRow {
                ac_id: s("AC-A-01"),
                spec_revision: 2,
                candidate_id: s("C2"),
                evidence_id: s("E1"),
                status: s("PASS"),
            },
            // A PASS bound to an older candidate: orphan, not broken (its evidence is there).
            ResultRow {
                ac_id: s("AC-A-02"),
                spec_revision: 2,
                candidate_id: s("C1"),
                evidence_id: s("E2"),
                status: s("PASS"),
            },
            // History of revision 1: stale and orphan.
            ResultRow {
                ac_id: s("AC-B-01"),
                spec_revision: 1,
                candidate_id: s("C1"),
                evidence_id: s("E9"),
                status: s("PASS"),
            },
        ],
    }
}

#[test]
fn the_export_names_each_broken_link_orphaned_pass_and_stale_node() {
    let e = export(&input());
    assert_eq!(
        e["broken"],
        json!([
            {"node": "test", "id": "TEST-B-01", "missing": "evidence"},
            {"node": "evidence", "id": "E9", "missing": "candidate"},
            {"node": "task", "id": "T2", "missing": "requirement"},
        ])
    );
    let ids = |key: &str| -> Vec<String> {
        e[key]
            .as_array()
            .into_iter()
            .flatten()
            .map(|n| {
                format!(
                    "{}@{}",
                    n["ac_id"].as_str().unwrap_or(""),
                    n["candidate_id"].as_str().unwrap_or("")
                )
            })
            .collect()
    };
    assert_eq!(ids("orphan"), ["AC-A-02@C1", "AC-B-01@C1"]);
    // Every result on the STALE candidate or of the old revision, not only the changed chain's.
    assert_eq!(ids("stale"), ["AC-A-02@C1", "AC-B-01@C1"]);
    assert_eq!(e["results"][0]["stale"], false);
    assert_eq!(e["acceptance"][0]["statuses"], json!(["PASS"]));
    assert_eq!(
        e["acceptance"][1]["statuses"],
        json!([]),
        "no PASS carried from another candidate"
    );
    assert_eq!(e["candidates"][1]["current"], true);
    assert_eq!(e["requirements"][0]["task_ids"], json!(["T1"]));
}

#[test]
fn an_ac_without_a_test_is_broken_for_its_missing_test() {
    let mut i = input();
    i.spec["requirements"][1]["acceptance"][0]
        .as_object_mut()
        .map(|a| a.remove("test_id"));
    let e = export(&i);
    assert_eq!(
        e["broken"][0],
        json!({"node": "acceptance", "id": "AC-B-01", "missing": "test"})
    );
}

/// Facts (`stale`, `orphan`, `broken`) as the trace derives them: only `trace/facts.rs` builds a ChainFacts (DC-T06S2d
/// item 1), so each combination comes from an evidence row whose chain has exactly those facts, checked through the
/// accessors.
fn facts(stale: bool, orphan: bool, broken: bool) -> ChainFacts {
    // Stale: its result is of revision 1 (the run's is 2); orphan: a PASS on a candidate that is not the current one;
    // broken: its outcome is FAIL.
    let results: &[(i64, &str)] = match (stale, orphan) {
        (true, true) => &[(1, "PASS")],
        (true, false) => &[(1, "FAIL")],
        (false, true) => &[(2, "PASS")],
        (false, false) => &[],
    };
    let facts = evidence_facts(&EvidenceChain {
        binding: Binding {
            revision: Some(2),
            candidate_state: Some("FROZEN"),
            current: !orphan,
        },
        outcome: if broken { "FAIL" } else { "PASS" },
        artifact: true,
        results,
    });
    assert_eq!(
        (facts.stale(), facts.orphan(), facts.broken()),
        (stale, orphan, broken),
        "the chain has the wanted facts"
    );
    facts
}

#[test]
fn s2_trace_label_priority_stale_over_orphan_over_broken() {
    let cases = [
        (true, true, true, TraceLabel::Stale),
        (true, true, false, TraceLabel::Stale),
        (true, false, true, TraceLabel::Stale),
        (true, false, false, TraceLabel::Stale),
        (false, true, true, TraceLabel::Orphan),
        (false, true, false, TraceLabel::Orphan),
        (false, false, true, TraceLabel::Broken),
        (false, false, false, TraceLabel::Current),
    ];
    for (stale, orphan, broken, want) in cases {
        let got = label(facts(stale, orphan, broken));
        assert_eq!(got, want, "{stale} {orphan} {broken}");
        assert_eq!(got.counts_as_accepted(), want == TraceLabel::Current);
        assert_eq!(got.as_str(), want.as_str());
    }
}

#[test]
fn s2_label_node_preserves_id_and_seq() {
    let node = label_node(
        NodeKind::Result,
        "AC-OR@1/c-old",
        Some(42),
        facts(true, true, false),
    );
    assert_eq!(node.kind, NodeKind::Result);
    assert_eq!(node.id, "AC-OR@1/c-old");
    assert_eq!(node.seq, Some(42));
    assert_eq!(node.label, TraceLabel::Stale);
}

#[test]
fn s2_labelled_nodes_keep_export_and_label_stale_once() {
    let mut input = input();
    input.spec_revision = Some(2);
    input.candidate_id = Some("c-new".to_owned());
    input.candidates.push(CandidateRow {
        candidate_id: "c-new".to_owned(),
        state: "FROZEN".to_owned(),
    });
    input.results[0].spec_revision = 1;
    let exported = export(&input);
    let before = exported.clone();
    let nodes = labelled_nodes(&exported, |_, _| None, |_| true);
    assert_eq!(exported, before, "labelling must not rewrite the M3 export");
    assert!(
        exported["orphan"].as_array().is_some_and(|a| !a.is_empty()),
        "the old PASS stays in the M3 orphan array"
    );
    assert!(
        exported["stale"].as_array().is_some_and(|a| !a.is_empty()),
        "the old revision stays in the M3 stale array"
    );
    let old: Vec<_> = nodes
        .iter()
        .filter(|n| n.id.starts_with("AC-A-01@"))
        .collect();
    assert_eq!(old.len(), 1, "one label, not a second orphan/history row");
    assert_eq!(old[0].label, TraceLabel::Stale);
}

/// M4T06S2-103 (the reviewer's probe E3, red against the S2 classifier): a current FAIL result is never current and
/// never accepted, a TEST missing both its check and its evidence is one node, every broken kind (test, acceptance,
/// evidence, task) is a node, and each node's seq is the caller's event seq, never a constant.
#[test]
fn s2_fix1_labelled_nodes_one_node_per_kind_and_id_with_real_seq() {
    let mut i = input();
    i.spec["scenarios"] = json!([
        {"id": "TEST-A-01", "check_id": "unit"},
        {"id": "TEST-A-02", "check_id": "unit"},
    ]);
    i.results[0].status = "FAIL".to_owned();
    // As the producer writes them: a FAIL result comes with a FAIL record, and a record's results are on its candidate.
    i.evidence[0].outcome = "FAIL".to_owned();
    i.evidence[1].candidate_id = "C1".to_owned();
    let e = export(&i);
    let before = e.clone();
    let seqs: BTreeMap<(NodeKind, &str), i64> = [
        ((NodeKind::Evidence, "E1"), 11),
        ((NodeKind::Evidence, "E2"), 12),
        ((NodeKind::Evidence, "E9"), 19),
        ((NodeKind::Task, "T2"), 7),
    ]
    .into_iter()
    .collect();
    let nodes = labelled_nodes(&e, |kind, id| seqs.get(&(kind, id)).copied(), |_| true);
    assert_eq!(e, before, "labelling must not rewrite the M3 export");
    let got: Vec<(NodeKind, &str, Option<i64>, TraceLabel)> = nodes
        .iter()
        .map(|n| (n.kind, n.id.as_str(), n.seq, n.label))
        .collect();
    assert_eq!(
        got,
        vec![
            // The current FAIL: its chain has no passing evidence, so broken, not current.
            (
                NodeKind::Result,
                "AC-A-01@2/C2/E1",
                Some(11),
                TraceLabel::Broken
            ),
            // On the STALE candidate C1, listed in both M3 arrays: stale once.
            (
                NodeKind::Result,
                "AC-A-02@2/C1/E2",
                Some(12),
                TraceLabel::Stale
            ),
            (
                NodeKind::Result,
                "AC-B-01@1/C1/E9",
                Some(19),
                TraceLabel::Stale
            ),
            // Missing its check and its evidence: one node, and no event records it.
            (NodeKind::Test, "TEST-B-01", None, TraceLabel::Broken),
            // E9's candidate has no row (broken), and its only result is revision 1's: stale first, as the evidence
            // route labels it (DC-T06S2b).
            (NodeKind::Evidence, "E9", Some(19), TraceLabel::Stale),
            (NodeKind::Task, "T2", Some(7), TraceLabel::Broken),
            // Every evidence row is a node, labelled by evidence_facts: the FAIL record is broken, the record on the
            // STALE candidate stale.
            (NodeKind::Evidence, "E1", Some(11), TraceLabel::Broken),
            (NodeKind::Evidence, "E2", Some(12), TraceLabel::Stale),
        ]
    );
    assert!(nodes.iter().all(|n| !n.label.counts_as_accepted()));

    // An AC without a TEST is the acceptance node; the current PASS is the only accepted node.
    let mut j = input();
    j.evidence[1].candidate_id = "C1".to_owned();
    j.spec["requirements"][1]["acceptance"][0]
        .as_object_mut()
        .map(|a| a.remove("test_id"));
    let nodes = labelled_nodes(
        &export(&j),
        |kind, id| seqs.get(&(kind, id)).copied(),
        |_| true,
    );
    let acceptance: Vec<_> = nodes
        .iter()
        .filter(|n| n.kind == NodeKind::Acceptance)
        .map(|n| (n.id.as_str(), n.seq, n.label))
        .collect();
    assert_eq!(acceptance, vec![("AC-B-01", None, TraceLabel::Broken)]);
    let accepted: Vec<&str> = nodes
        .iter()
        .filter(|n| n.label.counts_as_accepted())
        .map(|n| n.id.as_str())
        .collect();
    // The current chain: its result and its evidence.
    assert_eq!(accepted, vec!["AC-A-01@2/C2/E1", "E1"]);
    let mut keys: Vec<(NodeKind, &str)> = nodes.iter().map(|n| (n.kind, n.id.as_str())).collect();
    let all = keys.len();
    keys.sort();
    keys.dedup();
    assert_eq!(keys.len(), all, "one node per (kind, id)");
}

/// (name, binding, outcome, artifact resolves, results, expected label)
type Case<'a> = (
    &'a str,
    Binding<'a>,
    &'a str,
    bool,
    &'a [(i64, &'a str)],
    TraceLabel,
);

/// DC-T06S2b: an evidence row's facts have one derivation, `evidence_facts`, built on `result_facts`. Each cause of
/// broken (an unknown or INVALID candidate, an outcome that is not PASS or DEGRADED, an ArtifactRef that does not
/// resolve) breaks the chain alone; stale and orphan come from its results and win over broken; a whole chain is
/// current. And the trace labels each evidence row of an export with it, the artifact as the caller read it.
#[test]
fn s2_fix3_evidence_facts_each_broken_cause_and_the_trace_labels_by_it() {
    let bound = |state: Option<&'static str>, current: bool| Binding {
        revision: Some(2),
        candidate_state: state,
        current,
    };
    let frozen = bound(Some("FROZEN"), true);
    let pass: &[(i64, &str)] = &[(2, "PASS")];
    let cases: [Case<'_>; 13] = [
        ("whole", frozen, "PASS", true, pass, TraceLabel::Current),
        (
            "degraded",
            frozen,
            "DEGRADED",
            true,
            &[(2, "DEGRADED")],
            TraceLabel::Current,
        ),
        (
            "fail outcome",
            frozen,
            "FAIL",
            true,
            &[(2, "FAIL")],
            TraceLabel::Broken,
        ),
        (
            "invalid outcome, no result",
            frozen,
            "INVALID",
            true,
            &[],
            TraceLabel::Broken,
        ),
        (
            "invalid candidate",
            bound(Some("INVALID"), true),
            "PASS",
            true,
            pass,
            TraceLabel::Broken,
        ),
        (
            "unknown candidate",
            bound(None, false),
            "PASS",
            true,
            &[],
            TraceLabel::Broken,
        ),
        (
            "artifact gone",
            frozen,
            "PASS",
            false,
            pass,
            TraceLabel::Broken,
        ),
        (
            "PASS on a vetoed older candidate",
            bound(Some("INVALID"), false),
            "PASS",
            true,
            pass,
            TraceLabel::Orphan,
        ),
        (
            "FAIL on an older candidate",
            bound(Some("FROZEN"), false),
            "FAIL",
            true,
            &[(2, "FAIL")],
            TraceLabel::Broken,
        ),
        (
            "PASS on an unknown candidate",
            bound(None, false),
            "PASS",
            false,
            pass,
            TraceLabel::Orphan,
        ),
        (
            "another revision",
            bound(Some("INVALID"), false),
            "PASS",
            false,
            &[(1, "PASS")],
            TraceLabel::Stale,
        ),
        (
            "stale candidate",
            bound(Some("STALE"), false),
            "FAIL",
            true,
            &[],
            TraceLabel::Stale,
        ),
        (
            "no result on the current candidate",
            frozen,
            "PASS",
            true,
            &[],
            TraceLabel::Current,
        ),
    ];
    for (name, binding, outcome, artifact, results, want) in cases {
        let got = label(evidence_facts(&EvidenceChain {
            binding,
            outcome,
            artifact,
            results,
        }));
        assert_eq!(got, want, "{name}");
    }
    // A result's own facts: its status and its evidence row, whose own facts it takes (DC-T06S2c).
    let whole = EvidenceChain {
        binding: frozen,
        outcome: "PASS",
        artifact: true,
        results: &[],
    };
    assert_eq!(
        label(result_facts(&frozen, 2, "PASS", &[whole])),
        TraceLabel::Current
    );
    assert_eq!(
        label(result_facts(&frozen, 2, "FAIL", &[whole])),
        TraceLabel::Broken
    );
    assert_eq!(
        label(result_facts(&frozen, 2, "PASS", &[])),
        TraceLabel::Broken
    );
    assert_eq!(
        label(result_facts(
            &bound(Some("FROZEN"), false),
            2,
            "PASS",
            &[whole]
        )),
        TraceLabel::Orphan
    );
    for (name, evidence) in [
        (
            "vetoed",
            EvidenceChain {
                binding: bound(Some("INVALID"), true),
                ..whole
            },
        ),
        (
            "unknown candidate",
            EvidenceChain {
                binding: bound(None, false),
                ..whole
            },
        ),
        (
            "fail outcome",
            EvidenceChain {
                outcome: "FAIL",
                ..whole
            },
        ),
        (
            "artifact gone",
            EvidenceChain {
                artifact: false,
                ..whole
            },
        ),
    ] {
        let facts = result_facts(&frozen, 2, "PASS", &[evidence]);
        assert_eq!(label(facts), TraceLabel::Broken, "{name}");
        assert!(
            facts.broken() && !facts.stale() && !facts.orphan(),
            "{name}"
        );
    }
    // M4T06S2-302: a compliant DEGRADED is a passing result, as PASS is.
    let degraded = EvidenceChain {
        outcome: "DEGRADED",
        ..whole
    };
    assert_eq!(
        label(result_facts(&frozen, 2, "DEGRADED", &[degraded])),
        TraceLabel::Current
    );
    assert_eq!(
        label(result_facts(
            &bound(Some("FROZEN"), false),
            2,
            "DEGRADED",
            &[degraded]
        )),
        TraceLabel::Orphan
    );
    assert_eq!(
        label(result_facts(
            &bound(Some("FROZEN"), false),
            1,
            "DEGRADED",
            &[degraded]
        )),
        TraceLabel::Stale
    );
    // Stale and orphan read only the result's own row: the same with any evidence or none.
    for status in ["PASS", "DEGRADED", "FAIL", "UNKNOWN"] {
        for (b, revision) in [(frozen, 2), (bound(Some("FROZEN"), false), 2), (frozen, 1)] {
            let with = result_facts(&b, revision, status, &[whole]);
            let without = result_facts(&b, revision, status, &[]);
            assert_eq!(
                (with.stale(), with.orphan()),
                (without.stale(), without.orphan()),
                "{status} {revision}"
            );
        }
    }

    // The trace's evidence nodes: E1 is the current chain's record until the caller reads its artifact as gone.
    let mut i = input();
    i.evidence[1].candidate_id = "C1".to_owned();
    let e = export(&i);
    let evidence_label = |artifact_of: &dyn Fn(&str) -> bool, id: &str| {
        labelled_nodes(&e, |_, _| None, artifact_of)
            .into_iter()
            .find(|n| n.kind == NodeKind::Evidence && n.id == id)
            .map(|n| n.label)
    };
    assert_eq!(evidence_label(&|_| true, "E1"), Some(TraceLabel::Current));
    assert_eq!(
        evidence_label(&|id| id != "E1", "E1"),
        Some(TraceLabel::Broken)
    );
    assert_eq!(evidence_label(&|_| true, "E2"), Some(TraceLabel::Stale));
}

/// The label of node (`kind`, `id`) of `nodes`.
fn label_of(nodes: &[LabelledNode], kind: NodeKind, id: &str) -> Option<TraceLabel> {
    nodes
        .iter()
        .find(|n| n.kind == kind && n.id == id)
        .map(|n| n.label)
}

/// M4T06S2-302 (DC-T06S2c item 4): a compliant DEGRADED result is a passing one, as PASS is. On the current candidate
/// under the current revision it is current and counts; on an older candidate it is orphan; under an older revision
/// stale. Each with its own expectation, so a result rule that only knows PASS is caught (Codex's mutant N4).
#[test]
fn s2_fix4_degraded_result_nodes_current_orphan_and_stale() {
    let mut i = input();
    // As the producer writes them: a DEGRADED row comes with a DEGRADED record on its own candidate.
    for e in &mut i.evidence {
        e.outcome = "DEGRADED".to_owned();
    }
    i.evidence[1].candidate_id = "C1".to_owned();
    i.candidates[0].state = "FROZEN".to_owned();
    for r in &mut i.results {
        r.status = "DEGRADED".to_owned();
    }
    let nodes = labelled_nodes(&export(&i), |_, _| None, |_| true);
    assert_eq!(
        label_of(&nodes, NodeKind::Result, "AC-A-01@2/C2/E1"),
        Some(TraceLabel::Current),
        "a DEGRADED on the current candidate under the current revision"
    );
    assert_eq!(
        label_of(&nodes, NodeKind::Result, "AC-A-02@2/C1/E2"),
        Some(TraceLabel::Orphan),
        "a DEGRADED on an older candidate"
    );
    assert_eq!(
        label_of(&nodes, NodeKind::Result, "AC-B-01@1/C1/E9"),
        Some(TraceLabel::Stale),
        "a DEGRADED under an older revision"
    );
    let accepted: Vec<&str> = nodes
        .iter()
        .filter(|n| n.label.counts_as_accepted())
        .map(|n| n.id.as_str())
        .collect();
    assert_eq!(accepted, vec!["AC-A-01@2/C2/E1", "E1"]);
}

/// M4T06S2-300 (DC-T06S2c item 1): a result's chain is its evidence's too. A PASS result on the current candidate under
/// the current revision is current only while the evidence row bound to it is whole; it is broken when that row's
/// candidate is INVALID (vetoed) or unknown, its outcome is not PASS or DEGRADED, its ArtifactRef does not resolve, or
/// it has none. Stale and orphan keep their priority over broken.
#[test]
fn s2_fix4_a_result_is_broken_when_its_bound_evidence_is() {
    let base = || {
        let mut i = input();
        i.evidence[1].candidate_id = "C1".to_owned();
        i
    };
    let result = |i: &Input, artifact_of: &dyn Fn(&str) -> bool| {
        label_of(
            &labelled_nodes(&export(i), |_, _| None, artifact_of),
            NodeKind::Result,
            "AC-A-01@2/C2/E1",
        )
    };
    assert_eq!(result(&base(), &|_| true), Some(TraceLabel::Current));
    assert_eq!(
        result(&base(), &|id| id != "E1"),
        Some(TraceLabel::Broken),
        "its only ArtifactRef does not resolve"
    );
    let mut vetoed = base();
    vetoed.candidates[1].state = "INVALID".to_owned();
    assert_eq!(
        result(&vetoed, &|_| true),
        Some(TraceLabel::Broken),
        "its evidence's candidate is INVALID"
    );
    let mut failed = base();
    failed.evidence[0].outcome = "FAIL".to_owned();
    assert_eq!(
        result(&failed, &|_| true),
        Some(TraceLabel::Broken),
        "its evidence's outcome is FAIL"
    );
    let mut unknown = base();
    unknown.evidence[0].candidate_id = "C-gone".to_owned();
    assert_eq!(
        result(&unknown, &|_| true),
        Some(TraceLabel::Broken),
        "its evidence's candidate is unknown"
    );
    let mut missing = base();
    missing.evidence.remove(0);
    assert_eq!(
        result(&missing, &|_| true),
        Some(TraceLabel::Broken),
        "it has no evidence row"
    );
    // Stale and orphan still win: an older candidate's PASS whose ArtifactRef is lost stays orphan, revision 1's stale.
    assert_eq!(
        label_of(
            &labelled_nodes(&export(&base()), |_, _| None, |_| false),
            NodeKind::Result,
            "AC-A-02@2/C1/E2"
        ),
        Some(TraceLabel::Stale),
        "C1 is STALE: stale first"
    );
    let mut older = base();
    older.candidates[0].state = "FROZEN".to_owned();
    let nodes = labelled_nodes(&export(&older), |_, _| None, |_| false);
    assert_eq!(
        label_of(&nodes, NodeKind::Result, "AC-A-02@2/C1/E2"),
        Some(TraceLabel::Orphan),
        "orphan before broken"
    );
    assert_eq!(
        label_of(&nodes, NodeKind::Result, "AC-B-01@1/C1/E9"),
        Some(TraceLabel::Stale)
    );
    assert!(nodes.iter().all(|n| !n.label.counts_as_accepted()));
}
