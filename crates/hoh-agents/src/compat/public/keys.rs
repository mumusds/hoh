//! The reviewed key sets of a protocol family (docs/adr/ADR-043.md decision 2, the boundary of the schema-less transports, CR049-401): for
//! every object path the public projection reads, the complete key set split into `mapped` (read, with the JSON types
//! it may have) and `reviewed_ignored` (never projected; not recursed, so an opaque object is ignored whole). A
//! dynamic-key map (`maps`, e.g. claude's `result.modelUsage`) never reports a new key, only each value object against
//! its spec; an open parameter bag (`bags`, e.g. claude's `tool_use.input`) never reports its own keys, its whitelisted
//! fields alone being read. Everything else is closed, and the check either recognises a shape or reports it
//! (T11S1C-101, -102): a key outside the reviewed set, a mapped key of another type, a value that is no object where
//! the table reviews an object (a map's value, an object array's element), a discriminator naming no reviewed variant,
//! a `required` member (the identity and body members a projection reads) missing, an object nested past the bound,
//! and a frame whose key the table neither reviews nor lists as never projected (`unprojected`) are each a finding.
//! [`check`] is pure; the offline `reviewed_keys` case uses it, and so does every mapping normaliser before it projects
//! a frame (the runtime guard of decisions 2 and 4, `crate::public_stream`).

use serde::Deserialize;
use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet};

/// How deep specs may nest in a table and objects in a checked frame; deeper is a table problem or a finding.
pub const MAX_DEPTH: usize = 32;

/// One object's reviewed keys, or a discriminated choice of them.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Spec {
    /// Keys the projection reads, each with the JSON types (`string`, `integer`, `number`, `boolean`, `null`,
    /// `object`, `array`, joined by `|`) its value may have.
    #[serde(default)]
    pub mapped: BTreeMap<String, String>,
    /// Keys reviewed and never projected.
    #[serde(default)]
    pub reviewed_ignored: Vec<String>,
    /// Keys whose whole value a dedicated strict reader decides (CR-054: agentMessage's `moderation`, read by the
    /// final-answer hold); the guard checks nothing inside them.
    #[serde(default)]
    pub decisions: Vec<String>,
    /// Mapped keys every object of the spec must hold: the identity and body members its projection reads (their
    /// absence is a finding, never an empty value: docs/adr/ADR-043.md decision 4).
    #[serde(default)]
    pub required: Vec<String>,
    /// Mapped object keys checked as closed objects.
    #[serde(default)]
    pub objects: BTreeMap<String, Spec>,
    /// Mapped dynamic-key maps: each value must be an object, checked against the spec; the keys themselves are free.
    #[serde(default)]
    pub maps: BTreeMap<String, Spec>,
    /// Mapped open parameter bags and the fields read from them (as strings).
    #[serde(default)]
    pub bags: BTreeMap<String, Vec<String>>,
    /// Mapped arrays of objects: each element must be an object, checked against the spec (usually a discriminated
    /// one).
    #[serde(default)]
    pub arrays: BTreeMap<String, Spec>,
    /// Mapped arrays of values that are no objects: each element's JSON types (as `mapped`'s).
    #[serde(default)]
    pub elements: BTreeMap<String, String>,
    /// A discriminated object: the variant named by this key's string value applies; a tag listed in `unprojected` is
    /// reviewed as never projected and not checked; any other tag, or no string tag, is a finding.
    #[serde(default)]
    pub discriminator: Option<String>,
    #[serde(default)]
    pub variants: BTreeMap<String, Spec>,
    #[serde(default)]
    pub unprojected: Vec<String>,
    /// A spec shared by the table (`shared`), by name; a spec naming one has no other member.
    #[serde(default, rename = "$shared")]
    pub shared: Option<String>,
}

/// A family's reviewed-key table (`tests/fixtures/protocol/families/<id>/reviewed-keys.json`).
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Table {
    pub schema_version: String,
    pub family: String,
    pub mapping_revision: u32,
    /// How a frame's key is read: `claude` (`type`, with `/subtype` for system and result records), `type` or `method`.
    pub frame_key: String,
    pub sources: String,
    /// The projected frames by key; a key ending in `/*` stands for every subtype of a `<type>/<subtype>` key (not for
    /// the bare `<type>`).
    pub frames: BTreeMap<String, Spec>,
    /// The frame keys reviewed as never projected: not checked.
    #[serde(default)]
    pub unprojected: Vec<String>,
    /// For the `method` rule: a frame without `method` that has `id` and exactly one of `result` and `error` (a
    /// JSON-RPC response, routed by its id and never projected) is not checked.
    #[serde(default)]
    pub responses_unprojected: bool,
    #[serde(default)]
    pub shared: BTreeMap<String, Spec>,
}

