//! `probe::closed` (docs/adr/ADR-043.md decision 2, the closed comparison of the Codex App Server, CR049-100/205/400): inside the probe's
//! schema reading, with its budget, which App Server families the tested `ServerNotification.json` selects (decision 3)
//! and, for each, whether the reviewed subgraph it describes equals the family's reviewed snapshot. The subgraph is the
//! root `properties` (`envelope`), the `oneOf` branch of every mapped method (`method/<m>`), `ThreadItem` without its
//! variants (`def/ThreadItem`) and each mapped variant (`item/<type>`), and every definition they reference,
//! transitively (`def/<name>`), walked with a visited set (cycles end) and a step per node and element. Normalised only
//! at schema-node level: `description` and `title` are dropped from schema objects; property names (`properties` keys)
//! are never touched. Any member added, removed or changed, an unresolved reference or a spent budget leaves the case
//! undecided (NOT_RUN): a schema that still accepts the old frames proves nothing about a new member's meaning.

use super::*;
use crate::compat::public::{self, SchemaFacts, Selection, Table};
use serde_json::{Map, Value};
use std::collections::BTreeSet;

/// The keywords whose value is a map of names to schemas, one schema, or a list of schemas.
const SCHEMA_MAP: &str = "properties";
const SCHEMA_ONE: [&str; 2] = ["items", "additionalProperties"];
const SCHEMA_LIST: [&str; 3] = ["anyOf", "oneOf", "allOf"];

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

