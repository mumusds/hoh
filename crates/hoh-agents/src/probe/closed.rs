//! `probe::closed` (docs/adr/ADR-043.md decision 2, the closed comparison of the Codex App Server, CR049-100/205/400): inside the probe's
//! schema reading, with its budget, which App Server families the tested `ServerNotification.json` selects (decision 3)
//! and, for each, whether the reviewed subgraph it describes equals the family's reviewed snapshot. The file is indexed
//! once: every branch of the root `oneOf` by its `method` and every variant of `ThreadItem` by its `type`, each tagged
//! by an `enum` of one string, a step per branch; a branch tagged otherwise leaves the file unread (no family selected),
//! a name with several branches leaves the comparison undecided. The subgraph is every root keyword but the draft, the
//! definitions and the branches (`envelope`), the branch of every mapped method (`method/<m>`), `ThreadItem` without
//! its variants (`def/ThreadItem`) and each mapped variant (`item/<type>`), and every definition they reference,
//! transitively (`def/<name>`), walked with a visited set (cycles end) and a step per node and element. Every keyword of
//! a schema object is either walked, followed or compared ([`TRAVERSED`]) or an annotation dropped at schema-node level
//! ([`ANNOTATIONS`]); property names (`properties` keys) are never touched, and any other keyword leaves the comparison
//! undecided. Any member added, removed or changed, an unresolved reference or a spent budget leaves the case undecided
//! (NOT_RUN): a schema that still accepts the old frames proves nothing about a new member's meaning (T11S1C-100).

use super::*;
use crate::compat::public::{self, DisplayDecision, SchemaFacts, Selection, Table};
use serde_json::{Map, Value};
use std::collections::BTreeSet;
use std::rc::Rc;

/// How the comparison reads a keyword of a schema object.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Read {
    /// A map of names to schemas (`properties`): each schema walked, the names kept as written.
    Names,
    /// One schema, walked.
    One,
    /// A list of schemas, each walked.
    List,
    /// A reference `#/definitions/<name>`: kept as written and followed.
    Ref,
    /// A value that is no schema: compared as written.
    Compared,
}

/// Every keyword the closed comparison recognises in a schema object of the reviewed subgraph, with how it is read; the
/// other recognised set is [`ANNOTATIONS`]. The compared keywords beyond `type`, `enum`, `const` and `required` are the
/// constraints and the default the reviewed 0.166.0 subgraph carries (`default`, `format`, `minimum`, `minLength`):
/// compared, never dropped (CR049-400). Any other keyword (`patternProperties`, `not`, `if`/`then`/`else`,
/// `dependentSchemas`, `unevaluated*`, `prefixItems`, anything unknown) leaves the comparison undecided: what is not
/// walked could reference a definition that changes unseen (T11S1C-100).
const TRAVERSED: [(&str, Read); 15] = [
    ("properties", Read::Names),
    ("items", Read::One),
    ("additionalProperties", Read::One),
    ("anyOf", Read::List),
    ("oneOf", Read::List),
    ("allOf", Read::List),
    ("$ref", Read::Ref),
    ("type", Read::Compared),
    ("enum", Read::Compared),
    ("const", Read::Compared),
    ("required", Read::Compared),
    ("default", Read::Compared),
    ("format", Read::Compared),
    ("minimum", Read::Compared),
    ("minLength", Read::Compared),
];

/// The annotations, dropped from schema objects only: a `properties` map's names are never touched (CR049-400).
const ANNOTATIONS: [&str; 2] = ["description", "title"];

/// The root keywords of `ServerNotification.json` outside the `envelope` node: the draft (draft-07 or absent), the
/// definitions (reached through references) and the method branches (a node each). Every other root keyword is the
/// envelope's.
const OUTSIDE_ENVELOPE: [&str; 3] = ["$schema", "definitions", "oneOf"];

const SPENT: &str = "the schema was not compared within the probe's budget";

/// The keywords [`display_decision`] reads on the `ThreadItem` variant (S2B3-R-350): an object schema whose members
/// are its `properties`, `required` naming some of them.
const VARIANT_SHAPE: [&str; 3] = ["properties", "required", "type"];

/// The draft-07 annotations whose value is neither a schema nor an instance (`title`, `description`, `readOnly`,
/// `writeOnly`, and `$comment`, which validation ignores): they add, allow and forbid no member. `default` and
/// `examples` are annotations too but hold instances, which can name a member `properties` does not describe: like
/// every other keyword they leave the rule undecided.
const VARIANT_ANNOTATIONS: [&str; 5] =
    ["$comment", "description", "readOnly", "title", "writeOnly"];

/// The members of `definitions.ThreadItem`'s own object beside its `oneOf` (its base object) that the review decided,
/// shared by every variant (S2BP-R-400): each recorded export (0.166.0, 0.171.0, 0.174.0, 0.177.3) has exactly these,
/// the item's timestamps. A base member outside them could be every variant's (a display decision among them), so it
/// is read as a change the review did not decide.
const THREAD_ITEM_BASE: [&str; 2] = ["completedAtMs", "startedAtMs"];

fn read_of(keyword: &str) -> Option<Read> {
    TRAVERSED
        .iter()
        .find(|(name, _)| *name == keyword)
        .map(|(_, read)| *read)
}

/// The JSON type of a value, for a reason.
fn json_type(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "a boolean",
        Value::Number(_) => "a number",
        Value::String(_) => "a string",
        Value::Array(_) => "a list",
        Value::Object(_) => "an object",
    }
}

/// A family's reviewed snapshot (`schema_snapshot`): the roots it was extracted from, the normalised nodes, and the
/// reviewed split of each object path's properties.
#[derive(Debug, serde::Deserialize)]
struct Snapshot {
    family: String,
    methods: Vec<String>,
    thread_item_types: Vec<String>,
    nodes: BTreeMap<String, Value>,
    classification: BTreeMap<String, Split>,
}

#[derive(Debug, serde::Deserialize)]
struct Split {
    mapped: Vec<String>,
    reviewed_ignored: Vec<String>,
}

/// The branches of a discriminated `oneOf` by their tag, in file order.
type Tagged<'a> = BTreeMap<&'a str, Vec<&'a Value>>;

/// The method branches of the root `oneOf` and the variants of `ThreadItem`, every one read (T11S1C-100, -104).
struct Index<'a> {
    methods: Tagged<'a>,
    items: Tagged<'a>,
}

/// The branches of the list `list` (absent: none) by the one string of their `properties.<tag>.enum`, a step each;
/// `Err` for a list that is no list, a branch tagged otherwise (a `$ref`, a `const`, several names or none) or a spent
/// budget.
fn tagged<'a>(list: &'a Value, tag: &str, what: &str, work: &Work) -> Result<Tagged<'a>, String> {
    let mut out = Tagged::new();
    let branches = match list {
        Value::Null => return Ok(out),
        Value::Array(branches) => branches,
        other => return Err(format!("{what} is {}, not a list", json_type(other))),
    };
    for (i, branch) in branches.iter().enumerate() {
        if !work.spend(1) {
            return Err(SPENT.to_owned());
        }
        let Some([Value::String(name)]) = branch["properties"][tag]["enum"]
            .as_array()
            .map(Vec::as_slice)
        else {
            return Err(format!(
                "{what} branch {i} is not tagged by a {tag} enum of one string"
            ));
        };
        out.entry(name.as_str()).or_default().push(branch);
    }
    Ok(out)
}

impl<'a> Index<'a> {
    /// Index `file`; `Err` when it is no object, a branch is not tagged as the index reads it, or the budget is spent.
    fn of(file: &'a Value, work: &Work) -> Result<Index<'a>, String> {
        if !file.is_object() {
            return Err(format!(
                "ServerNotification.json is {}, not an object",
                json_type(file)
            ));
        }
        let methods = tagged(
            &file["oneOf"],
            "method",
            "ServerNotification.json's oneOf",
            work,
        )?;
        let items = match &file["definitions"]["ThreadItem"] {
            Value::Null => Tagged::new(),
            Value::Object(item) => {
                thread_item_base(item)?;
                tagged(
                    item.get("oneOf").unwrap_or(&Value::Null),
                    "type",
                    "ThreadItem's oneOf",
                    work,
                )?
            }
            other => {
                return Err(format!(
                    "ThreadItem is {}, not a schema object",
                    json_type(other)
                ));
            }
        };
        Ok(Index { methods, items })
    }

    /// The members of every `ThreadItem` variant of type `t`, each read through [`closed_object`] (DC-S2BP-CLOSED, the
    /// class of S2B3-R-350: every reader of a variant's members): `None` when `ThreadItem` has no such variant, `Err`
    /// naming the first variant that is no closed object (a keyword beside its `properties` could add or allow a member
    /// that `properties` does not list, so no member is read from it).
    fn members_of(&self, t: &str) -> Option<Result<Vec<&'a Map<String, Value>>, String>> {
        let variants = self.items.get(t)?;
        Some(
            variants
                .iter()
                .map(|v| closed_object(v).map_err(|why| format!("ThreadItem {t} {why}")))
                .collect(),
        )
    }

    /// Whether the file satisfies a family's selection predicate ([`Selection::Schema`]): it lists every method of
    /// `methods` and none of `absent`, `ThreadItem` has every variant of `types`, every variant of each type of
    /// `members` and of `members_absent` is a closed object ([`Index::members_of`], DC-S2BP-CLOSED), a variant of each
    /// type of `members` lists each of its members in its `properties`, and no variant of each type of
    /// `members_absent` lists any of its members there: on closed variants the exact complement, so one schema meets
    /// either predicate, never both; a variant that is no closed object meets neither (no family; whatever else a
    /// closed variant holds is the closed comparison's, which stays undecided on it).
    fn selects(
        &self,
        methods: &[String],
        absent: &[String],
        types: &[String],
        members: &BTreeMap<String, Vec<String>>,
        members_absent: &BTreeMap<String, Vec<String>>,
    ) -> bool {
        methods
            .iter()
            .all(|m| self.methods.contains_key(m.as_str()))
            && absent
                .iter()
                .all(|m| !self.methods.contains_key(m.as_str()))
            && types.iter().all(|t| self.items.contains_key(t.as_str()))
            && members.iter().all(|(t, names)| match self.members_of(t) {
                Some(Ok(variants)) => names
                    .iter()
                    .all(|name| variants.iter().any(|p| p.contains_key(name.as_str()))),
                _ => false,
            })
            && members_absent
                .iter()
                .all(|(t, names)| match self.members_of(t) {
                    Some(Ok(variants)) => variants
                        .iter()
                        .all(|p| names.iter().all(|name| !p.contains_key(name.as_str()))),
                    _ => false,
                })
    }
}

/// The facts of the tested `ServerNotification.json` (`notifications`, as written) for the public groups, within
/// `work`. The file is indexed once for every family: past the budget, or with a branch the index cannot tag, no family
/// is selected (never fewer than the predicates would select, T11S1C-104).
pub(super) fn facts(table: &Table, notifications: &Value, work: &Work) -> SchemaFacts {
    let index = match Index::of(notifications, work) {
        Ok(index) => index,
        Err(why) => {
            // T11S1C-302: an unreadable index has no family hits, so selection records ADR-043 decision 1's
            // fixed _unselected/family_selection NOT_RUN, just as zero matches do. SchemaFacts does not carry
            // a separate selection error; the index reason is retained only for display_decision_absent below.
            // Do not interpret the empty hit set as evidence that the schema was successfully compared.
            return SchemaFacts {
                display: displays(table, |_| {
                    (
                        Truth::Unknown,
                        format!("ServerNotification.json was not indexed: {why}"),
                    )
                }),
                ..SchemaFacts::default()
            };
        }
    };
    let mut hits = Vec::new();
    for family in table.of(Transport::AppServer) {
        if let Selection::Schema {
            file,
            methods,
            methods_absent,
            thread_item_types,
            thread_item_members,
            thread_item_members_absent,
        } = &family.selection
            && file == "ServerNotification.json"
            && index.selects(
                methods,
                methods_absent,
                thread_item_types,
                thread_item_members,
                thread_item_members_absent,
            )
        {
            hits.push(family.id.clone());
        }
    }
    hits.sort();
    hits.dedup();
    let closed = hits
        .iter()
        .filter_map(|id| table.family(id))
        .map(|family| (family.id.clone(), compare(family, notifications, work)))
        .collect();
    let display = displays(table, |rule| {
        display_decision(rule, &index, notifications, work)
    });
    SchemaFacts {
        hits,
        closed,
        display,
    }
}

/// Each family with a display decision rule on `ServerNotification.json` (another transport's, of the same
/// implementation: codex exec), with `judge`'s verdict of its `display_decision_absent`.
fn displays(
    table: &Table,
    judge: impl Fn(&DisplayDecision) -> (Truth, String),
) -> BTreeMap<String, (Truth, String)> {
    table
        .families
        .iter()
        .filter_map(|family| {
            let rule = family.display_decision.as_ref()?;
            let verdict = match rule.file == "ServerNotification.json" {
                true => judge(rule),
                false => (
                    Truth::Unknown,
                    format!("the probe reads no {} for a display decision", rule.file),
                ),
            };
            Some((family.id.clone(), verdict))
        })
        .collect()
}