/// Something the check found.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum Finding {
    /// A frame the table does not cover: its key (`None`: it has none) is neither reviewed nor reviewed as never
    /// projected.
    Frame { key: Option<String> },
    /// A key outside the reviewed set of the object at `path`.
    Unreviewed { path: String, key: String },
    /// A mapped key, a map's value or an array's element (`key` its name or index) whose value is not of its reviewed
    /// types; a discriminator that is no string.
    Type {
        path: String,
        key: String,
        want: String,
        got: String,
    },
    /// An object whose discriminator `key` names neither a reviewed variant nor a tag reviewed as never projected.
    Variant {
        path: String,
        key: String,
        tag: String,
    },
    /// A required member `key` the object at `path` lacks.
    Missing { path: String, key: String },
    /// An object nested deeper than [`MAX_DEPTH`], not checked.
    Depth { path: String },
    /// A spec the table cannot resolve (a `$shared` name it lacks; a parsed table has none).
    Table { path: String, why: String },
}

const TYPES: [&str; 7] = [
    "string", "integer", "number", "boolean", "null", "object", "array",
];

fn type_name(v: &Value) -> &'static str {
    match v {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(n) if n.is_i64() || n.is_u64() => "integer",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

fn type_ok(want: &str, v: &Value) -> bool {
    let got = type_name(v);
    want.split('|')
        .any(|t| t == got || (t == "number" && got == "integer"))
}

fn types_include(types: Option<&String>, want: &str) -> bool {
    types.is_some_and(|types| types.split('|').any(|t| t == want))
}

impl Spec {
    /// Whether the spec has a member besides `$shared`.
    fn has_members(&self) -> bool {
        !(self.mapped.is_empty()
            && self.reviewed_ignored.is_empty()
            && self.decisions.is_empty()
            && self.required.is_empty()
            && self.objects.is_empty()
            && self.maps.is_empty()
            && self.bags.is_empty()
            && self.arrays.is_empty()
            && self.elements.is_empty()
            && self.discriminator.is_none()
            && self.variants.is_empty()
            && self.unprojected.is_empty())
    }
}

fn twice<'a>(names: impl IntoIterator<Item = &'a String>) -> Vec<&'a String> {
    let mut seen = BTreeSet::new();
    names.into_iter().filter(|n| !seen.insert(*n)).collect()
}

impl Table {
    /// Parse and check a table: every spec well formed ([`Table::problems`] empty).
    pub fn parse(bytes: &[u8]) -> Result<Table, String> {
        let table: Table =
            serde_json::from_slice(bytes).map_err(|e| format!("reviewed keys: {e}"))?;
        let problems = table.problems();
        if problems.is_empty() {
            Ok(table)
        } else {
            Err(format!("reviewed keys: {}", problems.join("; ")))
        }
    }

    /// Why the table is not well formed: a schema version other than 1.0, an unknown frame-key rule, a spec whose
    /// mapped and reviewed_ignored keys overlap, an unknown type name, an object/map/bag/array key that is not mapped
    /// with the type it is read as, a mapped object read by no object, map or bag spec, a mapped array without exactly
    /// one of an element spec and element types, an unknown element type, a discriminated spec with own
    /// keys or without variants, never-projected tags or frame keys that are also reviewed or listed twice, a
    /// `$shared` name the table lacks, a `$shared` spec with other members or naming another `$shared` spec (a chain or
    /// a cycle), or specs nested deeper than [`MAX_DEPTH`].
    pub fn problems(&self) -> Vec<String> {
        let mut out = Vec::new();
        if self.schema_version != "1.0" {
            out.push(format!("schema_version {:?}", self.schema_version));
        }
        if !matches!(self.frame_key.as_str(), "claude" | "type" | "method") {
            out.push(format!("frame_key {:?}", self.frame_key));
        }
        if self.responses_unprojected && self.frame_key != "method" {
            out.push("responses_unprojected without the method rule".to_owned());
        }
        for key in twice(&self.unprojected) {
            out.push(format!("unprojected: {key:?} listed twice"));
        }
        for key in &self.unprojected {
            if key.is_empty() || self.frame_spec(key).is_some() {
                out.push(format!(
                    "unprojected: {key:?} is also a reviewed frame or empty"
                ));
            }
        }
        for (name, spec) in &self.frames {
            self.spec_problems(&format!("frames/{name}"), spec, 0, &mut out);
        }
        for (name, spec) in &self.shared {
            self.spec_problems(&format!("shared/{name}"), spec, 0, &mut out);
        }
        out
    }

