//! The public-stream case groups of the compat suite (docs/adr/ADR-043.md decisions 1 to 3, CR-049): the reviewed protocol
//! family table (`tests/fixtures/protocol/families.json`), deterministic family selection, and per transport the group
//! of cases `public_stream/<transport>/<family_id>/<case>` that compare what the production normaliser
//! ([`crate::public_stream::Normalizer`]) makes of the family's synthetic reference frames with independent, hand-written
//! expectations, field by field. A group is summarised apart: it never counts toward `suite.status` or the verdict
//! (decision 2, as ADR-032 decision 4's `read_only`), and only a group whose every required case is PASS can grant the
//! public channel (S1-d wires that grant; this module only computes and summarises).

use crate::compat::suite::{CaseResult, Finding, Part, Truth};
use crate::compat::{SuiteCase, SuiteStatus, Transport};
use crate::public_stream::{Mode, Normalizer};
use hoh_core::public_output::{PublicKind, PublicPart, PublicUsage};
use serde::Deserialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;

pub mod keys;

#[cfg(test)]
mod tests;

/// The family table, by its path in the workspace.
pub const TABLE_PATH: &str = "tests/fixtures/protocol/families.json";

/// The reserved family id of the one selection case recorded when no unique family is selected (decision 1,
/// CR049-304/402); never a family's id, never a grant.
pub const SENTINEL: &str = "_unselected";

/// The case of a group that records the selected family.
pub const FAMILY_SELECTION: &str = "family_selection";

/// The case of a family with a [`DisplayDecision`] rule (codex exec, M4-T11 S2-b3 fix 1): the same implementation makes
/// no final-answer display decision that the transport drops.
pub const DISPLAY_DECISION_ABSENT: &str = "display_decision_absent";

/// The prefix of every public case's name.
pub const PREFIX: &str = "public_stream/";

/// The ThreadItem type and member of the final-answer hold (CR-054): the App Server's agentMessage and its display
/// decision, which the normaliser reads.
pub const HOLD_ITEM: &str = "agentMessage";
pub const HOLD_MEMBER: &str = "moderation";
/// The prefix of the hold cases a family with a final-answer hold runs (`hold_show`, ...).
pub const HOLD_CASE_PREFIX: &str = "hold_";

/// A workspace file the table names, with the sha256 it records.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FileRef {
    pub path: String,
    pub sha256: String,
}

/// One version that shares the family's reviewed mapping, and why.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReferenceVersion {
    pub version: String,
    /// `recorded-reference`, `shared-history`, `joined`, or `withdrawn` (recorded and reviewed, but the family's
    /// public channel does not admit it: codex exec 0.171.0 and 0.174.0, M4-T11 S2-b3 fix 1).
    pub role: String,
    pub provenance: Option<FileRef>,
    pub known_frames: Option<FileRef>,
    #[serde(default)]
    pub recordings: Vec<FileRef>,
    pub evidence: String,
}

/// A known-frames registry the family classifies by: the lists of `{key}` entries at `sections` (JSON paths).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KnownFrames {
    pub path: String,
    pub sections: Vec<Vec<String>>,
}

/// A replay fixture the family declares (CR049-204/303): the embedded file, its transport and reference version.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FixtureRef {
    pub path: String,
    pub sha256: String,
    pub transport: Transport,
    pub reference_version: String,
    pub source: String,
}

/// How a family is selected (decision 3).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Selection {
    /// A schema-less transport's family: selected while it is the transport's one active family.
    Active,
    /// A schema transport's family: selected by a structural predicate on the tested schema file: it lists every
    /// method of `methods` and none of `methods_absent`, its `ThreadItem` has a variant for each of
    /// `thread_item_types`, a variant of each type of `thread_item_members` lists each of its members, and no variant
    /// of each type of `thread_item_members_absent` lists any of its members (CR-054: agentMessage's `moderation` tells
    /// codex-app-server-v2 from codex-app-server-v1; no schema satisfies both). Members are read only from closed
    /// object variants (DC-S2BP-CLOSED): a type with a variant that is no closed object satisfies neither.
    Schema {
        file: String,
        methods: Vec<String>,
        #[serde(default)]
        methods_absent: Vec<String>,
        thread_item_types: Vec<String>,
        #[serde(default)]
        thread_item_members: BTreeMap<String, Vec<String>>,
        #[serde(default)]
        thread_item_members_absent: BTreeMap<String, Vec<String>>,
    },
}

/// A transport that drops what the same implementation's App Server protocol says about a final answer's display
/// (codex exec: `ThreadItemPayload::AgentMessage { text, .. }`, M4-T11 S2-b3 fix 1; docs/adr/ADR-043.md decision 4: no
/// full body under an unknown display constraint). Its family's `display_decision_absent` case reads the tested
/// schema's `ThreadItem` variant `thread_item_type`: only `reviewed_members` (members whose loss was reviewed) PASS; a
/// `decision_members` member (the display decision itself) FAILs; any other member, or no schema, is NOT_RUN.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DisplayDecision {
    pub file: String,
    pub thread_item_type: String,
    pub reviewed_members: Vec<String>,
    pub decision_members: Vec<String>,
    pub evidence: String,
}