/// `display_decision_absent` from the indexed schema (M4-T11 S2-b3 fix 1): the members of the one `ThreadItem` variant
/// `rule.thread_item_type`, read only from a closed object variant ([`Index::members_of`], S2B3-R-350, DC-S2BP-CLOSED:
/// any keyword that could add or allow a member the rule does not read leaves it unknown). A decision member present: no (the transport
/// drops a decision the implementation makes); otherwise a member outside the reviewed ones, or no single such
/// variant: unknown. Only reviewed members would be yes, and then only when no decision member is a property name
/// anywhere in those members' normalised subgraphs or on the one `item/completed` notification (S2B3-R-351: a `$ref`
/// is followed, so a decision nested in `MessagePhase` or on `ItemCompletedNotification` is seen). A schema that
/// walk cannot normalise, an unresolved reference, a reference chain longer than [`REF_DEPTH`], or several
/// `item/completed` branches is unknown: absence is not proved. A missing `item/completed` branch is not a decision.
/// Nested property names that are not decision members are not unreviewed here; that comparison stays the App Server's
/// `schema_closed`. A decision member named in a walked schema's `required` is seen too (LOW16-R-103); the subgraphs of
/// `ThreadItem`'s base members, every variant's (S2BP-R-400), are walked as the variant's own members are, and a
/// reviewed member whose subgraph references `ThreadItem` (every variant's members) is unknown (LOW16-R-102).
/// Compared values (defaults, enums) are not walked; the `item/completed` branch's own reference to `ThreadItem` is the
/// item whose variant the index read.
fn display_decision(
    rule: &DisplayDecision,
    index: &Index,
    file: &Value,
    work: &Work,
) -> (Truth, String) {
    let item = &rule.thread_item_type;
    let variants = match index.members_of(item) {
        Some(Ok(variants)) => variants,
        Some(Err(why)) => return (Truth::Unknown, why),
        None => return (Truth::Unknown, format!("ThreadItem has no {item} variant")),
    };
    let properties = match variants.as_slice() {
        [properties] => *properties,
        several => {
            return (
                Truth::Unknown,
                format!("ThreadItem has {} {item} variants", several.len()),
            );
        }
    };
    let members: BTreeSet<&str> = properties.keys().map(String::as_str).collect();
    let decisions: Vec<&str> = rule
        .decision_members
        .iter()
        .map(String::as_str)
        .filter(|m| members.contains(m))
        .collect();
    if !decisions.is_empty() {
        return (
            Truth::No,
            format!(
                "ThreadItem {item} carries the final-answer display decision {decisions:?}, which codex exec drops ({}): \
                 a hidden or blocked answer's text would be published",
                rule.evidence
            ),
        );
    }
    let unreviewed: Vec<&str> = members
        .iter()
        .copied()
        .filter(|m| !rule.reviewed_members.iter().any(|r| r == m))
        .collect();
    if !unreviewed.is_empty() {
        return (
            Truth::Unknown,
            format!(
                "ThreadItem {item} has members no review decided for a transport that drops them: {unreviewed:?}"
            ),
        );
    }
    match nested_display_decision(rule, properties, index, file, work) {
        Err(why) => {
            return (
                Truth::Unknown,
                format!("ThreadItem {item}'s reviewed subgraph was not read: {why}"),
            );
        }
        Ok(Some((decision, path))) => {
            return (
                Truth::No,
                format!(
                    "ThreadItem {item} carries the final-answer display decision {decision:?} nested at {path}, which codex exec drops ({}): \
                     a hidden or blocked answer's text would be published",
                    rule.evidence
                ),
            );
        }
        Ok(None) => {}
    }
    (
        Truth::Yes,
        format!(
            "ThreadItem {item} has only reviewed members {members:?}: no display decision to drop"
        ),
    )
}

/// S2B3-R-351, only on the path that would otherwise be yes: a decision member as a property name inside a reviewed
/// member's normalised schema (references followed) or inside the one `item/completed` branch. `Ok(None)` when none is
/// there. `Err` when the walk cannot normalise a schema it has to read, or the chain of followed definitions is longer
/// than [`REF_DEPTH`] (LOW16-R-100).
///
/// The walk is a stack. Following a `$ref` pushes that definition; it does not call back into this function, so a long
/// chain ends in a verdict on the host thread's default stack. A followed definition is normalised once
/// (LOW16-R-201) and kept in one [`Rc`], path included (LOW16-R-200): a child is a cursor into that node, pushed
/// only when it has its own schema to walk, never one owned path per sibling. [`normalised`], [`references`] and
/// [`objects`] do not follow a `$ref` into its definition (a reference is copied or recorded). [`subgraph`] reaches
/// definitions through its own worklist. None of them recurse once per `$ref`.
fn nested_display_decision(
    rule: &DisplayDecision,
    properties: &Map<String, Value>,
    index: &Index,
    file: &Value,
    work: &Work,
) -> Result<Option<(String, String)>, String> {
    let decisions: BTreeSet<&str> = rule.decision_members.iter().map(String::as_str).collect();
    let mut seen = BTreeSet::new();
    let mut stack = Vec::new();
    let mut cx = Cx {
        decisions: &decisions,
        file,
        seen: &mut seen,
        work,
        members: true,
    };
    // Property schemas in map order, then ThreadItem's base members (every variant's, this one's too: S2BP-R-400,
    // LOW16-R-102), then the one `item/completed` branch. Each is driven to a verdict before the next is entered, which
    // is the depth-first order of the recursive walk.
    for (name, schema) in properties {
        begin(&mut stack, schema, name, 0, work)?;
        if let Some(found) = drive(&mut stack, &mut cx)? {
            return Ok(Some(found));
        }
    }
    for (name, schema) in &thread_item_base_members(file)? {
        begin(&mut stack, schema, &format!("ThreadItem/{name}"), 0, work)?;
        if let Some(found) = drive(&mut stack, &mut cx)? {
            return Ok(Some(found));
        }
    }
    cx.members = false;
    match index.methods.get("item/completed").map(Vec::as_slice) {
        None => {}
        Some([branch]) => {
            begin(&mut stack, branch, "item/completed", 0, work)?;
            if let Some(found) = drive(&mut stack, &mut cx)? {
                return Ok(Some(found));
            }
        }
        Some(branches) => {
            return Err(format!(
                "ServerNotification.json lists item/completed in {} branches",
                branches.len()
            ));
        }
    }
    Ok(None)
}

/// One normalised schema and how far its walk has got. `path` is the definition (or the reviewed
/// member) this schema was reached through; every cursor into the same schema shares that one
/// allocation. `trail` selects the current sub-schema inside `root`.
struct Frame {
    root: Rc<Value>,
    path: Rc<str>,
    depth: usize,
    trail: Vec<At>,
    kw: usize,
    child: usize,
}

/// One step down from a schema object: keyword `kw`, and `child` when that keyword is a map or a list.
#[derive(Clone)]
struct At {
    kw: usize,
    child: Option<usize>,
}

struct Cx<'a> {
    decisions: &'a BTreeSet<&'a str>,
    file: &'a Value,
    seen: &'a mut BTreeSet<String>,
    work: &'a Work,
    /// The walk is in a reviewed member's subgraph (or a ThreadItem base member's), not the `item/completed` branch.
    members: bool,
}

enum Action {
    Done,
    Found((String, String)),
    /// `frame` stays on the stack (so the chain, and the place to resume, are both kept) and `child` is walked first.
    Spawn(Frame),
}

impl Frame {
    fn at(root: Rc<Value>, path: Rc<str>, depth: usize) -> Frame {
        Frame {
            root,
            path,
            depth,
            trail: Vec::new(),
            kw: 0,
            child: 0,
        }
    }

    fn descend(&self, kw: usize, child: Option<usize>) -> Frame {
        let mut trail = self.trail.clone();
        trail.push(At { kw, child });
        Frame {
            root: Rc::clone(&self.root),
            path: Rc::clone(&self.path),
            depth: self.depth,
            trail,
            kw: 0,
            child: 0,
        }
    }
}

/// Normalise `schema` once and push it. `depth` is how many definitions were followed to reach it.
fn begin(
    stack: &mut Vec<Frame>,
    schema: &Value,
    path: &str,
    depth: usize,
    work: &Work,
) -> Result<(), String> {
    if depth > REF_DEPTH {
        return Err(format!("a reference chain longer than {REF_DEPTH}"));
    }
    let node = normalised(schema, 0, work)?;
    stack.push(Frame::at(Rc::new(node), Rc::from(path), depth));
    #[cfg(test)]
    retained(stack);
    Ok(())
}

fn drive(stack: &mut Vec<Frame>, cx: &mut Cx<'_>) -> Result<Option<(String, String)>, String> {
    while let Some(mut frame) = stack.pop() {
        match step(&mut frame, cx)? {
            Action::Done => {}
            Action::Found(found) => return Ok(Some(found)),
            Action::Spawn(child) => {
                stack.push(frame);
                stack.push(child);
                #[cfg(test)]
                retained(stack);
            }
        }
    }
    Ok(None)
}

/// The sub-schema `trail` selects, or `None` when the cursor does not match the node.
fn locate<'a>(root: &'a Value, trail: &[At]) -> Option<&'a Value> {
    let mut cur = root;
    for step in trail {
        let object = cur.as_object()?;
        let (_, value) = object.iter().nth(step.kw)?;
        cur = match step.child {
            None => value,
            Some(index) => {
                if let Some(list) = value.as_array() {
                    list.get(index)?
                } else {
                    let map = value.as_object()?;
                    map.iter().nth(index).map(|(_, schema)| schema)?
                }
            }
        };
    }
    Some(cur)
}

/// A boolean schema and an object of only compared keywords (`required` aside: its names are read, LOW16-R-103) have
/// nothing to walk. Any other object is walked in keyword order, so an earlier decision still wins over a later
/// unreadable keyword.
fn needs_walk(schema: &Value) -> bool {
    match schema.as_object() {
        None => false,
        Some(object) => object
            .keys()
            .any(|key| read_of(key) != Some(Read::Compared) || key == "required"),
    }
}

fn step(frame: &mut Frame, cx: &mut Cx<'_>) -> Result<Action, String> {
    let root = Rc::clone(&frame.root);
    let Some(node) = locate(&root, &frame.trail) else {
        return Err("the walk lost its place in a normalised schema".to_owned());
    };
    let Some(object) = node.as_object() else {
        return Ok(Action::Done);
    };
    loop {
        let Some((key, value)) = object.iter().nth(frame.kw) else {
            return Ok(Action::Done);
        };
        match read_of(key) {
            Some(Read::Compared) => {
                // A schema that requires a decision member demands it, described or not (LOW16-R-103).
                if key == "required"
                    && let Some(name) = value
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(Value::as_str)
                        .find(|name| cx.decisions.contains(name))
                {
                    return Ok(Action::Found((name.to_owned(), frame.path.to_string())));
                }
                frame.kw += 1;
                frame.child = 0;
            }
            Some(Read::Names) => {
                let Some(props) = value.as_object() else {
                    return Err(format!(
                        "{key} is {}, not a map of schemas",
                        json_type(value)
                    ));
                };
                let mut index = 0;
                let mut descend_at = None;
                for (name, schema) in props {
                    if index < frame.child {
                        index += 1;
                        continue;
                    }
                    if cx.decisions.contains(name.as_str()) {
                        return Ok(Action::Found((name.clone(), frame.path.to_string())));
                    }
                    if needs_walk(schema) {
                        descend_at = Some(index);
                        break;
                    }
                    index += 1;
                }
                if let Some(index) = descend_at {
                    frame.child = index + 1;
                    let kw = frame.kw;
                    return Ok(Action::Spawn(frame.descend(kw, Some(index))));
                }
                frame.kw += 1;
                frame.child = 0;
            }
            Some(Read::One) => {
                if needs_walk(value) {
                    let kw = frame.kw;
                    frame.kw += 1;
                    frame.child = 0;
                    return Ok(Action::Spawn(frame.descend(kw, None)));
                }
                frame.kw += 1;
                frame.child = 0;
            }
            Some(Read::List) => {
                if let Some(members) = value.as_array() {
                    let mut index = frame.child;
                    let mut descend_at = None;
                    while index < members.len() {
                        if needs_walk(&members[index]) {
                            descend_at = Some(index);
                            break;
                        }
                        index += 1;
                    }
                    if let Some(index) = descend_at {
                        frame.child = index + 1;
                        let kw = frame.kw;
                        return Ok(Action::Spawn(frame.descend(kw, Some(index))));
                    }
                }
                frame.kw += 1;
                frame.child = 0;
            }
            Some(Read::Ref) => {
                let name = value
                    .as_str()
                    .and_then(|refer| refer.strip_prefix("#/definitions/"))
                    .ok_or_else(|| format!("an unsupported reference {value}"))?;
                let name = name.to_owned();
                frame.kw += 1;
                frame.child = 0;
                // ThreadItem is not entered in `seen`. The `item/completed` branch's reference to it is the item whose
                // variant the index read (S2B3-R-350). A reviewed member that reaches it reaches every variant's
                // members, which are not walked: absence is not proved (LOW16-R-102).
                if name == "ThreadItem" {
                    if cx.members {
                        return Err(format!(
                            "{} references ThreadItem, whose every variant's members it would hold",
                            frame.path
                        ));
                    }
                    continue;
                }
                if !cx.seen.insert(name.clone()) {
                    continue;
                }
                let def = cx
                    .file
                    .get("definitions")
                    .and_then(|defs| defs.get(&name))
                    .ok_or_else(|| format!("an unresolved reference #/definitions/{name}"))?;
                let depth = frame.depth + 1;
                if depth > REF_DEPTH {
                    return Err(format!("a reference chain longer than {REF_DEPTH}"));
                }
                let node = normalised(def, 0, cx.work)?;
                let path = Rc::<str>::from(format!("{}/{name}", frame.path));
                return Ok(Action::Spawn(Frame::at(Rc::new(node), path, depth)));
            }
            None => return Err(format!("an unsupported keyword {key:?}")),
        }
    }
}

#[cfg(test)]
fn retained(stack: &[Frame]) {
    let path_bytes = stack.iter().map(|frame| frame.path.len()).sum();
    walk_account_observe(path_bytes, stack.len());
}

/// High-water mark of path bytes and frames [`nested_display_decision`] retains at once (LOW16-R-200).
/// Counting `path.len()` (not allocator slack) is enough: the defect is one owned copy of the followed
/// path per child frame, live together. Production builds do not count.
#[cfg(test)]
struct WalkAccount {
    peak_path_bytes: std::cell::Cell<usize>,
    peak_frames: std::cell::Cell<usize>,
}