    fn spec_problems(&self, path: &str, spec: &Spec, depth: usize, out: &mut Vec<String>) {
        if depth > MAX_DEPTH {
            out.push(format!("{path}: nested deeper than {MAX_DEPTH}"));
            return;
        }
        if let Some(name) = &spec.shared {
            match self.shared.get(name) {
                None => out.push(format!("{path}: no shared spec {name:?}")),
                Some(shared) if shared.shared.is_some() => out.push(format!(
                    "{path}: the shared spec {name:?} names another shared spec"
                )),
                Some(_) => {}
            }
            if spec.has_members() {
                out.push(format!("{path}: a $shared spec has other members"));
            }
            return;
        }
        if let Some(key) = &spec.discriminator {
            if key.is_empty() || spec.variants.is_empty() {
                out.push(format!("{path}: a discriminator without variants"));
            }
            if !spec.mapped.is_empty()
                || !spec.reviewed_ignored.is_empty()
                || !spec.decisions.is_empty()
                || !spec.required.is_empty()
                || !spec.objects.is_empty()
                || !spec.maps.is_empty()
                || !spec.bags.is_empty()
                || !spec.arrays.is_empty()
                || !spec.elements.is_empty()
            {
                out.push(format!("{path}: a discriminated spec has own keys"));
            }
            for tag in twice(&spec.unprojected) {
                out.push(format!("{path}: unprojected tag {tag:?} listed twice"));
            }
            for tag in &spec.unprojected {
                if spec.variants.contains_key(tag) {
                    out.push(format!("{path}: {tag:?} is both a variant and unprojected"));
                }
            }
            for (tag, variant) in &spec.variants {
                self.spec_problems(&format!("{path}[{tag}]"), variant, depth + 1, out);
                // T11S1C-301: a $shared variant is only checked for reference validity here. Loading does not
                // yet require its resolved spec to map this discriminator. check_object resolves it and still
                // reports an unmapped discriminator as Unreviewed; loading such a table grants no exception to
                // the runtime check. None of the shipped tables uses a $shared variant. This conservative limit
                // is documented rather than relaxing the runtime guard.
                if !variant.mapped.contains_key(key) && variant.shared.is_none() {
                    out.push(format!(
                        "{path}[{tag}]: the discriminator {key:?} is not mapped"
                    ));
                }
            }
            return;
        }
        if !spec.variants.is_empty() || !spec.unprojected.is_empty() {
            out.push(format!(
                "{path}: variants or unprojected tags without a discriminator"
            ));
        }
        for key in &spec.reviewed_ignored {
            if spec.mapped.contains_key(key) {
                out.push(format!("{path}: {key:?} both mapped and reviewed_ignored"));
            }
        }
        for key in twice(&spec.reviewed_ignored) {
            out.push(format!("{path}: {key:?} listed twice"));
        }
        // A decision member is read whole by its own strict reader (CR-054): never also mapped or ignored, listed once.
        for key in &spec.decisions {
            if spec.mapped.contains_key(key) || spec.reviewed_ignored.contains(key) {
                out.push(format!(
                    "{path}: decision {key:?} also mapped or reviewed_ignored"
                ));
            }
        }
        for key in twice(&spec.decisions) {
            out.push(format!("{path}: decision {key:?} listed twice"));
        }
        for key in twice(&spec.required) {
            out.push(format!("{path}: required {key:?} listed twice"));
        }
        for key in &spec.required {
            if !spec.mapped.contains_key(key) {
                out.push(format!("{path}: required {key:?} is not mapped"));
            }
        }
        for (key, types) in &spec.mapped {
            if types.is_empty() || !types.split('|').all(|t| TYPES.contains(&t)) {
                out.push(format!("{path}/{key}: type {types:?}"));
            }
            // An object the projection reads is reviewed: closed, a map of reviewed values, or a bag.
            if types_include(Some(types), "object")
                && !spec.objects.contains_key(key)
                && !spec.maps.contains_key(key)
                && !spec.bags.contains_key(key)
            {
                out.push(format!("{path}/{key}: a mapped object without a spec"));
            }
            // An array the projection reads has reviewed elements: objects of a spec, or values of types.
            if types_include(Some(types), "array")
                && spec.arrays.contains_key(key) == spec.elements.contains_key(key)
            {
                out.push(format!(
                    "{path}/{key}: a mapped array needs exactly one of an element spec and element types"
                ));
            }
        }
        for (key, types) in &spec.elements {
            if types.is_empty() || !types.split('|').all(|t| TYPES.contains(&t)) {
                out.push(format!("{path}/{key}: element type {types:?}"));
            }
        }
        let read_as = spec
            .objects
            .keys()
            .chain(spec.maps.keys())
            .chain(spec.bags.keys())
            .map(|k| (k, "object"))
            .chain(
                spec.arrays
                    .keys()
                    .chain(spec.elements.keys())
                    .map(|k| (k, "array")),
            );
        for (key, want) in read_as {
            if !types_include(spec.mapped.get(key), want) {
                out.push(format!(
                    "{path}/{key}: checked as {want} but not mapped as one"
                ));
            }
        }
        for (key, inner) in spec.objects.iter().chain(&spec.maps).chain(&spec.arrays) {
            self.spec_problems(&format!("{path}/{key}"), inner, depth + 1, out);
        }
    }