/// A family that holds a final answer until its completion (CR-054, owner option A): the App Server's agentMessage whose
/// reviewed variant has the display decision member `decision_member`; its group runs the hold cases.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FinalAnswerHold {
    pub thread_item_type: String,
    pub decision_member: String,
    pub evidence: String,
}

/// One reviewed protocol family.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Family {
    pub id: String,
    pub agent: String,
    pub transport: Transport,
    pub mapping_revision: u32,
    #[serde(default)]
    pub reduced_output_reread: bool,
    pub active: bool,
    /// The version the reference normaliser runs as (one of the reference versions).
    pub normalizer_version: String,
    pub reference_versions: Vec<ReferenceVersion>,
    pub known_frames: Vec<KnownFrames>,
    pub fixtures: Vec<FixtureRef>,
    pub public_fixture: FileRef,
    /// The recordings the public fixture's frames are derived from, with their hashes (checked by a test).
    pub public_derived_from: Vec<FileRef>,
    pub reviewed_keys: FileRef,
    #[serde(default)]
    pub schema_snapshot: Option<FileRef>,
    /// The display decision rule of a transport that drops it (with the `display_decision_absent` case).
    #[serde(default)]
    pub display_decision: Option<DisplayDecision>,
    /// The final-answer hold (CR-054): a family whose reviewed agentMessage carries the display decision.
    #[serde(default)]
    pub final_answer_hold: Option<FinalAnswerHold>,
    pub selection: Selection,
    /// Per capability: `mapped`, `absent` (not provided) or `unmapped` (provided, not mapped by HoH).
    pub applicability: BTreeMap<String, String>,
    /// The group's required cases, `family_selection` among them.
    pub cases: Vec<String>,
}

/// The family table.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Table {
    pub schema_version: String,
    pub sentinel: String,
    pub families: Vec<Family>,
}

/// A transport's name in case names and the table (`stream-json`, `app-server`, `exec`, `rpc`).
pub fn transport_name(transport: Transport) -> &'static str {
    match transport {
        Transport::AppServer => "app-server",
        Transport::Exec => "exec",
        Transport::StreamJson => "stream-json",
        Transport::Rpc => "rpc",
    }
}

/// The normaliser mode of a transport.
pub fn mode_of(transport: Transport) -> Mode {
    match transport {
        Transport::AppServer => Mode::CodexAppServer,
        Transport::Exec => Mode::CodexExec,
        Transport::StreamJson => Mode::Claude,
        Transport::Rpc => Mode::Pi,
    }
}

/// Whether a transport selects its family by schema.
pub fn has_schema(transport: Transport) -> bool {
    transport == Transport::AppServer
}

fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

impl Table {
    /// Parse and check a table: schema version 1.0, the reserved sentinel, unique ids that are never the sentinel and
    /// hold no `/`, a normaliser version among the family's reference versions, `family_selection` among its cases and
    /// no case twice, a schema family on a schema transport with a snapshot, an active family on the others.
    pub fn parse(bytes: &[u8]) -> Result<Table, String> {
        let table: Table =
            serde_json::from_slice(bytes).map_err(|e| format!("families.json: {e}"))?;
        if table.schema_version != "1.0" {
            return Err(format!(
                "families.json: schema_version {:?}",
                table.schema_version
            ));
        }
        if table.sentinel != SENTINEL {
            return Err(format!("families.json: sentinel {:?}", table.sentinel));
        }
        let mut ids = BTreeSet::new();
        for family in &table.families {
            let id = &family.id;
            if id.is_empty() || id == SENTINEL || id.contains('/') || id.starts_with('_') {
                return Err(format!(
                    "families.json: family id {id:?} is reserved or malformed"
                ));
            }
            if !ids.insert(id.clone()) {
                return Err(format!("families.json: family id {id:?} twice"));
            }
            if !family
                .reference_versions
                .iter()
                .any(|r| r.version == family.normalizer_version)
            {
                return Err(format!(
                    "families.json: {id}: normalizer_version {:?} is no reference version",
                    family.normalizer_version
                ));
            }
            let cases: BTreeSet<&String> = family.cases.iter().collect();
            if cases.len() != family.cases.len()
                || !family.cases.iter().any(|c| c == FAMILY_SELECTION)
                || family.cases.iter().any(|c| c.is_empty() || c.contains('/'))
            {
                return Err(format!("families.json: {id}: malformed case list"));
            }
            let display = family.cases.iter().any(|c| c == DISPLAY_DECISION_ABSENT);
            match &family.display_decision {
                None if display => {
                    return Err(format!(
                        "families.json: {id}: {DISPLAY_DECISION_ABSENT} without a display_decision rule"
                    ));
                }
                Some(_) if !display => {
                    return Err(format!(
                        "families.json: {id}: a display_decision rule without {DISPLAY_DECISION_ABSENT}"
                    ));
                }
                Some(rule)
                    if rule.decision_members.is_empty()
                        || rule
                            .decision_members
                            .iter()
                            .any(|m| rule.reviewed_members.contains(m)) =>
                {
                    return Err(format!(
                        "families.json: {id}: display_decision needs decision members apart from the reviewed ones"
                    ));
                }
                _ => {}
            }
            let schema = matches!(family.selection, Selection::Schema { .. });
            if schema != has_schema(family.transport) || schema != family.schema_snapshot.is_some()
            {
                return Err(format!(
                    "families.json: {id}: selection, transport and snapshot disagree"
                ));
            }
            let hold_cases = family.cases.iter().any(|c| c.starts_with(HOLD_CASE_PREFIX));
            match &family.final_answer_hold {
                Some(hold)
                    if family.transport != Transport::AppServer
                        || hold.thread_item_type != HOLD_ITEM
                        || hold.decision_member != HOLD_MEMBER
                        || !hold_cases =>
                {
                    return Err(format!(
                        "families.json: {id}: a final_answer_hold is the App Server's {HOLD_ITEM}.{HOLD_MEMBER}, \
                         with the hold cases"
                    ));
                }
                None if hold_cases => {
                    return Err(format!(
                        "families.json: {id}: hold cases without a final_answer_hold"
                    ));
                }
                _ => {}
            }
        }
        // CR-054: a hold's decision member selects: each family of the hold's transport names it present (the families
        // with the hold) or absent (the others), so no schema selects a holding and a streaming family at once. The two
        // predicates are complements only because the probe reads both through one reader of a variant's members,
        // closed_object() (probe::closed's Index::members_of, DC-S2BP-CLOSED): a variant that is no closed object meets
        // neither, so a schema whose member list cannot be read selects no family.
        for holding in table
            .families
            .iter()
            .filter(|f| f.final_answer_hold.is_some())
        {
            for family in table.of(holding.transport) {
                let Selection::Schema {
                    thread_item_members,
                    thread_item_members_absent,
                    ..
                } = &family.selection
                else {
                    continue;
                };
                let names = |members: &BTreeMap<String, Vec<String>>| {
                    members
                        .get(HOLD_ITEM)
                        .is_some_and(|m| m.iter().any(|m| m == HOLD_MEMBER))
                };
                let (present, absent) = (
                    names(thread_item_members),
                    names(thread_item_members_absent),
                );
                if present == absent || present != family.final_answer_hold.is_some() {
                    return Err(format!(
                        "families.json: {}: its selection must name {HOLD_ITEM}.{HOLD_MEMBER} present (with a \
                         final_answer_hold) or absent (without)",
                        family.id
                    ));
                }
            }
        }
        Ok(table)
    }