#[cfg(test)]
thread_local! {
    static WALK_ACCOUNT: WalkAccount = const {
        WalkAccount {
            peak_path_bytes: std::cell::Cell::new(0),
            peak_frames: std::cell::Cell::new(0),
        }
    };
}

#[cfg(test)]
fn walk_account_reset() {
    WALK_ACCOUNT.with(|account| {
        account.peak_path_bytes.set(0);
        account.peak_frames.set(0);
    });
}

#[cfg(test)]
fn walk_account_observe(path_bytes: usize, frames: usize) {
    WALK_ACCOUNT.with(|account| {
        if path_bytes > account.peak_path_bytes.get() {
            account.peak_path_bytes.set(path_bytes);
        }
        if frames > account.peak_frames.get() {
            account.peak_frames.set(frames);
        }
    });
}

#[cfg(test)]
fn walk_peak_path_bytes() -> usize {
    WALK_ACCOUNT.with(|account| account.peak_path_bytes.get())
}

#[cfg(test)]
fn walk_peak_frames() -> usize {
    WALK_ACCOUNT.with(|account| account.peak_frames.get())
}

/// DC-S2BP-CLOSED extended to the `ThreadItem` node's base object (S2BP-R-400, review B2's probe P3): its own members
/// and combinators beside `oneOf` are every variant's too, so they are read through [`closed_object`] as a variant's
/// are (a base of annotations only has none), and every member must be one of [`THREAD_ITEM_BASE`]. Otherwise why not:
/// the file is not indexed, so it selects no family and decides nothing (`display_decision`, `display_decision_absent`).
fn thread_item_base(item: &Map<String, Value>) -> Result<(), String> {
    let base: Map<String, Value> = item
        .iter()
        .filter(|(keyword, _)| keyword.as_str() != "oneOf")
        .map(|(keyword, value)| (keyword.clone(), value.clone()))
        .collect();
    if base
        .keys()
        .all(|keyword| VARIANT_ANNOTATIONS.contains(&keyword.as_str()))
    {
        return Ok(());
    }
    let base = Value::Object(base);
    let members = closed_object(&base).map_err(|why| format!("ThreadItem's base object {why}"))?;
    let unreviewed: Vec<&str> = members
        .keys()
        .map(String::as_str)
        .filter(|member| !THREAD_ITEM_BASE.contains(member))
        .collect();
    if unreviewed.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "ThreadItem's base object has members no review decided, every variant's: {unreviewed:?}"
        ))
    }
}

/// The members of `ThreadItem`'s base object (beside its `oneOf`), every variant's (S2BP-R-400), read as
/// [`thread_item_base`] reads them; none for a base of annotations only.
fn thread_item_base_members(file: &Value) -> Result<Map<String, Value>, String> {
    let Some(item) = file["definitions"]["ThreadItem"].as_object() else {
        return Err("ThreadItem is not a schema object".to_owned());
    };
    let base: Map<String, Value> = item
        .iter()
        .filter(|(keyword, _)| keyword.as_str() != "oneOf")
        .map(|(keyword, value)| (keyword.clone(), value.clone()))
        .collect();
    if base
        .keys()
        .all(|keyword| VARIANT_ANNOTATIONS.contains(&keyword.as_str()))
    {
        return Ok(Map::new());
    }
    let base = Value::Object(base);
    closed_object(&base)
        .cloned()
        .map_err(|why| format!("ThreadItem's base object {why}"))
}

/// The `properties` of `variant` when it is a closed object schema (S2B3-R-350): type the one string "object",
/// `properties` a map, `required` (if present) a list of its property names, and no keyword beside these but
/// [`VARIANT_ANNOTATIONS`]; otherwise why not. Every other keyword (`allOf`, `anyOf`, `oneOf`, `$ref`,
/// `additionalProperties`, `patternProperties`, `not`, `if`/`then`/`else`, `dependencies`, `propertyNames`,
/// `definitions`, `default`, `examples`, an unknown one) could add or allow a member that `properties` does not list.
fn closed_object(variant: &Value) -> Result<&Map<String, Value>, String> {
    let Some(object) = variant.as_object() else {
        return Err(format!("is {}, not a schema object", json_type(variant)));
    };
    let other: Vec<&str> = object
        .keys()
        .map(String::as_str)
        .filter(|k| !VARIANT_SHAPE.contains(k) && !VARIANT_ANNOTATIONS.contains(k))
        .collect();
    if !other.is_empty() {
        return Err(format!(
            "has the keywords {other:?} beside type, properties, required and annotations: a member they add or \
             allow is not read"
        ));
    }
    if object.get("type").and_then(Value::as_str) != Some("object") {
        return Err(format!(
            "is typed {}, not \"object\"",
            object
                .get("type")
                .map_or_else(|| "nothing".to_owned(), Value::to_string)
        ));
    }
    let Some(properties) = object.get("properties").and_then(Value::as_object) else {
        return Err("has no properties map".to_owned());
    };
    match object.get("required") {
        None => Ok(properties),
        Some(Value::Array(names))
            if names
                .iter()
                .all(|n| n.as_str().is_some_and(|n| properties.contains_key(n))) =>
        {
            Ok(properties)
        }
        Some(other) => Err(format!("requires {other}, not names of its properties")),
    }
}

/// A schema node normalised at schema-node level: [`ANNOTATIONS`] dropped from it and from every schema below it, every
/// other keyword read as [`TRAVERSED`] says, property names kept as written. `Err` for a keyword of neither set, a
/// walked keyword of another form (a `properties` that is no map, a list keyword that is no list, a schema position
/// holding no schema), a reference other than `#/definitions/<name>`, past the budget or nested deeper than
/// [`REF_DEPTH`].
pub(super) fn normalised(node: &Value, depth: usize, work: &Work) -> Result<Value, String> {
    if !work.spend(1) {
        return Err(SPENT.to_owned());
    }
    if depth > REF_DEPTH {
        return Err(format!("a schema nested deeper than {REF_DEPTH}"));
    }
    let object = match node {
        Value::Bool(_) => return Ok(node.clone()),
        Value::Object(object) => object,
        other => return Err(format!("a schema position holds {}", json_type(other))),
    };
    let mut out = Map::new();
    for (key, value) in object {
        if !work.spend(1) {
            return Err(SPENT.to_owned());
        }
        if ANNOTATIONS.contains(&key.as_str()) {
            continue;
        }
        let kept = match read_of(key) {
            Some(Read::Names) => {
                let Some(props) = value.as_object() else {
                    return Err(format!(
                        "{key} is {}, not a map of schemas",
                        json_type(value)
                    ));
                };
                let mut named = Map::new();
                for (name, schema) in props {
                    named.insert(name.clone(), normalised(schema, depth + 1, work)?);
                }
                Value::Object(named)
            }
            Some(Read::One) => normalised(value, depth + 1, work)?,
            Some(Read::List) => {
                let Some(members) = value.as_array() else {
                    return Err(format!(
                        "{key} is {}, not a list of schemas",
                        json_type(value)
                    ));
                };
                Value::Array(
                    members
                        .iter()
                        .map(|m| normalised(m, depth + 1, work))
                        .collect::<Result<_, _>>()?,
                )
            }
            Some(Read::Ref) => {
                if value
                    .as_str()
                    .and_then(|r| r.strip_prefix("#/definitions/"))
                    .is_none()
                {
                    return Err(format!("an unsupported reference {value}"));
                }
                value.clone()
            }
            Some(Read::Compared) => value.clone(),
            None => return Err(format!("an unsupported keyword {key:?}")),
        };
        out.insert(key.clone(), kept);
    }
    Ok(Value::Object(out))
}

/// The definitions a normalised node references (`#/definitions/<name>`), in every walked position; `Err` for another
/// reference form.
fn references(node: &Value, out: &mut Vec<String>, work: &Work) -> Result<(), String> {
    if !work.spend(1) {
        return Err(SPENT.to_owned());
    }
    let Some(object) = node.as_object() else {
        return Ok(());
    };
    for (key, value) in object {
        match read_of(key) {
            Some(Read::Ref) => {
                let name = value
                    .as_str()
                    .and_then(|r| r.strip_prefix("#/definitions/"))
                    .ok_or_else(|| format!("an unsupported reference {value}"))?;
                out.push(name.to_owned());
            }
            Some(Read::Names) => {
                for schema in value.as_object().into_iter().flat_map(Map::values) {
                    references(schema, out, work)?;
                }
            }
            Some(Read::One) => references(value, out, work)?,
            Some(Read::List) => {
                for member in value.as_array().into_iter().flatten() {
                    references(member, out, work)?;
                }
            }
            Some(Read::Compared) | None => {}
        }
    }
    Ok(())
}

/// The one branch of `name` in `tagged`, or why not.
fn only<'a>(tagged: &Tagged<'a>, name: &str, what: &str) -> Result<&'a Value, String> {
    match tagged.get(name).map(Vec::as_slice) {
        Some([branch]) => Ok(*branch),
        Some(branches) => Err(format!("{what} {name} in {} branches", branches.len())),
        None => Err(format!("{what} no {name}")),
    }
}

/// The reviewed subgraph of `file` for the `methods` and `ThreadItem` variants `thread_item_types`, node by node,
/// normalised; `Err` for a file the index cannot read, a method or variant with several branches (any, mapped or not:
/// which one is the reviewed one is not decided), a missing method or variant, another draft than draft-07, a keyword
/// outside the reviewed sets, an unresolved reference or a spent budget.
pub(super) fn subgraph(
    file: &Value,
    methods: &[String],
    thread_item_types: &[String],
    work: &Work,
) -> Result<BTreeMap<String, Value>, String> {
    let index = Index::of(file, work)?;
    for (what, tagged) in [
        ("ServerNotification.json lists", &index.methods),
        ("ThreadItem has", &index.items),
    ] {
        if let Some((name, branches)) = tagged.iter().find(|(_, b)| b.len() > 1) {
            return Err(format!("{what} {name} in {} branches", branches.len()));
        }
    }
    let empty = Map::new();
    let root = file.as_object().unwrap_or(&empty);
    if let Some(draft) = root.get("$schema")
        && draft != DRAFT_07
    {
        return Err(format!("$schema {draft} is not draft-07"));
    }
    let defs = match root.get("definitions") {
        None => &empty,
        Some(Value::Object(defs)) => defs,
        Some(other) => return Err(format!("definitions is {}", json_type(other))),
    };
    let mut nodes = BTreeMap::new();
    let mut todo = Vec::new();
    let envelope: Map<String, Value> = root
        .iter()
        .filter(|(key, _)| !OUTSIDE_ENVELOPE.contains(&key.as_str()))
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect();
    let envelope = normalised(&Value::Object(envelope), 0, work)?;
    references(&envelope, &mut todo, work)?;
    nodes.insert("envelope".to_owned(), envelope);
    for method in methods {
        let branch = only(&index.methods, method, "ServerNotification.json lists")?;
        let node = normalised(branch, 0, work)?;
        references(&node, &mut todo, work)?;
        nodes.insert(format!("method/{method}"), node);
    }
    let mut seen = BTreeSet::new();
    while let Some(name) = todo.pop() {
        if !seen.insert(name.clone()) {
            continue;
        }
        let def = defs
            .get(&name)
            .ok_or_else(|| format!("an unresolved reference #/definitions/{name}"))?;
        if name == "ThreadItem" {
            let Some(item) = def.as_object() else {
                return Err(format!(
                    "ThreadItem is {}, not a schema object",
                    json_type(def)
                ));
            };
            let mut base = item.clone();
            base.remove("oneOf");
            let node = normalised(&Value::Object(base), 0, work)?;
            references(&node, &mut todo, work)?;
            nodes.insert("def/ThreadItem".to_owned(), node);
            for tag in thread_item_types {
                let variant = only(&index.items, tag, "ThreadItem has")?;
                let node = normalised(variant, 0, work)?;
                references(&node, &mut todo, work)?;
                nodes.insert(format!("item/{tag}"), node);
            }
            continue;
        }
        let node = normalised(def, 0, work)?;
        references(&node, &mut todo, work)?;
        nodes.insert(format!("def/{name}"), node);
    }
    Ok(nodes)
}

/// Every object path of a node with its property names: the node itself and every schema below it.
fn objects(node: &Value, path: String, out: &mut BTreeMap<String, BTreeSet<String>>) {
    let Some(object) = node.as_object() else {
        return;
    };
    for (key, value) in object {
        match read_of(key) {
            Some(Read::Names) => {
                if let Some(props) = value.as_object() {
                    out.insert(path.clone(), props.keys().cloned().collect());
                    for (name, schema) in props {
                        objects(schema, format!("{path}/properties/{name}"), out);
                    }
                }
            }
            Some(Read::One) => objects(value, format!("{path}/{key}"), out),
            Some(Read::List) => {
                for (i, member) in value.as_array().into_iter().flatten().enumerate() {
                    objects(member, format!("{path}/{key}/{i}"), out);
                }
            }
            _ => {}
        }
    }
}