    /// The key of `frame` by the table's rule; `None` for a frame without one.
    pub fn frame_key(&self, frame: &Value) -> Option<String> {
        match self.frame_key.as_str() {
            "claude" => crate::known::claude_key(frame),
            "method" => frame["method"].as_str().map(str::to_owned),
            _ => frame["type"].as_str().map(str::to_owned),
        }
    }

    /// The spec of a frame key: exact, else, for a `<type>/<subtype>` key, the table's `<type>/*` entry.
    fn frame_spec(&self, key: &str) -> Option<&Spec> {
        self.frames.get(key).or_else(|| {
            key.split_once('/')
                .and_then(|(head, _)| self.frames.get(&format!("{head}/*")))
        })
    }

    /// Whether the table reviews the frame key `key`: a reviewed frame (exactly or by `<type>/*`) or one reviewed as
    /// never projected.
    pub fn covers(&self, key: &str) -> bool {
        self.frame_spec(key).is_some() || self.unprojected.iter().any(|k| k == key)
    }

    /// The reviewed spec of `frame`: none when its key is not a reviewed frame (never projected, or not covered).
    pub fn frame_spec_of(&self, frame: &Value) -> Option<&Spec> {
        self.frame_key(frame).and_then(|key| self.frame_spec(&key))
    }

    /// Whether `frame` is a JSON-RPC response the table reviews as never projected.
    fn is_unprojected_response(&self, frame: &Value) -> bool {
        self.responses_unprojected
            && frame.as_object().is_some_and(|f| {
                !f.contains_key("method")
                    && f.contains_key("id")
                    && (f.contains_key("result") != f.contains_key("error"))
            })
    }

    /// Check `frame` (pure): empty when the frame is reviewed as never projected or every object the projection reads
    /// has only reviewed keys of their reviewed types; otherwise each finding, sorted. A frame the table does not
    /// cover is a finding, never an empty list.
    pub fn check(&self, frame: &Value) -> Vec<Finding> {
        let mut out = Vec::new();
        match (self.frame_key(frame), frame.as_object()) {
            (Some(key), Some(object)) => match self.frame_spec(&key) {
                Some(spec) => self.check_object(&key, spec, object, 0, &mut out),
                None if self.unprojected.contains(&key) => {}
                None => out.push(Finding::Frame { key: Some(key) }),
            },
            _ if self.is_unprojected_response(frame) => {}
            _ => out.push(Finding::Frame { key: None }),
        }
        out.sort();
        out.dedup();
        out
    }