    /// The family `id`.
    pub fn family(&self, id: &str) -> Option<&Family> {
        self.families.iter().find(|f| f.id == id)
    }

    /// The families of `transport`.
    pub fn of(&self, transport: Transport) -> impl Iterator<Item = &Family> {
        self.families
            .iter()
            .filter(move |f| f.transport == transport)
    }
}

static TABLE: LazyLock<Result<Table, String>> = LazyLock::new(|| {
    let bytes = crate::compat::embedded(TABLE_PATH)
        .ok_or_else(|| format!("{TABLE_PATH} is not embedded"))?;
    Table::parse(bytes)
});

/// This build's family table (embedded with the suite's definition), or why it cannot be read.
pub fn table() -> Result<&'static Table, &'static str> {
    TABLE.as_ref().map_err(String::as_str)
}

/// The parsed reviewed keys of each family of this build's table, by family id (or why they cannot be read).
static KEYS: LazyLock<BTreeMap<String, Result<std::sync::Arc<keys::Table>, String>>> =
    LazyLock::new(|| {
        table()
            .map(|table| {
                table
                    .families
                    .iter()
                    .map(|f| (f.id.clone(), family_keys(f).map(std::sync::Arc::new)))
                    .collect()
            })
            .unwrap_or_default()
    });

/// The reviewed keys of `family` (embedded, sha256-checked, parsed), or why they cannot be read.
pub fn family_keys(family: &Family) -> Result<keys::Table, String> {
    let keys = resolve(&family.reviewed_keys).and_then(keys::Table::parse)?;
    // ADR-043 decision 3: an authorization and its reviewed table name the same family.
    if keys.family != family.id {
        return Err(format!(
            "{} names family {}, not {}",
            family.reviewed_keys.path, keys.family, family.id
        ));
    }
    Ok(keys)
}

/// The reviewed keys of this build's family `id`: what the runtime guard of a channel granted for it checks every
/// frame against before projection (docs/adr/ADR-043.md decisions 2 and 4).
pub fn reviewed_keys(id: &str) -> Result<std::sync::Arc<keys::Table>, String> {
    match KEYS.get(id) {
        Some(Ok(keys)) => Ok(keys.clone()),
        Some(Err(why)) => Err(why.clone()),
        None => Err(match table() {
            Ok(_) => format!("this build has no family {id}"),
            Err(why) => format!("no family table: {why}"),
        }),
    }
}

/// An embedded file the table names, checked against the sha256 the table records: its bytes, or why not.
pub fn resolve(file: &FileRef) -> Result<&'static [u8], String> {
    let bytes = crate::compat::embedded(&file.path)
        .ok_or_else(|| format!("{} is not embedded in this build", file.path))?;
    let got = sha256_hex(bytes);
    if got != file.sha256 {
        return Err(format!(
            "{} has sha256 {got}, the family table records {}",
            file.path, file.sha256
        ));
    }
    Ok(bytes)
}