/// Why a snapshot's classification is not the reviewed split of its nodes: an object path without one, a split of
/// another path, mapped and reviewed_ignored overlapping, or a split that is not exactly the path's properties.
fn classification_problems(snapshot: &Snapshot) -> Vec<String> {
    let mut paths = BTreeMap::new();
    for (name, node) in &snapshot.nodes {
        objects(node, name.clone(), &mut paths);
    }
    let mut out = Vec::new();
    for (path, props) in &paths {
        match snapshot.classification.get(path) {
            None => out.push(format!("{path}: no reviewed split")),
            Some(split) => {
                let mapped: BTreeSet<&String> = split.mapped.iter().collect();
                let ignored: BTreeSet<&String> = split.reviewed_ignored.iter().collect();
                if mapped.len() != split.mapped.len()
                    || ignored.len() != split.reviewed_ignored.len()
                    || !mapped.is_disjoint(&ignored)
                {
                    out.push(format!(
                        "{path}: mapped and reviewed_ignored overlap or repeat"
                    ));
                }
                let both: BTreeSet<&String> = mapped.union(&ignored).copied().collect();
                if both != props.iter().collect() {
                    out.push(format!("{path}: the split is not exactly its properties"));
                }
            }
        }
    }
    for path in snapshot.classification.keys() {
        if !paths.contains_key(path) {
            out.push(format!("{path}: a split of no object path"));
        }
    }
    out
}

/// The `schema_closed` case of `family` on the tested file: Yes when its reviewed subgraph equals the snapshot node by
/// node; Unknown (NOT_RUN) with the differences, or with why it cannot be compared.
pub(super) fn compare(family: &public::Family, file: &Value, work: &Work) -> (Truth, String) {
    let Some(snapshot_ref) = &family.schema_snapshot else {
        return (
            Truth::Unknown,
            format!("{} has no reviewed snapshot", family.id),
        );
    };
    let snapshot = match public::resolve(snapshot_ref).and_then(|bytes| {
        serde_json::from_slice::<Snapshot>(bytes).map_err(|e| format!("{}: {e}", snapshot_ref.path))
    }) {
        Ok(snapshot) => snapshot,
        Err(why) => return (Truth::Unknown, why),
    };
    if snapshot.family != family.id {
        return (
            Truth::Unknown,
            format!(
                "{} is the snapshot of {}",
                snapshot_ref.path, snapshot.family
            ),
        );
    }
    let problems = classification_problems(&snapshot);
    if !problems.is_empty() {
        return (
            Truth::Unknown,
            format!(
                "the reviewed snapshot is malformed: {}",
                problems.join("; ")
            ),
        );
    }
    let tested = match subgraph(file, &snapshot.methods, &snapshot.thread_item_types, work) {
        Ok(nodes) => nodes,
        Err(why) => return (Truth::Unknown, format!("schema_closed not decided: {why}")),
    };
    let added: Vec<&String> = tested
        .keys()
        .filter(|k| !snapshot.nodes.contains_key(*k))
        .collect();
    let removed: Vec<&String> = snapshot
        .nodes
        .keys()
        .filter(|k| !tested.contains_key(*k))
        .collect();
    let mut changed = Vec::new();
    for (name, node) in &tested {
        if let Some(reviewed) = snapshot.nodes.get(name)
            && crate::compat::canonical(node) != crate::compat::canonical(reviewed)
        {
            // A node's members are read through closed_object() (DC-S2BP-CLOSED): one that is no closed object is named
            // with what opens it, never described by its `properties` alone.
            let (now, was) = match (closed_object(node), closed_object(reviewed)) {
                (Ok(now), Ok(was)) => (now, was),
                (Err(why), _) => {
                    changed.push(format!("{name} ({why})"));
                    continue;
                }
                (_, Err(why)) => {
                    changed.push(format!("{name} (reviewed as one that {why})"));
                    continue;
                }
            };
            let (now, was): (BTreeSet<&String>, BTreeSet<&String>) =
                (now.keys().collect(), was.keys().collect());
            let new: Vec<&&String> = now.difference(&was).collect();
            let gone: Vec<&&String> = was.difference(&now).collect();
            let other: Vec<&&String> = now
                .intersection(&was)
                .filter(|p| node["properties"][p.as_str()] != reviewed["properties"][p.as_str()])
                .collect();
            changed.push(format!(
                "{name} (new members {new:?}, removed {gone:?}, changed {other:?}{})",
                if new.is_empty() && gone.is_empty() && other.is_empty() {
                    ", other keywords"
                } else {
                    ""
                }
            ));
        }
    }
    if added.is_empty() && removed.is_empty() && changed.is_empty() {
        return (
            Truth::Yes,
            format!(
                "the reviewed subgraph ({} nodes) equals {}'s snapshot (mapping revision {})",
                tested.len(),
                family.id,
                family.mapping_revision
            ),
        );
    }
    (
        Truth::Unknown,
        format!(
            "the reviewed subgraph differs from {}'s snapshot: unreviewed definitions {added:?}, missing {removed:?}, \
             changed {changed:?}; not PASS until the mapping is reviewed",
            family.id
        ),
    )
}

#[cfg(test)]
mod tests {
    //! `schema_closed` against docs/adr/ADR-043.md decision 2 and CR049-100/205/400: the recorded exports, and mutants
    //! of the reference export that must stay undecided (or, for annotations only, stay equal).
    use super::*;
    use crate::compat::SuiteStatus;
    use serde_json::json;

    fn export(version: &str) -> Value {
        let path = format!(
            "{}/../../tests/fixtures/protocol/codex/{version}/app-server-schema/ServerNotification.json",
            env!("CARGO_MANIFEST_DIR")
        );
        serde_json::from_slice(&std::fs::read(&path).expect("the recorded export")).expect("JSON")
    }