    /// Check the object `value` at `path` against `spec`.
    fn check_object(
        &self,
        path: &str,
        spec: &Spec,
        object: &Map<String, Value>,
        depth: usize,
        out: &mut Vec<Finding>,
    ) {
        if depth > MAX_DEPTH {
            out.push(Finding::Depth {
                path: path.to_owned(),
            });
            return;
        }
        let spec = match &spec.shared {
            Some(name) => match self.shared.get(name) {
                Some(shared) if shared.shared.is_none() => shared,
                _ => {
                    out.push(Finding::Table {
                        path: path.to_owned(),
                        why: format!("the shared spec {name:?} does not resolve"),
                    });
                    return;
                }
            },
            None => spec,
        };
        if let Some(key) = &spec.discriminator {
            match object.get(key) {
                Some(Value::String(tag)) => {
                    if let Some(variant) = spec.variants.get(tag) {
                        self.check_object(path, variant, object, depth + 1, out);
                    } else if !spec.unprojected.contains(tag) {
                        out.push(Finding::Variant {
                            path: path.to_owned(),
                            key: key.clone(),
                            tag: tag.clone(),
                        });
                    }
                }
                other => out.push(Finding::Type {
                    path: path.to_owned(),
                    key: key.clone(),
                    want: "string".to_owned(),
                    got: other.map_or("absent", type_name).to_owned(),
                }),
            }
            return;
        }
        let element = |out: &mut Vec<Finding>, path: &str, key: String, item: &Value| {
            out.push(Finding::Type {
                path: path.to_owned(),
                key,
                want: "object".to_owned(),
                got: type_name(item).to_owned(),
            });
        };
        for (key, v) in object {
            if let Some(types) = spec.mapped.get(key) {
                if !type_ok(types, v) {
                    out.push(Finding::Type {
                        path: path.to_owned(),
                        key: key.clone(),
                        want: types.clone(),
                        got: type_name(v).to_owned(),
                    });
                    continue;
                }
                let inner = format!("{path}/{key}");
                // A value of another reviewed type (`object|null` holding null) has nothing to check inside.
                if let (Some(nested), Some(v)) = (spec.objects.get(key), v.as_object()) {
                    self.check_object(&inner, nested, v, depth + 1, out);
                }
                // A bag's own keys are free; a whitelisted field it holds is read as a string.
                if let (Some(fields), Some(bag)) = (spec.bags.get(key), v.as_object()) {
                    for field in fields {
                        if let Some(value) = bag.get(field)
                            && !value.is_string()
                        {
                            out.push(Finding::Type {
                                path: inner.clone(),
                                key: field.clone(),
                                want: "string".to_owned(),
                                got: type_name(value).to_owned(),
                            });
                        }
                    }
                }
                if let (Some(nested), Some(map)) = (spec.maps.get(key), v.as_object()) {
                    for (name, item) in map {
                        match item.as_object() {
                            Some(item) => self.check_object(
                                &format!("{inner}/{{{name}}}"),
                                nested,
                                item,
                                depth + 1,
                                out,
                            ),
                            None => element(out, &inner, name.clone(), item),
                        }
                    }
                }
                if let (Some(types), Some(items)) = (spec.elements.get(key), v.as_array()) {
                    for (i, item) in items.iter().enumerate() {
                        if !type_ok(types, item) {
                            out.push(Finding::Type {
                                path: inner.clone(),
                                key: i.to_string(),
                                want: types.clone(),
                                got: type_name(item).to_owned(),
                            });
                        }
                    }
                }
                if let (Some(nested), Some(items)) = (spec.arrays.get(key), v.as_array()) {
                    for (i, item) in items.iter().enumerate() {
                        match item.as_object() {
                            Some(item) => self.check_object(
                                &format!("{inner}/{i}"),
                                nested,
                                item,
                                depth + 1,
                                out,
                            ),
                            None => element(out, &inner, i.to_string(), item),
                        }
                    }
                }
            } else if !spec.reviewed_ignored.contains(key) && !spec.decisions.contains(key) {
                out.push(Finding::Unreviewed {
                    path: path.to_owned(),
                    key: key.clone(),
                });
            }
        }
        for key in &spec.required {
            if !object.contains_key(key) {
                out.push(Finding::Missing {
                    path: path.to_owned(),
                    key: key.clone(),
                });
            }
        }
    }
}