/// The facts of the tested `ServerNotification.json` (`notifications`, as written) for the public groups, within
/// `work`.
pub(super) fn facts(table: &Table, notifications: &Value, work: &Work) -> SchemaFacts {
    let mut hits = Vec::new();
    for family in table.of(Transport::AppServer) {
        if let Selection::Schema {
            file,
            methods,
            methods_absent,
            thread_item_types,
        } = &family.selection
            && file == "ServerNotification.json"
            && selects(
                notifications,
                methods,
                methods_absent,
                thread_item_types,
                work,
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
    SchemaFacts { hits, closed }
}

/// The methods a protocol file's root `oneOf` lists, a step each; `None` past the budget.
fn listed_methods(file: &Value, work: &Work) -> Option<BTreeSet<String>> {
    let mut out = BTreeSet::new();
    for branch in file["oneOf"].as_array().into_iter().flatten() {
        for name in branch["properties"]["method"]["enum"]
            .as_array()
            .into_iter()
            .flatten()
        {
            if !work.spend(1) {
                return None;
            }
            if let Some(name) = name.as_str() {
                out.insert(name.to_owned());
            }
        }
    }
    Some(out)
}

/// The discriminants of `ThreadItem`'s variants, a step each; `None` past the budget.
fn item_types(file: &Value, work: &Work) -> Option<BTreeSet<String>> {
    let mut out = BTreeSet::new();
    for branch in file["definitions"]["ThreadItem"]["oneOf"]
        .as_array()
        .into_iter()
        .flatten()
    {
        if !work.spend(1) {
            return None;
        }
        if let Some(tag) = branch["properties"]["type"]["enum"][0].as_str() {
            out.insert(tag.to_owned());
        }
    }
    Some(out)
}

/// Whether the file satisfies a family's selection predicate (an undecided one is no hit).
fn selects(
    file: &Value,
    methods: &[String],
    absent: &[String],
    thread_item_types: &[String],
    work: &Work,
) -> bool {
    let (Some(listed), Some(types)) = (listed_methods(file, work), item_types(file, work)) else {
        return false;
    };
    methods.iter().all(|m| listed.contains(m))
        && absent.iter().all(|m| !listed.contains(m))
        && thread_item_types.iter().all(|t| types.contains(t))
}

/// A schema node normalised at schema-node level: `description` and `title` dropped from it and from every schema
/// below it (`properties` values, `items`, `additionalProperties`, the members of `anyOf`/`oneOf`/`allOf`); property
/// names and every other keyword's value kept as written. `Err` past the budget or nested deeper than [`REF_DEPTH`].
pub(super) fn normalised(node: &Value, depth: usize, work: &Work) -> Result<Value, String> {
    if !work.spend(1) {
        return Err("the schema was not compared within the probe's budget".to_owned());
    }
    if depth > REF_DEPTH {
        return Err(format!("a schema nested deeper than {REF_DEPTH}"));
    }
    let Some(object) = node.as_object() else {
        return Ok(node.clone());
    };
    let mut out = Map::new();
    for (key, value) in object {
        if !work.spend(1) {
            return Err("the schema was not compared within the probe's budget".to_owned());
        }
        let kept = match key.as_str() {
            "description" | "title" => continue,
            SCHEMA_MAP => match value.as_object() {
                Some(props) => {
                    let mut named = Map::new();
                    for (name, schema) in props {
                        named.insert(name.clone(), normalised(schema, depth + 1, work)?);
                    }
                    Value::Object(named)
                }
                None => value.clone(),
            },
            k if SCHEMA_ONE.contains(&k) => normalised(value, depth + 1, work)?,
            k if SCHEMA_LIST.contains(&k) => match value.as_array() {
                Some(members) => Value::Array(
                    members
                        .iter()
                        .map(|m| normalised(m, depth + 1, work))
                        .collect::<Result<_, _>>()?,
                ),
                None => value.clone(),
            },
            _ => value.clone(),
        };
        out.insert(key.clone(), kept);
    }
    Ok(Value::Object(out))
}

/// The definitions a normalised node references (`#/definitions/<name>`), in schema positions only; `Err` for another
/// reference form.
fn references(node: &Value, out: &mut Vec<String>, work: &Work) -> Result<(), String> {
    if !work.spend(1) {
        return Err("the schema was not compared within the probe's budget".to_owned());
    }
    let Some(object) = node.as_object() else {
        return Ok(());
    };
    for (key, value) in object {
        match key.as_str() {
            "$ref" => {
                let name = value
                    .as_str()
                    .and_then(|r| r.strip_prefix("#/definitions/"))
                    .ok_or_else(|| format!("an unsupported reference {value}"))?;
                out.push(name.to_owned());
            }
            SCHEMA_MAP => {
                for schema in value.as_object().into_iter().flat_map(Map::values) {
                    references(schema, out, work)?;
                }
            }
            k if SCHEMA_ONE.contains(&k) => references(value, out, work)?,
            k if SCHEMA_LIST.contains(&k) => {
                for member in value.as_array().into_iter().flatten() {
                    references(member, out, work)?;
                }
            }
            _ => {}
        }
    }
    Ok(())
}

/// The reviewed subgraph of `file` for the `methods` and `ThreadItem` variants `thread_item_types`, node by node,
/// normalised; `Err` for a missing method or variant, an unresolved reference or a spent budget.
pub(super) fn subgraph(
    file: &Value,
    methods: &[String],
    thread_item_types: &[String],
    work: &Work,
) -> Result<BTreeMap<String, Value>, String> {
    let empty = Map::new();
    let defs = file["definitions"].as_object().unwrap_or(&empty);
    let mut nodes = BTreeMap::new();
    nodes.insert(
        "envelope".to_owned(),
        normalised(
            &serde_json::json!({"properties": file.get("properties").cloned().unwrap_or(Value::Object(Map::new()))}),
            0,
            work,
        )?,
    );
    let mut todo = Vec::new();
    for method in methods {
        let branch = file["oneOf"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|b| {
                b["properties"]["method"]["enum"]
                    .as_array()
                    .is_some_and(|names| names.iter().any(|n| n == method.as_str()))
            })
            .ok_or_else(|| format!("ServerNotification.json lists no {method}"))?;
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
            let mut base = def.as_object().cloned().unwrap_or_default();
            let variants = base.remove("oneOf");
            let node = normalised(&Value::Object(base), 0, work)?;
            references(&node, &mut todo, work)?;
            nodes.insert("def/ThreadItem".to_owned(), node);
            for tag in thread_item_types {
                let variant = variants
                    .iter()
                    .flat_map(|v| v.as_array().into_iter().flatten())
                    .find(|v| v["properties"]["type"]["enum"][0] == tag.as_str())
                    .ok_or_else(|| format!("ThreadItem has no variant {tag}"))?;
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
    if let Some(props) = object.get(SCHEMA_MAP).and_then(Value::as_object) {
        out.insert(path.clone(), props.keys().cloned().collect());
        for (name, schema) in props {
            objects(schema, format!("{path}/properties/{name}"), out);
        }
    }
    for key in SCHEMA_ONE {
        if let Some(schema) = object.get(key) {
            objects(schema, format!("{path}/{key}"), out);
        }
    }
    for key in SCHEMA_LIST {
        for (i, member) in object
            .get(key)
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .enumerate()
        {
            objects(member, format!("{path}/{key}/{i}"), out);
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
            let props = |v: &Value| -> BTreeSet<String> {
                v["properties"]
                    .as_object()
                    .map(|p| p.keys().cloned().collect())
                    .unwrap_or_default()
            };
            let (now, was) = (props(node), props(reviewed));
            let new: Vec<&String> = now.difference(&was).collect();
            let gone: Vec<&String> = was.difference(&now).collect();
            let other: Vec<&String> = now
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
        let work = Work::new(VALIDATION_BUDGET, None);
        let facts = facts(table(), file, &work);
        let closed = facts.closed.get("codex-app-server-v1").cloned();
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
        // 0.171.0 still selects the family, but its subgraph has unreviewed members: never PASS.
        let (hits, got) = closed(&export("0.171.0"));
        assert_eq!(hits, ["codex-app-server-v1"]);
        let (truth, why) = got.expect("compared");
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

    #[test]
    fn test_027_01_an_unreviewed_optional_member_keeps_old_frames_valid_but_schema_closed_not_run()
    {
        let mut file = export("0.166.0");
        agent_message(&mut file)["properties"]["moderation"] =
            json!({"anyOf": [{"type": "object"}, {"type": "null"}], "default": null});
        // The old frame is still valid under the new schema (draft-07 alone would pass it)...
        let frame = json!({"method": "item/completed", "params": {"threadId": "t", "turnId": "r",
            "completedAtMs": 1, "item": {"type": "agentMessage", "id": "m", "text": "x"}}});
        let work = Work::new(VALIDATION_BUDGET, None);
        assert_eq!(frame_valid(Some(&file), &frame, &work), Truth::Yes);
        // ...and the closed comparison is still undecided.
        let (truth, why) = closed(&file).1.expect("compared");
        assert_eq!(truth, Truth::Unknown);
        assert!(
            why.contains("item/agentMessage") && why.contains("moderation"),
            "{why}"
        );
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
}