/// The families a transport's selection hits, sorted and deduplicated (decision 3): for a schema transport those
/// whose predicate the tested schema satisfied (`schema_hits`, computed by the probe's schema reading; none when there
/// was none), otherwise the transport's active families.
pub fn select(table: &Table, transport: Transport, schema_hits: Option<&[String]>) -> Vec<String> {
    let mut hits: Vec<String> = if has_schema(transport) {
        schema_hits
            .unwrap_or_default()
            .iter()
            .filter(|id| table.family(id).is_some_and(|f| f.transport == transport))
            .cloned()
            .collect()
    } else {
        table
            .of(transport)
            .filter(|f| f.active)
            .map(|f| f.id.clone())
            .collect()
    };
    hits.sort();
    hits.dedup();
    hits
}

/// What the tested App Server schema said for the public groups (computed inside the probe's schema reading, within
/// its budget): the families whose selection predicate it satisfies and, for each, the closed comparison of the
/// reviewed subgraph with the family's snapshot (`schema_closed`); and, for each family with a [`DisplayDecision`]
/// rule (another transport's, of the same implementation), its `display_decision_absent`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SchemaFacts {
    pub hits: Vec<String>,
    pub closed: BTreeMap<String, (Truth, String)>,
    pub display: BTreeMap<String, (Truth, String)>,
}

/// The detail of a selection: `{transport, hits, implementation_sha256, suite_set}`, hits sorted (`[]` for none).
pub fn selection_detail(
    transport: Transport,
    hits: &[String],
    implementation_sha256: &str,
    suite_set: &str,
) -> String {
    serde_json::json!({
        "transport": transport_name(transport),
        "hits": hits,
        "implementation_sha256": implementation_sha256,
        "suite_set": suite_set,
    })
    .to_string()
}

/// The name of a public case.
pub fn case_name(transport: Transport, family: &str, case: &str) -> String {
    format!("{PREFIX}{}/{family}/{case}", transport_name(transport))
}

fn result(case: String, truth: Truth, detail: impl Into<String>) -> CaseResult {
    CaseResult {
        case,
        status: match truth {
            Truth::Yes => SuiteStatus::Pass,
            Truth::No => SuiteStatus::Fail,
            Truth::Unknown => SuiteStatus::NotRun,
        },
        findings: vec![Finding::new(Part::Public, truth, detail)],
    }
}

/// The public group of `transport` for the tested implementation (`implementation_sha256`) under `suite_set`, with the
/// schema facts of its probe (schema transports): the selection, then each required case of the selected family in
/// the table's order; with no unique family only `public_stream/<transport>/_unselected/family_selection` NOT_RUN.
pub fn group(
    transport: Transport,
    facts: Option<&SchemaFacts>,
    implementation_sha256: &str,
    suite_set: &str,
) -> Vec<CaseResult> {
    group_in(table(), transport, facts, implementation_sha256, suite_set)
}

/// [`group`] with the table given (a test's).
pub fn group_in(
    table: Result<&Table, &str>,
    transport: Transport,
    facts: Option<&SchemaFacts>,
    implementation_sha256: &str,
    suite_set: &str,
) -> Vec<CaseResult> {
    let unselected = |detail: String| {
        vec![result(
            case_name(transport, SENTINEL, FAMILY_SELECTION),
            Truth::Unknown,
            detail,
        )]
    };
    let table = match table {
        Ok(table) => table,
        Err(why) => return unselected(format!("no family table: {why}")),
    };
    let hits = select(table, transport, facts.map(|f| f.hits.as_slice()));
    let detail = selection_detail(transport, &hits, implementation_sha256, suite_set);
    let [id] = hits.as_slice() else {
        return unselected(detail);
    };
    let Some(family) = table.family(id) else {
        return unselected(detail);
    };
    family_cases(family, facts, detail, resolve(&family.public_fixture))
}

fn load_fixture(family: &Family, bytes: &[u8]) -> Result<PublicFixture, String> {
    let fixture: PublicFixture = serde_json::from_slice(bytes)
        .map_err(|e| format!("{}: {e}", family.public_fixture.path))?;
    if fixture.family != family.id || !fixture.synthetic {
        return Err(format!(
            "{} is not the synthetic fixture of {}",
            family.public_fixture.path, family.id
        ));
    }
    if fixture
        .stdout_cases
        .keys()
        .any(|name| fixture.cases.contains_key(name))
    {
        return Err("a fixture name occurs in both cases and stdout_cases".into());
    }
    Ok(fixture)
}

fn family_cases(
    family: &Family,
    facts: Option<&SchemaFacts>,
    detail: String,
    bytes: Result<&[u8], String>,
) -> Vec<CaseResult> {
    let transport = family.transport;
    let fixture = bytes.and_then(|bytes| load_fixture(family, bytes));
    let keys = family_keys(family);
    family
        .cases
        .iter()
        .map(|case| {
            let name = case_name(transport, &family.id, case);
            let (truth, why) = match case.as_str() {
                FAMILY_SELECTION => (Truth::Yes, detail.clone()),
                "schema_closed" => match facts.and_then(|f| f.closed.get(&family.id)) {
                    Some((truth, why)) => (*truth, why.clone()),
                    None => (
                        Truth::Unknown,
                        "the probe compared no schema for this family".to_owned(),
                    ),
                },
                DISPLAY_DECISION_ABSENT => match facts.and_then(|f| f.display.get(&family.id)) {
                    Some((truth, why)) => (*truth, why.clone()),
                    None => (
                        Truth::Unknown,
                        "the probe read no App Server schema of this implementation: whether it makes a final-answer \
                         display decision this transport drops is not known"
                            .to_owned(),
                    ),
                },
                "reviewed_keys" => match (&keys, &fixture) {
                    (Ok(keys), Ok(fixture)) => reviewed_keys_case(keys, fixture),
                    (Err(why), _) | (_, Err(why)) => (Truth::Unknown, why.clone()),
                },
                _ => match &fixture {
                    Ok(fixture) => match fixture.cases.get(case) {
                        Some(cased) => run_case(family, cased),
                        None if fixture.stdout_cases.contains_key(case) => run_stdout_case(family, &fixture.stdout_cases[case]),
                        None => (
                            Truth::Unknown,
                            format!("the family's fixture has no case {case}"),
                        ),
                    },
                    Err(why) => (Truth::Unknown, why.clone()),
                },
            };
            result(name, truth, why)
        })
        .collect()
}