    fn table() -> &'static Table {
        public::table().expect("this build's family table")
    }

    fn closed(file: &Value) -> (Vec<String>, Option<(Truth, String)>) {
        closed_in(file, "codex-app-server-v1")
    }

    /// The families `file` selects and `family`'s schema_closed on it (none when the family is not selected).
    fn closed_in(file: &Value, family: &str) -> (Vec<String>, Option<(Truth, String)>) {
        let work = Work::new(VALIDATION_BUDGET, None);
        let facts = facts(table(), file, &work);
        let closed = facts.closed.get(family).cloned();
        (facts.hits, closed)
    }

    fn agent_message(file: &mut Value) -> &mut Value {
        file["definitions"]["ThreadItem"]["oneOf"]
            .as_array_mut()
            .expect("variants")
            .iter_mut()
            .find(|v| v["properties"]["type"]["enum"][0] == "agentMessage")
            .expect("agentMessage")
    }

    #[test]
    fn test_027_01_schema_closed_passes_the_reviewed_export_and_not_0_171_0() {
        let (hits, got) = closed(&export("0.166.0"));
        assert_eq!(hits, ["codex-app-server-v1"]);
        let (truth, why) = got.expect("compared");
        assert_eq!(truth, Truth::Yes, "{why}");
        // 0.171.0's agentMessage has moderation: it selects codex-app-server-v2 (CR-054), whose snapshot is 0.174.0's;
        // its subgraph differs from it (no promptWellbeingResults, CodexErrorInfo's older variants): never PASS
        // (CR-054 section 6: 0.171.0's App Server stays unadmitted).
        let (hits, got) = closed_in(&export("0.171.0"), "codex-app-server-v2");
        assert_eq!(hits, ["codex-app-server-v2"]);
        let (truth, why) = got.expect("compared");
        assert_eq!(truth, Truth::Unknown, "{why}");
        for named in [
            "promptWellbeingResults",
            "def/PromptWellbeingResult",
            "def/AgentMessageModeration",
            "def/CodexErrorInfo",
        ] {
            assert!(why.contains(named), "{named} in {why}");
        }
        // Measured against codex-app-server-v1's snapshot (the S1-c finding), its new members are still listed.
        let family = table().family("codex-app-server-v1").expect("v1");
        let (truth, why) = compare(
            family,
            &export("0.171.0"),
            &Work::new(VALIDATION_BUDGET, None),
        );
        assert_eq!(truth, Truth::Unknown, "{why}");
        for named in [
            "moderation",
            "contentTokenCount",
            "environmentId",
            "def/AgentMessageModeration",
            "def/AgentMessageDisplay",
            "def/CodexErrorInfo",
        ] {
            assert!(why.contains(named), "{named} in {why}");
        }
    }

    /// codex-exec-v1's display_decision_absent from `file`, as the probe computes it.
    fn display(file: &Value) -> (Truth, String) {
        let work = Work::new(VALIDATION_BUDGET, None);
        facts(table(), file, &work)
            .display
            .get("codex-exec-v1")
            .cloned()
            .expect("exec's display decision")
    }

    #[test]
    fn test_011_05_s2b3_fix1_display_decision_absent_reads_the_agent_message_members() {
        // M4-T11 S2-b3 fix 1: 0.166.0's agentMessage has only members whose loss exec's review accepted; 0.171.0's
        // and 0.174.0's carry moderation, the display decision exec drops. Mutants of 0.166.0's export: an unreviewed
        // member stays undecided, the decision member is no, no agentMessage variant or two of them and an unindexable
        // file stay undecided. Only codex-exec-v1 has the rule.
        let (truth, why) = display(&export("0.166.0"));
        assert_eq!(truth, Truth::Yes, "{why}");
        for version in ["0.171.0", "0.174.0", "0.177.3"] {
            let (truth, why) = display(&export(version));
            assert_eq!(truth, Truth::No, "{version}: {why}");
            assert!(
                why.contains("moderation") && why.contains("AgentMessage { text, .. }"),
                "{why}"
            );
        }
        let mut extra = export("0.166.0");
        agent_message(&mut extra)["properties"]["hohFuture"] = json!({"type": "string"});
        let (truth, why) = display(&extra);
        assert_eq!(truth, Truth::Unknown, "{why}");
        assert!(why.contains("hohFuture"), "{why}");
        let mut moderated = export("0.166.0");
        agent_message(&mut moderated)["properties"]["moderation"] = json!({"type": "null"});
        assert_eq!(display(&moderated).0, Truth::No);
        let mut none = export("0.166.0");
        none["definitions"]["ThreadItem"]["oneOf"]
            .as_array_mut()
            .expect("variants")
            .retain(|v| v["properties"]["type"]["enum"][0] != "agentMessage");
        assert_eq!(display(&none).0, Truth::Unknown);
        let mut two = export("0.166.0");
        let copy = agent_message(&mut two).clone();
        two["definitions"]["ThreadItem"]["oneOf"]
            .as_array_mut()
            .expect("variants")
            .push(copy);
        assert_eq!(display(&two).0, Truth::Unknown);
        let (truth, why) = display(&json!([]));
        assert_eq!(truth, Truth::Unknown, "{why}");
        let work = Work::new(VALIDATION_BUDGET, None);
        let facts = facts(table(), &export("0.174.0"), &work);
        assert_eq!(facts.display.keys().collect::<Vec<_>>(), ["codex-exec-v1"]);
    }

    #[test]
    fn test_011_05_low16_s2b3_r351_a_decision_nested_in_a_ref_or_on_item_completed_is_seen() {
        // S2B3-R-351: a decision member that is not a top-level agentMessage name is still the
        // decision exec drops when it sits in a reviewed member's $ref definition (MessagePhase)
        // or on ItemCompletedNotification. An unsupported keyword on that definition leaves the
        // absence unproved. Computed together so one failure shows all three current verdicts.
        let mut nested = export("0.166.0");
        nested["definitions"]["MessagePhase"]["properties"] =
            json!({"moderation": {"type": "null"}});
        let (nested_truth, nested_why) = display(&nested);
        let mut note = export("0.166.0");
        note["definitions"]["ItemCompletedNotification"]["properties"]["moderation"] =
            json!({"type": "null"});
        let (note_truth, note_why) = display(&note);
        let mut opaque = export("0.166.0");
        opaque["definitions"]["MessagePhase"]["not"] = json!({});
        let (opaque_truth, opaque_why) = display(&opaque);
        assert_eq!(
            (nested_truth, note_truth, opaque_truth),
            (Truth::No, Truth::No, Truth::Unknown),
            "nested={nested_truth:?} {nested_why}; note={note_truth:?} {note_why}; opaque={opaque_truth:?} {opaque_why}"
        );
        assert!(
            nested_why.contains("moderation") && nested_why.contains("MessagePhase"),
            "{nested_why}"
        );
        assert!(
            note_why.contains("moderation")
                && (note_why.contains("ItemCompletedNotification")
                    || note_why.contains("item/completed")),
            "{note_why}"
        );
    }

    /// `MessagePhase` replaced by a chain of `n` definitions `C0 → … → C{n-1}` (`C{n-1}` is a string).
    /// `phase` is `{anyOf: [$ref MessagePhase, null]}`, so the walk follows `n + 1` definitions.
    fn ref_chain(n: usize) -> Value {
        let mut file = export("0.166.0");
        let defs = file["definitions"].as_object_mut().expect("definitions");
        defs.insert(
            "MessagePhase".to_owned(),
            json!({"$ref": "#/definitions/C0"}),
        );
        for i in 0..n {
            let next = if i + 1 == n {
                json!({"type": "string"})
            } else {
                json!({"$ref": format!("#/definitions/C{}", i + 1)})
            };
            defs.insert(format!("C{i}"), next);
        }
        file
    }

    /// The display verdict, on a thread whose stack is the platform default (`Builder` sets no
    /// `stack_size`): the size the host's `hoh-schema` thread has.
    fn verdict_on_default_stack(file: Value) -> (Truth, String) {
        std::thread::Builder::new()
            .name("hoh-schema-probe".to_owned())
            .spawn(move || display(&file))
            .expect("spawn")
            .join()
            .expect("the walk returns a verdict")
    }

    #[test]
    fn test_011_05_low16_r100_a_long_ref_chain_ends_in_a_verdict_on_the_default_stack() {
        // LOW16-R-100. The nested walk used to recurse once per followed `$ref` (`walk_normalised`
        // → `scan_schema` → `walk_normalised`) while `normalised`'s depth restarted at 0, so a chain
        // was not capped by REF_DEPTH. A chain the pre-filters accept must end in a verdict here,
        // never abort the process. Longer than REF_DEPTH followed definitions is unproved.
        let long = ref_chain(5_000);
        let text = serde_json::to_vec(&long).expect("serialise");
        let values = json_values(&text);
        assert!(
            values <= MAX_SCHEMA_VALUES,
            "values {values} exceed {MAX_SCHEMA_VALUES}"
        );
        draft7_well_formed(&long, &Work::new(VALIDATION_BUDGET, None)).expect("draft-07");
        let (truth, why) = verdict_on_default_stack(long);
        assert_eq!(truth, Truth::Unknown, "{why}");
        assert!(
            why.contains("longer than") || why.contains(&REF_DEPTH.to_string()),
            "{why}"
        );
        // One past the bound (MessagePhase + 64 links = 65 followed definitions). Removing the
        // bound makes this Yes. Exactly the bound (63 links) is still read and stays yes.
        let (over, over_why) = verdict_on_default_stack(ref_chain(64));
        assert_eq!(over, Truth::Unknown, "{over_why}");
        let (at, at_why) = verdict_on_default_stack(ref_chain(63));
        assert_eq!(at, Truth::Yes, "{at_why}");
    }

    #[test]
    fn test_011_05_low16_r104_a_self_and_a_mutual_reference_under_a_reviewed_member_terminates() {
        // LOW16-R-104. A reviewed member (phase → MessagePhase) that names itself, and one that
        // names a definition which names it back, both finish. The mutual case that also carries
        // the decision is no; the two without it are yes. Dropping the visited set turns the
        // self-reference into an unbounded chain (unknown, or it does not return).
        let mut self_ref = export("0.166.0");
        self_ref["definitions"]["MessagePhase"]["oneOf"]
            .as_array_mut()
            .expect("oneOf")
            .push(json!({"$ref": "#/definitions/MessagePhase"}));
        let (self_truth, self_why) = display(&self_ref);
        let mut mutual = export("0.166.0");
        mutual["definitions"]["HohA"] = json!({
            "anyOf": [
                {"$ref": "#/definitions/MessagePhase"},
                {"type": "object", "properties": {"moderation": {"type": "null"}}}
            ]
        });
        mutual["definitions"]["MessagePhase"]["oneOf"]
            .as_array_mut()
            .expect("oneOf")
            .push(json!({"$ref": "#/definitions/HohA"}));
        let (mutual_truth, mutual_why) = display(&mutual);
        let mut clean = export("0.166.0");
        clean["definitions"]["HohA"] = json!({
            "anyOf": [
                {"$ref": "#/definitions/MessagePhase"},
                {"type": "null"}
            ]
        });
        clean["definitions"]["MessagePhase"]["oneOf"]
            .as_array_mut()
            .expect("oneOf")
            .push(json!({"$ref": "#/definitions/HohA"}));
        let (clean_truth, clean_why) = display(&clean);
        assert_eq!(
            (self_truth, mutual_truth, clean_truth),
            (Truth::Yes, Truth::No, Truth::Yes),
            "self={self_truth:?} {self_why}; mutual={mutual_truth:?} {mutual_why}; clean={clean_truth:?} {clean_why}"
        );
        assert!(mutual_why.contains("moderation"), "{mutual_why}");
    }

    #[test]
    fn test_011_05_pk4a_low16_r102_r103_a_decision_behind_thread_item_its_base_or_in_required_is_not_missed()
     {
        // LOW16-R-102, LOW16-R-103 (the reviewer's probes P2, P3, P4 on 0.166.0's export). A reviewed member that
        // reaches ThreadItem reaches every variant's members, so absence is not proved there: unknown (P2: phase ->
        // MessagePhase -> ThreadItem, its reasoning variant carrying moderation). ThreadItem's base members are this
        // variant's too, so their subgraphs are walked (P3: completedAtMs -> HohStamp carrying moderation). A schema
        // that requires a decision member demands it, so a name in a nested `required` is seen (P4). Controls: the
        // same moderation behind a definition of another name is no; the item/completed branch's own ThreadItem
        // reference still leaves 0.166.0 yes.
        let mut behind = export("0.166.0");
        behind["definitions"]["MessagePhase"]["oneOf"]
            .as_array_mut()
            .expect("oneOf")
            .push(json!({"$ref": "#/definitions/ThreadItem"}));
        behind["definitions"]["ThreadItem"]["oneOf"]
            .as_array_mut()
            .expect("variants")
            .iter_mut()
            .find(|v| v["properties"]["type"]["enum"][0] == "reasoning")
            .expect("reasoning")["properties"]["moderation"] = json!({"type": "null"});
        let (behind_truth, behind_why) = display(&behind);
        let mut other = export("0.166.0");
        other["definitions"]["HohOther"] =
            json!({"type": "object", "properties": {"moderation": {"type": "null"}}});
        other["definitions"]["MessagePhase"]["oneOf"]
            .as_array_mut()
            .expect("oneOf")
            .push(json!({"$ref": "#/definitions/HohOther"}));
        let (other_truth, other_why) = display(&other);
        let mut base = export("0.166.0");
        base["definitions"]["HohStamp"] =
            json!({"type": "object", "properties": {"moderation": {"type": "null"}}});
        base["definitions"]["ThreadItem"]["properties"]["completedAtMs"] = json!({"anyOf": [{"$ref": "#/definitions/HohStamp"}, {"type": "null"}], "default": null});
        let (base_truth, base_why) = display(&base);
        let mut required = export("0.166.0");
        required["definitions"]["MessagePhase"]["oneOf"]
            .as_array_mut()
            .expect("oneOf")
            .push(json!({"type": "object", "required": ["moderation"]}));
        let (required_truth, required_why) = display(&required);
        let (clean_truth, clean_why) = display(&export("0.166.0"));
        assert_eq!(
            (
                behind_truth,
                other_truth,
                base_truth,
                required_truth,
                clean_truth
            ),
            (Truth::Unknown, Truth::No, Truth::No, Truth::No, Truth::Yes),
            "behind={behind_truth:?} {behind_why}; other={other_truth:?} {other_why}; base={base_truth:?} {base_why}; \
             required={required_truth:?} {required_why}; clean={clean_truth:?} {clean_why}"
        );
        assert!(
            behind_why.contains("ThreadItem") && behind_why.contains("MessagePhase"),
            "{behind_why}"
        );
        assert!(
            base_why.contains("moderation") && base_why.contains("completedAtMs"),
            "{base_why}"
        );
        assert!(
            required_why.contains("moderation") && required_why.contains("MessagePhase"),
            "{required_why}"
        );
    }

    #[test]
    fn test_011_05_s2b3_fix2_350_display_decision_absent_reads_only_a_closed_object_variant() {
        // S2B3-R-350: the rule reads the agentMessage variant's `properties` only, so the variant must be an object
        // schema with no keyword but type "object", properties, required (names of its properties) and annotations
        // without a schema or an instance as value. Every other keyword could add or allow a member the rule does not
        // read (agy's probe P1: allOf adding moderation, additionalProperties true, a subset of the reviewed members
        // with an allOf): undecided, never yes. The recorded variants carry only type, properties, required and title.
        let decided = |edit: &dyn Fn(&mut Value)| {
            let mut file = export("0.166.0");
            edit(agent_message(&mut file));
            display(&file)
        };
        let moderation = json!({"properties": {"moderation": {"type": "null"}}});
        let reviewed_subset = |v: &mut Value| {
            let ty = v["properties"]["type"].clone();
            v["properties"] = json!({"type": ty});
            v["required"] = json!(["type"]);
        };
        type Edit<'a> = Box<dyn Fn(&mut Value) + 'a>;
        let keywords: Vec<(&str, Edit<'_>)> = vec![
            (
                "allOf",
                Box::new(|v: &mut Value| v["allOf"] = json!([moderation])),
            ),
            ("allOf", {
                let (subset, m) = (reviewed_subset, moderation.clone());
                Box::new(move |v: &mut Value| {
                    subset(v);
                    v["allOf"] = json!([m]);
                })
            }),
            (
                "anyOf",
                Box::new(|v: &mut Value| v["anyOf"] = json!([moderation, {}])),
            ),
            (
                "oneOf",
                Box::new(|v: &mut Value| v["oneOf"] = json!([moderation])),
            ),
            (
                "$ref",
                Box::new(|v: &mut Value| v["$ref"] = json!("#/definitions/AgentMessageModeration")),
            ),
            (
                "additionalProperties",
                Box::new(|v: &mut Value| v["additionalProperties"] = json!(true)),
            ),
            (
                "additionalProperties",
                Box::new(|v: &mut Value| v["additionalProperties"] = json!({"type": "object"})),
            ),
            (
                "additionalProperties",
                Box::new(|v: &mut Value| v["additionalProperties"] = json!(false)),
            ),
            (
                "patternProperties",
                Box::new(|v: &mut Value| v["patternProperties"] = json!({"^mod": {}})),
            ),
            (
                "not",
                Box::new(|v: &mut Value| v["not"] = json!({"required": ["x"]})),
            ),
            (
                "if",
                Box::new(|v: &mut Value| {
                    v["if"] = json!({});
                    v["then"] = json!(moderation);
                    v["else"] = json!({});
                }),
            ),
            (
                "dependencies",
                Box::new(|v: &mut Value| v["dependencies"] = json!({"text": moderation})),
            ),
            (
                "propertyNames",
                Box::new(|v: &mut Value| v["propertyNames"] = json!({"maxLength": 64})),
            ),
            (
                "definitions",
                Box::new(|v: &mut Value| v["definitions"] = json!({"M": moderation})),
            ),
            (
                "default",
                Box::new(|v: &mut Value| v["default"] = json!({"moderation": null})),
            ),
            (
                "examples",
                Box::new(|v: &mut Value| v["examples"] = json!([{"moderation": null}])),
            ),
            (
                "x-hoh-future",
                Box::new(|v: &mut Value| v["x-hoh-future"] = json!(true)),
            ),
        ];
        for (keyword, edit) in &keywords {
            let (truth, why) = decided(edit.as_ref());
            assert_eq!(truth, Truth::Unknown, "{keyword}: {why}");
            assert!(why.contains(keyword), "{keyword} in {why}");
        }
        // The type must be the one string "object"; required must list names of its properties.
        let shapes: Vec<(&str, Edit<'_>)> = vec![
            (
                "no type",
                Box::new(|v: &mut Value| {
                    v.as_object_mut().expect("object").remove("type");
                }),
            ),
            (
                "type string",
                Box::new(|v: &mut Value| v["type"] = json!("string")),
            ),
            (
                "type list",
                Box::new(|v: &mut Value| v["type"] = json!(["object"])),
            ),
            (
                "type list with null",
                Box::new(|v: &mut Value| v["type"] = json!(["object", "null"])),
            ),
            (
                "required names an undescribed member",
                Box::new(|v: &mut Value| {
                    v["required"] = json!(["id", "moderation", "text", "type"])
                }),
            ),
            (
                "required no list",
                Box::new(|v: &mut Value| v["required"] = json!("id")),
            ),
            (
                "required not of names",
                Box::new(|v: &mut Value| v["required"] = json!(["id", 7])),
            ),
            (
                "properties no map",
                Box::new(|v: &mut Value| v["properties"] = json!([])),
            ),
        ];
        for (shape, edit) in &shapes {
            let (truth, why) = decided(edit.as_ref());
            assert_eq!(truth, Truth::Unknown, "{shape}: {why}");
        }
        // Annotations whose value is no schema and no instance change nothing: still yes. No required at all: yes.
        for (annotation, value) in [
            ("description", json!("An agent message.")),
            ("$comment", json!("generated")),
            ("readOnly", json!(true)),
            ("writeOnly", json!(false)),
            ("title", json!("AgentMessageThreadItem")),
        ] {
            let (truth, why) = decided(&|v: &mut Value| v[annotation] = value.clone());
            assert_eq!(truth, Truth::Yes, "{annotation}: {why}");
        }
        let (truth, why) = decided(&|v: &mut Value| {
            v.as_object_mut().expect("object").remove("required");
        });
        assert_eq!(truth, Truth::Yes, "{why}");
        // The recorded variants: 0.166.0 yes, 0.171.0, 0.174.0 and 0.177.3 (M4-T11 S2-b4) no (unchanged by the closed
        // reading).
        for (version, want) in [
            ("0.166.0", Truth::Yes),
            ("0.171.0", Truth::No),
            ("0.174.0", Truth::No),
            ("0.177.3", Truth::No),
        ] {
            let mut file = export(version);
            let keys: BTreeSet<String> = agent_message(&mut file)
                .as_object()
                .expect("object")
                .keys()
                .cloned()
                .collect();
            assert_eq!(
                keys,
                BTreeSet::from(["properties", "required", "title", "type"].map(String::from)),
                "{version}"
            );
            assert_eq!(display(&file).0, want, "{version}");
        }
    }

    #[test]
    fn test_027_01_s2bp_schema_closed_passes_the_snapshot_s_0_174_0_on_codex_app_server_v2() {
        // M4-T11 S2-b' (CR-054): the agent snapshot's codex 0.174.0 selects codex-app-server-v2 alone, and its reviewed
        // subgraph equals v2's snapshot (moderation/display and every other new member decided); against v1's
        // snapshot (S2-b3's finding) it still differs.
        let (hits, got) = closed_in(&export("0.174.0"), "codex-app-server-v2");
        assert_eq!(hits, ["codex-app-server-v2"]);
        let (truth, why) = got.expect("compared");
        assert_eq!(truth, Truth::Yes, "{why}");
        let family = table().family("codex-app-server-v1").expect("v1");
        let (truth, why) = compare(
            family,
            &export("0.174.0"),
            &Work::new(VALIDATION_BUDGET, None),
        );
        assert_eq!(truth, Truth::Unknown, "{why}");
        for named in [
            "moderation",
            "def/AgentMessageModeration",
            "def/AgentMessageDisplay",
        ] {
            assert!(why.contains(named), "{named} in {why}");
        }
    }

    #[test]
    fn test_027_01_s2b4_schema_closed_passes_the_snapshot_s_0_177_3_on_codex_app_server_v2() {
        // M4-T11 S2-b4: codex 0.177.3 of the agent snapshot C'' selects codex-app-server-v2 alone and its reviewed
        // subgraph equals v2's snapshot (0.174.0's) node by node: the export's changes (the notification
        // thread/sample/textDelta, SpendControlUnit, Turn.clientTurnId, PlanType values, ImageGenerationInputImage and
        // descriptions) are all outside it. Its agentMessage carries moderation, the display decision exec drops.
        let (hits, got) = closed_in(&export("0.177.3"), "codex-app-server-v2");
        assert_eq!(hits, ["codex-app-server-v2"]);
        let (truth, why) = got.expect("compared");
        assert_eq!(truth, Truth::Yes, "{why}");
        let (truth, why) = display(&export("0.177.3"));
        assert_eq!(truth, Truth::No, "{why}");
        assert!(
            why.contains("moderation") && why.contains("AgentMessage { text, .. }"),
            "{why}"
        );
    }

    #[test]
    fn test_027_01_s2bp_the_moderation_member_selects_exactly_one_app_server_family() {
        // ADR-043 decision 3 (CR049-103) with CR-054 section 3.1: codex-app-server-v1 requires that no agentMessage
        // variant lists moderation, codex-app-server-v2 that one does; no schema selects both, whatever else it holds.
        // 0.166.0: v1; 0.174.0: v2; 0.174.0 without moderation: v1 (and v1's comparison stays undecided: its other new
        // members); 0.166.0 with a second agentMessage variant listing moderation: v2 alone (undecided: two variants).
        let (hits, _) = closed(&export("0.166.0"));
        assert_eq!(hits, ["codex-app-server-v1"]);
        let (hits, _) = closed(&export("0.174.0"));
        assert_eq!(hits, ["codex-app-server-v2"]);
        let mut without = export("0.174.0");
        agent_message(&mut without)["properties"]
            .as_object_mut()
            .expect("properties")
            .remove("moderation");
        let (hits, got) = closed(&without);
        assert_eq!(hits, ["codex-app-server-v1"]);
        let (truth, why) = got.expect("compared");
        assert_eq!(truth, Truth::Unknown, "{why}");
        assert!(why.contains("contentTokenCount"), "{why}");
        let mut two = export("0.166.0");
        let mut copy = agent_message(&mut two).clone();
        copy["properties"]["moderation"] = json!({"type": "null"});
        two["definitions"]["ThreadItem"]["oneOf"]
            .as_array_mut()
            .expect("variants")
            .push(copy);
        let (hits, got) = closed_in(&two, "codex-app-server-v2");
        assert_eq!(hits, ["codex-app-server-v2"]);
        let (truth, why) = got.expect("compared");
        assert_eq!(truth, Truth::Unknown, "{why}");
        assert!(why.contains("2 branches"), "{why}");
    }

    #[test]
    fn test_027_01_s2bp_fix1_dc_closed_a_non_closed_agent_message_selects_no_family_and_decides_nothing()
     {
        // DC-S2BP-CLOSED (S2BP-R-200, the class of S2B3-R-350): every reader of a ThreadItem variant's members reads
        // them through closed_object(): codex-app-server-v1's members_absent, codex-app-server-v2's members (the
        // CR-054 hold partition checked at table load names exactly these two) and exec's display_decision_absent. An
        // agentMessage variant that is no closed object (agy's probe P1: allOf adding moderation, a $ref beside its
        // properties, additionalProperties true) selects no App Server family (the public group is only
        // `_unselected/family_selection` NOT_RUN) and decides nothing (exec's rule undecided), on each recorded export.
        let moderation = json!({"properties": {"moderation": {"type": "null"}}});
        type Edit<'a> = Box<dyn Fn(&mut Value) + 'a>;
        let shapes: Vec<(&str, Edit<'_>)> = vec![
            (
                "allOf",
                Box::new(|v: &mut Value| v["allOf"] = json!([moderation])),
            ),
            (
                "$ref",
                Box::new(|v: &mut Value| v["$ref"] = json!("#/definitions/AgentMessageModeration")),
            ),
            (
                "additionalProperties",
                Box::new(|v: &mut Value| v["additionalProperties"] = json!(true)),
            ),
        ];
        for version in ["0.166.0", "0.171.0", "0.174.0", "0.177.3"] {
            for (keyword, edit) in &shapes {
                let label = format!("{version} {keyword}");
                let mut file = export(version);
                edit(agent_message(&mut file));
                let work = Work::new(VALIDATION_BUDGET, None);
                let facts = facts(table(), &file, &work);
                assert!(facts.hits.is_empty(), "{label}: {:?}", facts.hits);
                assert!(facts.closed.is_empty(), "{label}: {:?}", facts.closed);
                let (truth, why) = facts
                    .display
                    .get("codex-exec-v1")
                    .cloned()
                    .expect("exec's rule");
                assert_eq!(truth, Truth::Unknown, "{label}: {why}");
                assert!(why.contains(keyword), "{label}: {why}");
                let group = public::group(
                    Transport::AppServer,
                    Some(&facts),
                    "implementation",
                    "suite",
                );
                let cases: Vec<(&str, SuiteStatus)> =
                    group.iter().map(|c| (c.case.as_str(), c.status)).collect();
                assert_eq!(
                    cases,
                    [(
                        public::case_name(
                            Transport::AppServer,
                            public::SENTINEL,
                            public::FAMILY_SELECTION
                        )
                        .as_str(),
                        SuiteStatus::NotRun
                    )],
                    "{label}"
                );
            }
        }
        // The same shape on a second agentMessage variant beside a closed one: no family either (each variant of the
        // type is read, every one must be closed).
        for (base, keyword) in [("0.166.0", "allOf"), ("0.174.0", "additionalProperties")] {
            let mut file = export(base);
            let mut copy = agent_message(&mut file).clone();
            match keyword {
                "allOf" => copy["allOf"] = json!([moderation]),
                _ => copy["additionalProperties"] = json!(true),
            }
            file["definitions"]["ThreadItem"]["oneOf"]
                .as_array_mut()
                .expect("variants")
                .push(copy);
            let (hits, _) = closed(&file);
            assert!(hits.is_empty(), "{base} {keyword}: {hits:?}");
        }
        // Unchanged: the recorded exports select as before.
        assert_eq!(closed(&export("0.166.0")).0, ["codex-app-server-v1"]);
        assert_eq!(closed(&export("0.174.0")).0, ["codex-app-server-v2"]);
        let (hits, got) = closed_in(&export("0.171.0"), "codex-app-server-v2");
        assert_eq!(hits, ["codex-app-server-v2"]);
        assert_eq!(got.expect("compared").0, Truth::Unknown);
    }

    #[test]
    fn test_027_01_s2bp_fix2_r400_a_thread_item_base_object_not_closed_or_unreviewed_selects_no_family_and_decides_nothing()
     {
        // S2BP-R-400 (review B2's probe P3; DC-S2BP-CLOSED extended to the ThreadItem node's base object): the members
        // and combinators of definitions.ThreadItem itself, beside its oneOf, are every variant's too, so they are read
        // through closed_object() like a variant's: a base object that is no closed object (allOf, $ref,
        // additionalProperties true, patternProperties) or one with a member outside the reviewed shared set
        // (completedAtMs and startedAtMs, as 0.166.0's, 0.171.0's and 0.174.0's exports have it) selects no family (the
        // public group is only `_unselected/family_selection` NOT_RUN) and decides nothing (exec's
        // display_decision_absent undecided), on each recorded export.
        type Edit<'a> = Box<dyn Fn(&mut Value) + 'a>;
        let shapes: Vec<(&str, Edit<'_>)> = vec![
            (
                "moderation",
                Box::new(|t: &mut Value| t["properties"]["moderation"] = json!({"type": "null"})),
            ),
            (
                "allOf",
                Box::new(|t: &mut Value| {
                    t["allOf"] = json!([{"properties": {"moderation": {"type": "null"}}}])
                }),
            ),
            (
                "$ref",
                Box::new(|t: &mut Value| t["$ref"] = json!("#/definitions/AgentMessageModeration")),
            ),
            (
                "additionalProperties",
                Box::new(|t: &mut Value| t["additionalProperties"] = json!(true)),
            ),
            (
                "patternProperties",
                Box::new(|t: &mut Value| t["patternProperties"] = json!({"^m": {"type": "null"}})),
            ),
            (
                "turnId",
                Box::new(|t: &mut Value| t["properties"]["turnId"] = json!({"type": "string"})),
            ),
        ];
        for version in ["0.166.0", "0.171.0", "0.174.0", "0.177.3"] {
            let recorded = export(version);
            let base: Vec<&String> = recorded["definitions"]["ThreadItem"]["properties"]
                .as_object()
                .expect("the base object's properties")
                .keys()
                .collect();
            assert_eq!(base, ["completedAtMs", "startedAtMs"], "{version}");
            for (shape, edit) in &shapes {
                let label = format!("{version} {shape}");
                let mut file = recorded.clone();
                edit(&mut file["definitions"]["ThreadItem"]);
                let work = Work::new(VALIDATION_BUDGET, None);
                let facts = facts(table(), &file, &work);
                assert!(facts.hits.is_empty(), "{label}: {:?}", facts.hits);
                assert!(facts.closed.is_empty(), "{label}: {:?}", facts.closed);
                let (truth, why) = facts
                    .display
                    .get("codex-exec-v1")
                    .cloned()
                    .expect("exec's rule");
                assert_eq!(truth, Truth::Unknown, "{label}: {why}");
                assert!(why.contains(shape), "{label}: {why}");
                let group = public::group(
                    Transport::AppServer,
                    Some(&facts),
                    "implementation",
                    "suite",
                );
                let cases: Vec<(&str, SuiteStatus)> =
                    group.iter().map(|c| (c.case.as_str(), c.status)).collect();
                assert_eq!(
                    cases,
                    [(
                        public::case_name(
                            Transport::AppServer,
                            public::SENTINEL,
                            public::FAMILY_SELECTION
                        )
                        .as_str(),
                        SuiteStatus::NotRun
                    )],
                    "{label}"
                );
            }
        }
        // Unchanged: the recorded exports select and decide as before.
        assert_eq!(closed(&export("0.166.0")).0, ["codex-app-server-v1"]);
        assert_eq!(closed(&export("0.174.0")).0, ["codex-app-server-v2"]);
        assert_eq!(closed(&export("0.177.3")).0, ["codex-app-server-v2"]);
        let (hits, got) = closed_in(&export("0.171.0"), "codex-app-server-v2");
        assert_eq!(hits, ["codex-app-server-v2"]);
        assert_eq!(got.expect("compared").0, Truth::Unknown);
        for (version, want) in [
            ("0.166.0", Truth::Yes),
            ("0.171.0", Truth::No),
            ("0.174.0", Truth::No),
            ("0.177.3", Truth::No),
        ] {
            let facts = facts(
                table(),
                &export(version),
                &Work::new(VALIDATION_BUDGET, None),
            );
            assert_eq!(
                facts.display.get("codex-exec-v1").map(|d| d.0),
                Some(want),
                "{version}"
            );
        }
    }

    #[test]
    fn test_027_01_s2bp_fix1_dc_closed_schema_closed_names_a_non_closed_variant_by_its_keyword() {
        // DC-S2BP-CLOSED: the comparison's account of a changed node reads its members through closed_object() too:
        // a variant that is no closed object is named with the keyword that opens it, not as members unchanged.
        let family = table().family("codex-app-server-v1").expect("v1");
        let mut file = export("0.166.0");
        agent_message(&mut file)["allOf"] =
            json!([{"properties": {"moderation": {"type": "null"}}}]);
        let (truth, why) = compare(family, &file, &Work::new(VALIDATION_BUDGET, None));
        assert_eq!(truth, Truth::Unknown, "{why}");
        assert!(
            why.contains("item/agentMessage") && why.contains("allOf"),
            "{why}"
        );
    }

    #[test]
    fn test_027_01_an_unreviewed_optional_member_keeps_old_frames_valid_but_schema_closed_not_run()
    {
        // An unreviewed optional member on v1's agentMessage (hohFuture), then the decision member itself (since
        // CR-054 moderation selects codex-app-server-v2, whose snapshot this subgraph is not either).
        for (member, family) in [
            ("hohFuture", "codex-app-server-v1"),
            ("moderation", "codex-app-server-v2"),
        ] {
            let mut file = export("0.166.0");
            agent_message(&mut file)["properties"][member] =
                json!({"anyOf": [{"type": "object"}, {"type": "null"}], "default": null});
            // The old frame is still valid under the new schema (draft-07 alone would pass it)...
            let frame = json!({"method": "item/completed", "params": {"threadId": "t", "turnId": "r",
                "completedAtMs": 1, "item": {"type": "agentMessage", "id": "m", "text": "x"}}});
            let work = Work::new(VALIDATION_BUDGET, None);
            assert_eq!(frame_valid(Some(&file), &frame, &work), Truth::Yes);
            // ...and the closed comparison of the family it selects is still undecided.
            let (hits, got) = closed_in(&file, family);
            assert_eq!(hits, [family], "{member}");
            let (truth, why) = got.expect("compared");
            assert_eq!(truth, Truth::Unknown, "{member}");
            assert!(why.contains("item/agentMessage"), "{member}: {why}");
            if member == "hohFuture" {
                assert!(why.contains(member), "{why}");
            }
        }
    }

    #[test]
    fn test_027_01_removal_type_nested_and_reference_changes_leave_schema_closed_not_run() {
        type Edit = fn(&mut Value);
        let edits: [(&str, Edit); 6] = [
            ("removed member", |f| {
                agent_message(f)["properties"]
                    .as_object_mut()
                    .expect("properties")
                    .remove("phase");
            }),
            ("type change", |f| {
                agent_message(f)["properties"]["text"]["type"] = json!(["string", "null"]);
            }),
            ("required change", |f| {
                agent_message(f)["required"] = json!(["id", "type"]);
            }),
            ("nested definition change", |f| {
                f["definitions"]["ByteRange"]["properties"]["end"]["type"] = json!("string");
            }),
            ("reference change", |f| {
                f["definitions"]["TurnError"]["properties"]["codexErrorInfo"] =
                    json!({"$ref": "#/definitions/ByteRange"});
            }),
            ("enum change", |f| {
                if let Some(values) = f["definitions"]["MessagePhase"]["enum"].as_array_mut() {
                    values.push(json!("hoh_future"));
                }
            }),
        ];
        for (what, edit) in edits {
            let mut file = export("0.166.0");
            edit(&mut file);
            let (truth, why) = closed(&file).1.expect("compared");
            assert_eq!(truth, Truth::Unknown, "{what}: {why}");
        }
        // An unresolved reference cannot be compared at all.
        let mut file = export("0.166.0");
        agent_message(&mut file)["properties"]["text"] = json!({"$ref": "#/definitions/Nowhere"});
        let (truth, why) = closed(&file).1.expect("compared");
        assert_eq!(truth, Truth::Unknown);
        assert!(why.contains("unresolved reference"), "{why}");
    }

    #[test]
    fn test_027_01_annotations_go_but_a_property_named_title_stays() {
        // Annotation-only changes normalise equal.
        let mut file = export("0.166.0");
        agent_message(&mut file)["properties"]["text"]["description"] = json!("now described");
        agent_message(&mut file)["title"] = json!("Renamed");
        file["definitions"]["AsyncUserInputQuestion"]["properties"]["title"]["description"] =
            json!("the question");
        let (truth, why) = closed(&file).1.expect("compared");
        assert_eq!(truth, Truth::Yes, "{why}");
        // The business field AsyncUserInputQuestion.properties.title is a member, not an annotation (CR049-400).
        let work = Work::new(VALIDATION_BUDGET, None);
        let question = normalised(
            &export("0.166.0")["definitions"]["AsyncUserInputQuestion"],
            0,
            &work,
        )
        .expect("normalised");
        assert_eq!(question["properties"]["title"], json!({"type": "string"}));
        assert_eq!(question["required"], json!(["title"]));
        for edit in [
            |q: &mut Value| {
                q["properties"]
                    .as_object_mut()
                    .expect("properties")
                    .remove("title");
            },
            |q: &mut Value| q["properties"]["title"]["type"] = json!("integer"),
        ] {
            let mut file = export("0.166.0");
            edit(&mut file["definitions"]["AsyncUserInputQuestion"]);
            let (truth, why) = closed(&file).1.expect("compared");
            assert_eq!(truth, Truth::Unknown, "{why}");
            assert!(why.contains("def/AsyncUserInputQuestion"), "{why}");
        }
    }

    #[test]
    fn test_027_01_schema_closed_is_bounded_and_ends_on_cycles() {
        // A spent budget is undecided, never a PASS.
        let file = export("0.166.0");
        let work = Work::new(50, None);
        let facts = facts(table(), &file, &work);
        assert!(facts.hits.is_empty() || facts.closed.values().all(|(t, _)| *t != Truth::Yes));
        // A definition naming itself ends (a visited set), and the new member keeps it undecided.
        let mut file = export("0.166.0");
        file["definitions"]["ByteRange"]["properties"]["next"] =
            json!({"$ref": "#/definitions/ByteRange"});
        let (truth, _) = closed(&file).1.expect("compared");
        assert_eq!(truth, Truth::Unknown);
        // A file without the mapped methods selects no family.
        let mut file = export("0.166.0");
        file["oneOf"]
            .as_array_mut()
            .expect("branches")
            .retain(|b| b["properties"]["method"]["enum"][0] != "item/agentMessage/delta");
        assert!(closed(&file).0.is_empty());
    }

    /// T11S1C-300: the depth limit, independently of the probe's step budget (M13).
    #[test]
    fn test_027_01_low12_normalised_refuses_depth_65_but_accepts_64() {
        fn nested(depth: usize) -> Value {
            (0..depth).fold(
                json!({"type": "string"}),
                |inner, _| json!({"type": "array", "items": inner}),
            )
        }
        let boundary = nested(64);
        assert_eq!(
            normalised(&boundary, 0, &Work::new(VALIDATION_BUDGET, None)),
            Ok(boundary)
        );
        assert_eq!(
            normalised(&nested(65), 0, &Work::new(VALIDATION_BUDGET, None)),
            Err("a schema nested deeper than 64".to_owned())
        );
    }

    /// The 0.166.0 export with `edit` applied, and what the closed comparison makes of it.
    fn mutant(edit: impl Fn(&mut Value)) -> (Vec<String>, Option<(Truth, String)>) {
        let mut file = export("0.166.0");
        edit(&mut file);
        closed(&file)
    }

    fn branch_of<'a>(file: &'a mut Value, method: &str) -> &'a mut Value {
        file["oneOf"]
            .as_array_mut()
            .expect("branches")
            .iter_mut()
            .find(|b| b["properties"]["method"]["enum"][0] == method)
            .expect("the method's branch")
    }

    #[test]
    fn test_027_01_t11s1c_100_duplicate_branches_and_root_keywords_leave_schema_closed_not_run() {
        // agy M8: a second item/completed branch carrying an unreviewed member; the first branch alone is the
        // snapshot's, so reading only the first one passed.
        let (hits, got) = mutant(|f| {
            let mut copy = branch_of(f, "item/completed").clone();
            copy["properties"]["x_unreviewed"] = json!({"type": "string"});
            f["oneOf"].as_array_mut().expect("branches").push(copy);
        });
        assert_eq!(hits, ["codex-app-server-v1"]);
        let (truth, why) = got.expect("compared");
        assert_eq!(truth, Truth::Unknown, "{why}");
        assert!(
            why.contains("item/completed") && why.contains("2 branches"),
            "{why}"
        );
        // agy M9: a second agentMessage variant of ThreadItem with an unreviewed member.
        let (hits, got) = mutant(|f| {
            let mut copy = agent_message(f).clone();
            copy["properties"]["x_unreviewed"] = json!({"type": "string"});
            f["definitions"]["ThreadItem"]["oneOf"]
                .as_array_mut()
                .expect("variants")
                .push(copy);
        });
        assert_eq!(hits, ["codex-app-server-v1"]);
        let (truth, why) = got.expect("compared");
        assert_eq!(truth, Truth::Unknown, "{why}");
        assert!(
            why.contains("agentMessage") && why.contains("2 branches"),
            "{why}"
        );
        // agy M10: a root allOf adding an unreviewed envelope member; the envelope keeps every root keyword.
        let (hits, got) = mutant(|f| {
            f["allOf"] = json!([{"properties": {"x_unreviewed": {"type": "string"}}}]);
        });
        assert_eq!(hits, ["codex-app-server-v1"]);
        let (truth, why) = got.expect("compared");
        assert_eq!(truth, Truth::Unknown, "{why}");
        assert!(why.contains("envelope"), "{why}");
        // A root $ref is kept in the envelope and followed like any other.
        let (_, got) = mutant(|f| {
            f["$ref"] = json!("#/definitions/ByteRange");
        });
        let (truth, why) = got.expect("compared");
        assert_eq!(truth, Truth::Unknown, "{why}");
        // A definition only the envelope references is part of the subgraph (AbsolutePathBuf: in no reviewed node).
        let mut file = export("0.166.0");
        file["properties"]["emittedAtMs"] = json!({"$ref": "#/definitions/AbsolutePathBuf"});
        let snapshot: Snapshot = serde_json::from_slice(
            public::resolve(
                table()
                    .family("codex-app-server-v1")
                    .and_then(|f| f.schema_snapshot.as_ref())
                    .expect("the snapshot"),
            )
            .expect("embedded"),
        )
        .expect("a snapshot");
        let work = Work::new(VALIDATION_BUDGET, None);
        let nodes = subgraph(&file, &snapshot.methods, &snapshot.thread_item_types, &work)
            .expect("a subgraph");
        assert!(!snapshot.nodes.contains_key("def/AbsolutePathBuf"));
        assert!(
            nodes.contains_key("def/AbsolutePathBuf"),
            "{:?}",
            nodes.keys()
        );
    }

    #[test]
    fn test_027_01_t11s1c_100_a_branch_not_tagged_by_a_one_string_enum_is_never_read_past() {
        // agy M11: a ThreadItem variant that is a $ref (untagged at the branch) to an agentMessage-like definition with
        // an unreviewed member: no family is selected on a file the reading cannot index.
        type Edit = fn(&mut Value);
        let untagged: [(&str, Edit); 5] = [
            ("$ref variant", |f| {
                let mut copy = agent_message(f).clone();
                copy["properties"]["x_unreviewed"] = json!({"type": "string"});
                f["definitions"]["AgentMessageTwo"] = copy;
                f["definitions"]["ThreadItem"]["oneOf"]
                    .as_array_mut()
                    .expect("variants")
                    .push(json!({"$ref": "#/definitions/AgentMessageTwo"}));
            }),
            ("two-name method enum", |f| {
                branch_of(f, "turn/started")["properties"]["method"]["enum"] =
                    json!(["turn/started", "item/completed"]);
            }),
            ("const method", |f| {
                let branch = branch_of(f, "turn/started");
                branch["properties"]["method"] = json!({"const": "turn/started", "type": "string"});
            }),
            ("$ref method branch", |f| {
                f["oneOf"]
                    .as_array_mut()
                    .expect("branches")
                    .push(json!({"$ref": "#/definitions/ByteRange"}));
            }),
            ("untagged variant", |f| {
                f["definitions"]["ThreadItem"]["oneOf"]
                    .as_array_mut()
                    .expect("variants")
                    .push(json!({"type": "object", "properties": {"id": {"type": "string"}}}));
            }),
        ];
        for (what, edit) in untagged {
            let (hits, got) = mutant(edit);
            assert!(hits.is_empty(), "{what}: {hits:?}");
            assert!(got.is_none(), "{what}: {got:?}");
        }
    }

    #[test]
    fn test_027_01_t11s1c_100_a_keyword_outside_the_reviewed_sets_fails_closed() {
        // Each keyword family the comparison does not walk: a $ref inside it would never be followed, so a change of
        // what it references would stay invisible. The reason names the keyword. On the agentMessage variant itself
        // such a keyword leaves the variant no closed object, so it selects no family at all (DC-S2BP-CLOSED, M4-T11
        // S2-b' fix 1: nothing is compared); on a member's schema the family is selected and its comparison refuses.
        let refused = [
            (
                "patternProperties",
                json!({"^x": {"$ref": "#/definitions/ByteRange"}}),
            ),
            ("not", json!({"$ref": "#/definitions/ByteRange"})),
            ("if", json!({"$ref": "#/definitions/ByteRange"})),
            ("then", json!({"type": "object"})),
            ("else", json!({"type": "object"})),
            (
                "dependentSchemas",
                json!({"text": {"$ref": "#/definitions/ByteRange"}}),
            ),
            ("unevaluatedProperties", json!(false)),
            ("unevaluatedItems", json!(false)),
            ("prefixItems", json!([{"$ref": "#/definitions/ByteRange"}])),
            ("contains", json!({"type": "string"})),
            ("propertyNames", json!({"type": "string"})),
            ("x-hoh-unknown", json!({"$ref": "#/definitions/ByteRange"})),
        ];
        for (keyword, value) in refused {
            let (hits, got) = mutant(|f| agent_message(f)[keyword] = value.clone());
            assert!(
                hits.is_empty() && got.is_none(),
                "{keyword}: {hits:?} {got:?}"
            );
            let (hits, got) =
                mutant(|f| agent_message(f)["properties"]["text"][keyword] = value.clone());
            assert_eq!(hits, ["codex-app-server-v1"], "{keyword}");
            let (truth, why) = got.expect("compared");
            assert_eq!(truth, Truth::Unknown, "{keyword}: {why}");
            assert!(
                why.contains(&format!("unsupported keyword {keyword:?}")),
                "{keyword}: {why}"
            );
            let work = Work::new(VALIDATION_BUDGET, None);
            let node = json!({"type": "object", "properties": {"a": {keyword: value.clone()}}});
            assert!(normalised(&node, 0, &work).is_err(), "{keyword}");
        }
        // A walked keyword of the wrong form is refused too: a tuple `items`, `properties` that is no map, a list
        // keyword that is no list, a schema position holding no schema.
        for node in [
            json!({"items": [{"type": "string"}]}),
            json!({"properties": [{"type": "string"}]}),
            json!({"anyOf": {"type": "string"}}),
            json!({"additionalProperties": 5}),
            json!({"properties": {"a": "string"}}),
        ] {
            let work = Work::new(VALIDATION_BUDGET, None);
            assert!(normalised(&node, 0, &work).is_err(), "{node}");
        }
        // Another draft's $schema is not read as draft-07.
        let (_, got) =
            mutant(|f| f["$schema"] = json!("https://json-schema.org/draft/2020-12/schema"));
        assert_eq!(got.expect("compared").0, Truth::Unknown);
    }

    #[test]
    fn test_027_01_t11s1c_104_a_spent_budget_never_selects_fewer_families() {
        // agy M12: two App Server families with the same predicate; at no budget may one be selected and not the
        // other (one hit would select it alone, with family_selection PASS).
        let mut value: Value =
            serde_json::from_slice(crate::compat::embedded(public::TABLE_PATH).expect("embedded"))
                .expect("JSON");
        let families = value["families"].as_array_mut().expect("families");
        let mut copy = families
            .iter()
            .find(|f| f["id"] == "codex-app-server-v1")
            .expect("the family")
            .clone();
        copy["id"] = json!("codex-app-server-v1-b");
        families.push(copy);
        let two = Table::parse(&serde_json::to_vec(&value).expect("JSON")).expect("a table");
        let file = export("0.166.0");
        let mut seen = BTreeSet::new();
        for budget in 0..=600 {
            let work = Work::new(budget, None);
            let facts = facts(&two, &file, &work);
            assert_ne!(facts.hits.len(), 1, "budget {budget}: {:?}", facts.hits);
            seen.insert(facts.hits.len());
        }
        assert_eq!(seen, BTreeSet::from([0, 2]));
    }

    #[test]
    fn test_027_01_t11s1c_100_the_reviewed_keyword_sets_are_pinned_and_cover_the_reviewed_export() {
        // The two sets in one place: walked, followed or compared, and annotations; nothing else is read.
        let traversed: Vec<(&str, Read)> = TRAVERSED.to_vec();
        assert_eq!(
            traversed,
            [
                ("properties", Read::Names),
                ("items", Read::One),
                ("additionalProperties", Read::One),
                ("anyOf", Read::List),
                ("oneOf", Read::List),
                ("allOf", Read::List),
                ("$ref", Read::Ref),
                ("type", Read::Compared),
                ("enum", Read::Compared),
                ("const", Read::Compared),
                ("required", Read::Compared),
                ("default", Read::Compared),
                ("format", Read::Compared),
                ("minimum", Read::Compared),
                ("minLength", Read::Compared),
            ]
        );
        assert_eq!(ANNOTATIONS, ["description", "title"]);
        assert_eq!(OUTSIDE_ENVELOPE, ["$schema", "definitions", "oneOf"]);
        // Every keyword of the reviewed snapshot is a compared or walked one (annotations were dropped).
        fn keywords(node: &Value, out: &mut BTreeSet<String>) {
            let Some(object) = node.as_object() else {
                return;
            };
            for (key, value) in object {
                out.insert(key.clone());
                match read_of(key) {
                    Some(Read::Names) => value
                        .as_object()
                        .into_iter()
                        .flat_map(Map::values)
                        .for_each(|s| keywords(s, out)),
                    Some(Read::One) => keywords(value, out),
                    Some(Read::List) => value
                        .as_array()
                        .into_iter()
                        .flatten()
                        .for_each(|s| keywords(s, out)),
                    _ => {}
                }
            }
        }
        // S2BP-R-202: every App Server family's snapshot (codex-app-server-v1 and -v2).
        let mut seen = BTreeSet::new();
        let families: Vec<&public::Family> = table().of(Transport::AppServer).collect();
        assert_eq!(families.len(), 2, "{families:?}");
        for family in families {
            let snapshot: Snapshot = serde_json::from_slice(
                public::resolve(family.schema_snapshot.as_ref().expect("snapshot"))
                    .expect("embedded"),
            )
            .expect("a snapshot");
            snapshot
                .nodes
                .values()
                .for_each(|node| keywords(node, &mut seen));
        }
        let known: BTreeSet<String> = TRAVERSED.iter().map(|(k, _)| (*k).to_owned()).collect();
        assert!(seen.is_subset(&known), "{:?}", seen.difference(&known));
        // An unmapped method listed by two branches leaves the comparison undecided too: which branch is the method's
        // is not decided.
        let (hits, got) = mutant(|f| {
            let copy = branch_of(f, "turn/started").clone();
            f["oneOf"].as_array_mut().expect("branches").push(copy);
        });
        assert_eq!(hits, ["codex-app-server-v1"]);
        let (truth, why) = got.expect("compared");
        assert_eq!(truth, Truth::Unknown, "{why}");
        assert!(why.contains("turn/started in 2 branches"), "{why}");
        // A budget too small for the index selects nothing; enough for it selects the family (indexing is a step per
        // branch and variant, nothing more).
        let file = export("0.166.0");
        let branches = file["oneOf"].as_array().expect("branches").len()
            + file["definitions"]["ThreadItem"]["oneOf"]
                .as_array()
                .expect("variants")
                .len();
        let budget = u64::try_from(branches).expect("small");
        assert!(
            facts(table(), &file, &Work::new(budget - 1, None))
                .hits
                .is_empty()
        );
        assert_eq!(
            facts(table(), &file, &Work::new(budget, None)).hits,
            ["codex-app-server-v1"]
        );
    }

    #[test]
    fn test_027_01_t11s1c_104_an_index_one_step_short_selects_nothing_even_when_it_misses_no_mapped_branch()
     {
        // The last ThreadItem variant moved first: the variant a budget one step short misses is then an unmapped one,
        // and the family's predicate would hold on what was read. A partial index is no index.
        let mut file = export("0.166.0");
        let variants = {
            let variants = file["definitions"]["ThreadItem"]["oneOf"]
                .as_array_mut()
                .expect("variants");
            let last = variants.pop().expect("a variant");
            assert_eq!(last["properties"]["type"]["enum"][0], "contextCompaction");
            variants.insert(0, last);
            variants.len()
        };
        let branches = file["oneOf"].as_array().expect("branches").len() + variants;
        let budget = u64::try_from(branches).expect("small");
        assert!(
            facts(table(), &file, &Work::new(budget - 1, None))
                .hits
                .is_empty()
        );
        assert_eq!(
            facts(table(), &file, &Work::new(budget, None)).hits,
            ["codex-app-server-v1"]
        );
    }

    /// `MessagePhase` is a chain of 63 definitions with 256-byte names. The last holds `children`
    /// boolean properties, or that many `anyOf` members when `list`. Returns the leaf's path length:
    /// `phase/MessagePhase/<name>/…` (one segment per followed definition).
    fn wide_under_phase(children: usize, list: bool) -> (Value, usize) {
        let names: Vec<String> = (0..63)
            .map(|i| format!("{}{:06}", "N".repeat(250), i))
            .collect();
        let mut file = export("0.166.0");
        let defs = file["definitions"].as_object_mut().expect("definitions");
        defs.insert(
            "MessagePhase".to_owned(),
            json!({"$ref": format!("#/definitions/{}", names[0])}),
        );
        for (i, name) in names.iter().enumerate() {
            let node = if i + 1 == names.len() {
                if list {
                    json!({"anyOf": vec![Value::Bool(true); children]})
                } else {
                    let mut props = serde_json::Map::new();
                    for j in 0..children {
                        props.insert(format!("p{j}"), Value::Bool(true));
                    }
                    json!({"properties": props})
                }
            } else {
                json!({"$ref": format!("#/definitions/{}", names[i + 1])})
            };
            defs.insert(name.clone(), node);
        }
        let mut path = String::from("phase/MessagePhase");
        for name in &names {
            path.push('/');
            path.push_str(name);
        }
        (file, path.len())
    }

    /// One shape of [`wide_under_phase`]. The product still says yes (no decision member). The walk
    /// may retain one path per followed definition — `(REF_DEPTH + 2)` copies of the longest path,
    /// every ancestor counted at the leaf's length — and one frame per definition plus one child
    /// cursor. A copy per child is `children` times the leaf path (thousands of times the cap).
    fn assert_wide_walk_is_linear(children: usize, list: bool) {
        let (file, path_len) = wide_under_phase(children, list);
        let text = serde_json::to_vec(&file).expect("serialise");
        let values = json_values(&text);
        assert!(
            values <= MAX_SCHEMA_VALUES,
            "values {values} exceed {MAX_SCHEMA_VALUES}"
        );
        draft7_well_formed(&file, &Work::new(VALIDATION_BUDGET, None)).expect("draft-07");
        walk_account_reset();
        let (truth, why) = display(&file);
        let peak_bytes = walk_peak_path_bytes();
        let peak_frames = walk_peak_frames();
        assert_eq!(truth, Truth::Yes, "{why}");
        // Leaf path plus the member name and `MessagePhase`: 64 followed definitions, depth 64.
        // Cap is `(REF_DEPTH + 2)` full leaf paths: the chain itself (a triangle of shorter
        // prefixes) is about half of that. It does not fit `children` copies — 4_000 x ~16 KiB
        // is ~64 MiB, and the cap is about 1 MiB.
        let byte_cap = (REF_DEPTH + 2) * path_len;
        // One waiting frame per followed definition and one cursor at the wide node.
        let frame_cap = 2 * (REF_DEPTH + 2);
        assert!(
            peak_bytes >= path_len && peak_bytes <= byte_cap,
            "list={list} children={children} path_len={path_len} peak_bytes={peak_bytes} cap={byte_cap} peak_frames={peak_frames}"
        );
        assert!(
            peak_frames >= REF_DEPTH - 4 && peak_frames <= frame_cap,
            "list={list} children={children} peak_frames={peak_frames} cap={frame_cap} peak_bytes={peak_bytes}"
        );
    }

    #[test]
    fn test_011_05_low16_r200_a_wide_child_list_does_not_keep_a_path_per_child() {
        // LOW16-R-200. Keyword, property and list frames each own a `path.to_owned()` of the
        // whole followed chain, and every child is pushed before any is walked. 63 names of 256
        // bytes make that path ~16 KiB; thousands of children then retain tens of mebibytes of
        // copies. The counter sums `path.len()` of frames live at one push (no `/proc`). Both
        // shapes pass `json_values` and `draft7_well_formed`, and the verdict stays yes.
        assert_wide_walk_is_linear(4_000, false);
        assert_wide_walk_is_linear(2_000, true);
    }

    /// `spine` nested `items` around `leaves` boolean properties.
    fn comb(spine: usize, leaves: usize) -> Value {
        let mut props = serde_json::Map::new();
        for j in 0..leaves {
            props.insert(format!("p{j}"), Value::Bool(true));
        }
        let mut node = json!({"properties": props});
        for _ in 0..spine {
            node = json!({"items": node});
        }
        node
    }

    #[test]
    fn test_011_05_low16_r201_a_comb_is_normalised_once() {
        // LOW16-R-201. `normalised` spends one step per schema node and one per keyword. A comb
        // is `2` steps per `items` wrapper, `2` for the properties object and one per boolean
        // leaf. The round-1 walk normalises that comb once (60 x 60_000 → 60_122, plus 106 steps
        // for the rest of this recorded file: 60_228). Normalising again at every wrapper is
        // about `spine * leaves` steps (3_723_952 at this size) and still under the 4_000_000
        // budget, so the verdict stays yes while the cost does not. The walk spends exactly
        // one comb plus the 106 steps the round-1 walk spent on the rest of this file
        // (60_228), plus 10 for ThreadItem's two base members it reads since LOW16-R-103
        // (`completedAtMs`, `startedAtMs`: one node and four keywords each): 60_238. A second
        // normalisation of the leaf is another ~60_122 and fails.
        let (spine, leaves) = (60_usize, 60_000_usize);
        let mut file = export("0.166.0");
        file["definitions"]["MessagePhase"] = comb(spine, leaves);
        let prep = Work::new(VALIDATION_BUDGET, None);
        let index = Index::of(&file, &prep).expect("index");
        let variants = index
            .members_of("agentMessage")
            .expect("variant")
            .expect("closed");
        assert_eq!(variants.len(), 1, "one agentMessage variant");
        let rule = table()
            .families
            .iter()
            .find_map(|family| family.display_decision.clone())
            .expect("display rule");
        let work = Work::new(VALIDATION_BUDGET, None);
        let found = nested_display_decision(&rule, variants[0], &index, &file, &work);
        let steps = VALIDATION_BUDGET - work.left();
        let one = u64::try_from(2 * spine + 2 + leaves).expect("comb steps fit");
        let base = 2 * (1 + 4);
        assert_eq!(found, Ok(None), "{found:?}");
        assert_eq!(
            steps,
            one + 106 + base,
            "steps {steps}; one normalisation is {one}; a per-level renormalisation is about {}",
            spine * leaves
        );
    }

    /// `MessagePhase` replaced by `schema`. Two definitions sit beside it: one property named
    /// `moderation`, and one schema `normalised` cannot read (`not`).
    fn phase_holds(schema: Value) -> Value {
        let mut file = export("0.166.0");
        file["definitions"]["HohDecision"] = json!({
            "properties": {"moderation": {"type": "null"}}
        });
        file["definitions"]["HohOpaque"] = json!({"not": {}});
        file["definitions"]["MessagePhase"] = schema;
        file
    }

    #[test]
    fn test_011_05_low16_r202_the_first_in_walk_order_decides() {
        // LOW16-R-202. Map iteration order (keywords and property names) and list order are the
        // depth-first order. The decision member and the unreadable schema are different
        // definitions; whichever the walk reaches first decides No or Unknown. Reversing every
        // push, only keywords, or only list members swaps the matching pair.
        let decision = json!({"$ref": "#/definitions/HohDecision"});
        let opaque = json!({"$ref": "#/definitions/HohOpaque"});
        let check = |schema: Value, decides: bool| {
            let (truth, why) = display(&phase_holds(schema));
            if decides {
                assert_eq!(truth, Truth::No, "{why}");
                assert!(why.contains("moderation"), "{why}");
            } else {
                assert_eq!(truth, Truth::Unknown, "{why}");
                assert!(
                    why.contains("unsupported keyword") && why.contains("not"),
                    "{why}"
                );
            }
        };
        // List order: the first `anyOf` member.
        check(json!({"anyOf": [decision.clone(), opaque.clone()]}), true);
        check(json!({"anyOf": [opaque.clone(), decision.clone()]}), false);
        // Keyword order: `allOf` sorts before `anyOf`.
        check(
            json!({"allOf": [decision.clone()], "anyOf": [opaque.clone()]}),
            true,
        );
        check(
            json!({"allOf": [opaque.clone()], "anyOf": [decision.clone()]}),
            false,
        );
        // Property-name order: `aaa` sorts before `zzz`.
        check(
            json!({"properties": {"aaa": decision.clone(), "zzz": opaque.clone()}}),
            true,
        );
        check(
            json!({"properties": {"aaa": opaque, "zzz": decision}}),
            false,
        );
    }
}
