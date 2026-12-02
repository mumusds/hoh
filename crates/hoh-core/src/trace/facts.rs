use super::{Binding, EvidenceChain};

/// Facts a chain already has. The classifier does not discover them and does not rewrite [`super::export`].
///
/// Its fields are private to this module (DC-T06S2d item 1), which holds nothing but the type, its accessors and what
/// builds one: [`result_facts`], [`evidence_facts`], the export's copied broken shape and the merge of one node's facts
/// (a structural test pins exactly these items). The rest of `trace` and every other module only read them; under any
/// name, no struct literal, functional update, field write or tuple assignment compiles outside it. Codex's alias
/// spelling (M4T06S2-301), from another crate:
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
    pub(super) fn merged(self, other: Self) -> Self {
        Self {
            stale: self.stale || other.stale,
            orphan: self.orphan || other.orphan,
            broken: self.broken || other.broken,
        }
    }
}

/// An export `broken` entry's node: broken by the export's own statement, copied as it is.
pub(super) const LISTED_BROKEN: ChainFacts = ChainFacts {
    stale: false,
    orphan: false,
    broken: true,
};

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