/// A family's synthetic public fixture (`crates/hoh-agents/src/compat/fixtures/public/<family>.json`): per case the
/// frames with their receive offsets and the expected parts, written by hand from the frames and the field table.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PublicFixture {
    pub synthetic: bool,
    pub family: String,
    /// The recordings whose shapes the frames follow, by path (their hashes are in the family table).
    pub derived_from: Vec<String>,
    pub cases: BTreeMap<String, FixtureCase>,
    #[serde(default)]
    stdout_cases: BTreeMap<String, StdoutCase>,
    /// The reviewed_keys case's probes: frames the table must accept and frames it must report.
    #[serde(default)]
    pub reviewed_keys: KeyProbes,
}

/// Raw JSON lines, expanded once before the real reader sees them. Grants
/// bind completion receive offsets to start offsets (null means refusal).
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct StdoutCase {
    about: String,
    stdout: Vec<String>,
    fill: BTreeMap<String, (String, usize)>,
    tamper: Option<usize>,
    grants: BTreeMap<u64, Option<u64>>,
    expected: Vec<StdoutExpectedPart>,
}

/// Keep the ordinary fixture's strict fields separate from byte counts and
/// large-body digests. An omitted field retains its ordinary neutral value.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct StdoutExpectedPart {
    fields: ExpectedPart,
    // The full digest as 32 bytes. Embedded fixtures carry no long
    // identifier strings or credential-shaped examples (ADR-030).
    text_sha256: Option<[u8; 32]>,
    text_bytes: Option<u64>,
    withheld_bytes: Option<u64>,
}

impl StdoutCase {
    fn filled(&self) -> Result<String, String> {
        let mut raw = String::new();
        for line in &self.stdout {
            let mut rest = line.as_str();
            while let Some((before, after)) = rest.split_once("{{") {
                raw.push_str(before);
                let (name, tail) = after.split_once("}}").ok_or("unfinished placeholder")?;
                let (text, count) = self.fill.get(name).ok_or("missing fill")?;
                raw.push_str(&text.repeat(*count));
                rest = tail;
            }
            raw.push_str(rest);
            raw.push('\n');
        }
        Ok(raw)
    }
}

/// The input is a slice: FrameReader's only suspensions are its cooperative
/// yields. Polling synchronously also works inside an existing Tokio runtime.
fn stdout_parts(family: &Family, case: &StdoutCase) -> Result<Vec<PublicPart>, String> {
    use crate::codex::app_server::{REDUCE, SKIP};
    use crate::frame::{FRAME_LIMIT, FrameReader, READ_CHUNK};
    use crate::process::{self, MemoryRawCopy};
    use crate::public_stream::reread::Step;
    use std::sync::Arc;
    use std::task::{Context, Poll, Waker};

    let raw = case.filled()?;
    let mut bytes = raw.as_bytes().to_vec();
    if let Some(at) = case.tamper {
        *bytes.get_mut(at).ok_or("tamper outside raw copy")? ^= 1;
    }
    let copy = Arc::new(MemoryRawCopy::new(&bytes));
    let mut reader = FrameReader::new(raw.as_bytes(), FRAME_LIMIT, READ_CHUNK)
        .reducing(REDUCE)
        .skipping(SKIP);
    let mode = mode_of(family.transport);
    let mut normalizer = Normalizer::for_family(mode, Arc::new(family_keys(family)?), family, true);
    let mut grants = case.grants.clone();
    let mut parts = Vec::new();
    let mut settled = false;
    let mut seq = 0;
    let mut cx = Context::from_waker(Waker::noop());
    loop {
        let frame = {
            let mut next = std::pin::pin!(tokio::task::unconstrained(reader.next()));
            // Two yields per raw chunk suffice for read + reduction. A
            // refusal to finish is a fixture error, never a passing prefix.
            (0..(4 * raw.len().div_ceil(READ_CHUNK) + 8))
                .find_map(|_| match next.as_mut().poll(&mut cx) {
                    Poll::Ready(result) => Some(result),
                    Poll::Pending => None,
                })
                .ok_or("in-memory frame stalled")?
                .map_err(|e| e.to_string())?
        };
        let Some(frame) = frame else { break };
        let parsed = process::parse_frame(&frame);
        let proposal = parsed
            .as_ref()
            .ok()
            .and_then(|v| process::candidate(&normalizer, &frame, v, seq));
        let grant = match (proposal, grants.remove(&seq)) {
            (None, None) | (Some(_), Some(None)) => None,
            (Some(proposal), Some(Some(start))) if proposal.start_seq == start => {
                Some(proposal.granted(copy.clone()))
            }
            _ => return Err(format!("unexpected proposal or answer at {seq}")),
        };
        let (batch, _, job) = process::normalise_parsed(
            &mut normalizer,
            mode,
            parsed,
            matches!(frame, crate::frame::Frame::Reduced { .. }),
            seq,
            &mut settled,
            grant,
        );
        parts.extend(batch);
        if let Some(job) = job {
            let mut job = job.begin();
            loop {
                match job.step() {
                    Step::Continue(None) => (),
                    Step::Continue(Some(offer)) => parts.push(offer.sent(&mut job)),
                    Step::Break(()) => break,
                }
            }
        }
        seq += 1;
    }
    if !grants.is_empty() {
        return Err("unused driver answers".into());
    }
    parts.extend(normalizer.flush());
    if !settled {
        parts.push(crate::public_stream::gap(
            mode,
            seq,
            "native_stream_unfinished",
        ));
    }
    Ok(parts)
}

fn compare_stdout(case: &StdoutCase, parts: &[PublicPart]) -> (Truth, String) {
    if parts.len() != case.expected.len() || parts.is_empty() {
        return (
            Truth::No,
            format!(
                "{}: {} parts, expected {}",
                case.about,
                parts.len(),
                case.expected.len()
            ),
        );
    }
    for (index, (got, expected)) in parts.iter().zip(&case.expected).enumerate() {
        let mut want = PublicPart::from(expected.fields.clone());
        want.withheld_bytes = expected.withheld_bytes;
        if let Some(hash) = expected.text_sha256 {
            if !want.text.is_empty() || Sha256::digest(got.text.as_bytes())[..] != hash {
                return (Truth::No, format!("{}: text digest at {index}", case.about));
            }
            want.text.clone_from(&got.text);
        }
        if expected
            .text_bytes
            .is_some_and(|n| n != got.text.len() as u64)
            || *got != want
        {
            return (Truth::No, format!("{}: part {index} differs", case.about));
        }
    }
    (
        Truth::Yes,
        format!("{} parts as expected: {}", parts.len(), case.about),
    )
}

fn run_stdout_case(family: &Family, case: &StdoutCase) -> (Truth, String) {
    match stdout_parts(family, case) {
        Ok(parts) => compare_stdout(case, &parts),
        Err(why) => (Truth::No, why),
    }
}

/// One case of a public fixture.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FixtureCase {
    pub about: String,
    pub frames: Vec<(u64, Value)>,
    pub expected: Vec<ExpectedPart>,
}

/// The reviewed_keys case's probes.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KeyProbes {
    #[serde(default)]
    pub accept: Vec<Value>,
    #[serde(default)]
    pub reject: Vec<Value>,
}

/// An expected part: every field of [`PublicPart`], those left out being the neutral value (`part` 0, `stream`
/// "text", `first_offset` 0, no option, `false`, empty text); compared as a whole part.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExpectedPart {
    pub native_stream: String,
    pub native_item_id: String,
    #[serde(default)]
    pub part: u64,
    pub received_offset: u64,
    pub block_key: String,
    #[serde(default = "text_stream")]
    pub stream: String,
    #[serde(default)]
    pub first_offset: u64,
    pub kind: PublicKind,
    #[serde(default)]
    pub speaker: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub activity: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub usage: Option<PublicUsage>,
    #[serde(default)]
    pub redacted: bool,
    #[serde(default)]
    pub complete: bool,
    #[serde(default)]
    pub frame_kind: Option<String>,
    #[serde(default)]
    pub count: Option<u64>,
    #[serde(default)]
    pub input_id: Option<String>,
}

fn text_stream() -> String {
    "text".to_owned()
}

impl From<ExpectedPart> for PublicPart {
    fn from(e: ExpectedPart) -> Self {
        PublicPart {
            native_stream: e.native_stream,
            native_item_id: e.native_item_id,
            part: e.part,
            received_offset: e.received_offset,
            block_key: e.block_key,
            stream: e.stream,
            first_offset: e.first_offset,
            kind: e.kind,
            speaker: e.speaker,
            name: e.name,
            text: e.text,
            activity: e.activity,
            model: e.model,
            usage: e.usage,
            redacted: e.redacted,
            complete: e.complete,
            frame_kind: e.frame_kind,
            count: e.count,
            withheld_bytes: None,
            input_id: e.input_id,
        }
    }
}

/// What the production normaliser core makes of `frames` for `family`: its mapping behind the runtime guard of the
/// family's reviewed keys (docs/adr/ADR-043.md decisions 2 and 4, the same core a granted channel runs), each frame fed
/// at its offset, then the stream's end (`flush`). Without readable reviewed keys there is no guarded core: why not.
pub fn normalise(family: &Family, frames: &[(u64, Value)]) -> Result<Vec<PublicPart>, String> {
    let keys = family_keys(family)?;
    let mut normaliser = Normalizer::for_family(
        mode_of(family.transport),
        std::sync::Arc::new(keys),
        family,
        false,
    );
    let mut parts = Vec::new();
    for (offset, frame) in frames {
        parts.extend(normaliser.feed(frame, *offset));
    }
    parts.extend(normaliser.flush());
    Ok(parts)
}

/// One fixture case: the normalised parts against the expected ones, every field, in order. Equal: yes; else no, with
/// the first difference; no guarded core (unreadable reviewed keys): unknown.
pub fn run_case(family: &Family, case: &FixtureCase) -> (Truth, String) {
    let got = match normalise(family, &case.frames) {
        Ok(got) => got,
        Err(why) => return (Truth::Unknown, why),
    };
    let want: Vec<PublicPart> = case
        .expected
        .iter()
        .cloned()
        .map(PublicPart::from)
        .collect();
    if got == want {
        return (
            Truth::Yes,
            format!("{} part(s) as expected: {}", got.len(), case.about),
        );
    }
    let at = got
        .iter()
        .zip(&want)
        .position(|(g, w)| g != w)
        .unwrap_or(got.len().min(want.len()));
    (
        Truth::No,
        format!(
            "{}: {} part(s), {} expected; first difference at {at}: got {:?}, expected {:?}",
            case.about,
            got.len(),
            want.len(),
            got.get(at),
            want.get(at)
        ),
    )
}

/// The reviewed_keys case: the table is well formed (parsed), every frame of the family's fixture passes the check
/// except the `unknown` case's, each of which must be reported as a frame the table does not cover (T11S1C-102), and
/// the `malformed` case's, each of which must be reported as a shape the table reviews otherwise (a missing required
/// member, another type, an unreviewed key or variant: docs/adr/ADR-043.md decision 4), every `accept` probe passes
/// and every `reject` probe is reported; with no probes on either side it cannot tell.
pub fn reviewed_keys_case(table: &keys::Table, fixture: &PublicFixture) -> (Truth, String) {
    let mut problems = Vec::new();
    for (name, case) in &fixture.stdout_cases {
        let raw = match case.filled() {
            Ok(raw) => raw,
            Err(why) => {
                problems.push(format!("{name}: {why}"));
                continue;
            }
        };
        for (offset, line) in raw.lines().enumerate() {
            match serde_json::from_str(line) {
                Ok(frame) if table.check(&frame).is_empty() => {}
                _ => problems.push(format!("{name} stdout line {offset} outside the review")),
            }
        }
    }
    for (name, case) in &fixture.cases {
        for (offset, frame) in &case.frames {
            let found = table.check(frame);
            if name == "unknown" {
                if !found
                    .iter()
                    .any(|f| matches!(f, keys::Finding::Frame { .. }))
                {
                    problems.push(format!(
                        "{name} frame at {offset} is not reported as an uncovered frame: {found:?}"
                    ));
                }
            } else if name == "malformed" {
                if !found
                    .iter()
                    .any(|f| !matches!(f, keys::Finding::Frame { .. }))
                {
                    problems.push(format!(
                        "{name} frame at {offset} is not reported as a shape outside the review: {found:?}"
                    ));
                }
            } else if !found.is_empty() {
                problems.push(format!("{name} frame at {offset}: {found:?}"));
            }
        }
    }
    for (i, frame) in fixture.reviewed_keys.accept.iter().enumerate() {
        let found = table.check(frame);
        if !found.is_empty() {
            problems.push(format!("accept probe {i}: {found:?}"));
        }
    }
    for (i, frame) in fixture.reviewed_keys.reject.iter().enumerate() {
        if table.check(frame).is_empty() {
            problems.push(format!("reject probe {i} was not reported"));
        }
    }
    if !problems.is_empty() {
        return (Truth::No, problems.join("; "));
    }
    if fixture.reviewed_keys.accept.is_empty() || fixture.reviewed_keys.reject.is_empty() {
        return (
            Truth::Unknown,
            "the fixture has no accept or no reject probe".to_owned(),
        );
    }
    (
        Truth::Yes,
        format!(
            "every fixture frame within the reviewed keys; {} accept and {} reject probes hold",
            fixture.reviewed_keys.accept.len(),
            fixture.reviewed_keys.reject.len()
        ),
    )
}

/// A transport's public group as the manifest records it, summarised from the `{case, status}` list alone (decision 1:
/// restart reads the same set, never a summary boolean).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Summary {
    pub transport: Transport,
    /// The selected family, when the record names exactly one of this build's.
    pub family: Option<String>,
    pub status: SuiteStatus,
    /// Required cases without a record.
    pub missing: Vec<String>,
    pub failed: Vec<String>,
    pub not_run: Vec<String>,
    /// Why the record cannot be trusted, if so (the sentinel, no or several families, a family this build does not
    /// have, a case twice, a case the family does not require).
    pub why: Option<String>,
}

/// Summarise `transport`'s public group from `cases` with this build's table.
pub fn summarize(cases: &[SuiteCase], transport: Transport) -> Summary {
    summarize_in(table(), cases, transport)
}

/// [`summarize`] with the table given. PASS only when exactly one known family's every required case is recorded
/// once and PASS; FAIL when a required case FAILs (and the record is otherwise consistent); NOT_RUN otherwise.
pub fn summarize_in(
    table: Result<&Table, &str>,
    cases: &[SuiteCase],
    transport: Transport,
) -> Summary {
    let mut summary = Summary {
        transport,
        family: None,
        status: SuiteStatus::NotRun,
        missing: Vec::new(),
        failed: Vec::new(),
        not_run: Vec::new(),
        why: None,
    };
    let prefix = format!("{PREFIX}{}/", transport_name(transport));
    let mut recorded: Vec<(&str, &str, SuiteStatus)> = Vec::new();
    for case in cases {
        if let Some(rest) = case.case.strip_prefix(&prefix) {
            match rest.split_once('/') {
                Some((family, name)) if !name.contains('/') => {
                    recorded.push((family, name, case.status))
                }
                _ => {
                    summary.why = Some(format!("malformed public case {:?}", case.case));
                    return summary;
                }
            }
        }
    }
    let families: BTreeSet<&str> = recorded.iter().map(|(f, _, _)| *f).collect();
    if families.contains(SENTINEL) {
        summary.why = Some("no unique family was selected".to_owned());
        if families.len() > 1 {
            summary.why = Some("the record names the sentinel and a family".to_owned());
        }
        return summary;
    }
    let [family_id] = families.iter().copied().collect::<Vec<_>>()[..] else {
        summary.why = Some(match families.len() {
            0 => "no public case is recorded".to_owned(),
            _ => format!("the record names several families: {families:?}"),
        });
        return summary;
    };
    let table = match table {
        Ok(table) => table,
        Err(why) => {
            summary.why = Some(format!("no family table: {why}"));
            return summary;
        }
    };
    let Some(family) = table.family(family_id).filter(|f| f.transport == transport) else {
        summary.why = Some(format!(
            "this build has no {family_id} family for the transport"
        ));
        return summary;
    };
    let mut by_case: BTreeMap<&str, SuiteStatus> = BTreeMap::new();
    for (_, name, status) in &recorded {
        if by_case.insert(name, *status).is_some() {
            summary.why = Some(format!("case {name} is recorded more than once"));
            return summary;
        }
        if !family.cases.iter().any(|c| c == name) {
            summary.why = Some(format!("case {name} is not one {family_id} requires"));
            return summary;
        }
    }
    summary.family = Some(family.id.clone());
    for case in &family.cases {
        match by_case.get(case.as_str()) {
            None => summary.missing.push(case.clone()),
            Some(SuiteStatus::Fail) => summary.failed.push(case.clone()),
            Some(SuiteStatus::NotRun) => summary.not_run.push(case.clone()),
            Some(SuiteStatus::Pass) => {}
        }
    }
    summary.status = if !summary.failed.is_empty() {
        SuiteStatus::Fail
    } else if summary.missing.is_empty() && summary.not_run.is_empty() {
        SuiteStatus::Pass
    } else {
        SuiteStatus::NotRun
    };
    summary
}

/// Why a recorded group short of PASS is unsupported when its `display_decision_absent` is what failed or was not
/// run (the diagnosis names the reason, M4-T11 S2-b3 fix 1); `None` otherwise.
pub fn display_why(summary: &Summary) -> Option<String> {
    let listed = |cases: &[String]| cases.iter().any(|c| c == DISPLAY_DECISION_ABSENT);
    if listed(&summary.failed) {
        Some(format!(
            "{} drops the final-answer display decision (show, hide with a replacement, block) this implementation \
             makes, so a hidden or blocked answer's text would be published (docs/adr/ADR-043.md decision 4; \
             {DISPLAY_DECISION_ABSENT} FAIL)",
            transport_name(summary.transport)
        ))
    } else if listed(&summary.not_run) || listed(&summary.missing) {
        Some(format!(
            "that this implementation makes no final-answer display decision {} would drop is not proven \
             (docs/adr/ADR-043.md decision 4; {DISPLAY_DECISION_ABSENT} NOT_RUN or missing)",
            transport_name(summary.transport)
        ))
    } else {
        None
    }
}

/// Whether `case` is a public case (any transport): never a core case of the verdict.
pub fn is_public(case: &str) -> bool {
    case.starts_with(PREFIX)
}

/// The families and frame registries a replay fixture declares (CR049-204/303): the family of `transport` that lists
/// `path`, after checking the declared transport, a reference version of the family and the embedded bytes' sha256;
/// otherwise why the fixture cannot be replayed by a declared family.
pub fn declared_family<'a>(
    table: &'a Table,
    transport: Transport,
    path: &str,
    bytes: &[u8],
) -> Result<&'a Family, String> {
    let mut declared = table
        .families
        .iter()
        .flat_map(|f| f.fixtures.iter().map(move |x| (f, x)))
        .filter(|(_, x)| x.path == path);
    let Some((family, fixture)) = declared.next() else {
        return Err(format!("no family declares {path}"));
    };
    if declared.next().is_some() {
        return Err(format!("several families declare {path}"));
    }
    if family.transport != transport || fixture.transport != transport {
        return Err(format!(
            "{path} is declared for {} by {}, replayed as {}",
            transport_name(fixture.transport),
            family.id,
            transport_name(transport)
        ));
    }
    if !family
        .reference_versions
        .iter()
        .any(|r| r.version == fixture.reference_version)
    {
        return Err(format!(
            "{path}'s reference version {} is not one of {}'s",
            fixture.reference_version, family.id
        ));
    }
    let got = sha256_hex(bytes);
    if got != fixture.sha256 {
        return Err(format!(
            "{path} has sha256 {got}, {} declares {}",
            family.id, fixture.sha256
        ));
    }
    Ok(family)
}
