//! The reviewed key sets of a protocol family (docs/adr/ADR-043.md decision 2, the boundary of the schema-less transports, CR049-401): for
//! every object path the public projection reads, the complete key set split into `mapped` (read, with the JSON types
//! it may have) and `reviewed_ignored` (never projected; not recursed, so an opaque object is ignored whole). A
//! dynamic-key map (`maps`, e.g. claude's `result.modelUsage`) never reports a new key, only each value object against
//! its spec; an open parameter bag (`bags`, e.g. claude's `tool_use.input`) never reports its own keys, its whitelisted
//! fields alone being read. Everything else is closed: a key outside the reviewed set, or a mapped key of another type,
//! is reported. [`check`] is pure; the offline `reviewed_keys` case uses it, the runtime guard of S1-e may too.

use serde::Deserialize;
use serde_json::Value;
use std::collections::BTreeMap;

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
    /// Mapped object keys checked as closed objects.
    #[serde(default)]
    pub objects: BTreeMap<String, Spec>,
    /// Mapped dynamic-key maps: each value object is checked against the spec, the keys themselves are free.
    #[serde(default)]
    pub maps: BTreeMap<String, Spec>,
    /// Mapped open parameter bags and the fields read from them.
    #[serde(default)]
    pub bags: BTreeMap<String, Vec<String>>,
    /// Mapped arrays of objects, each element checked against the spec (usually a discriminated one).
    #[serde(default)]
    pub arrays: BTreeMap<String, Spec>,
    /// A discriminated object: the variant named by this key's string value applies; a value with no variant is not
    /// projected and not checked.
    #[serde(default)]
    pub discriminator: Option<String>,
    #[serde(default)]
    pub variants: BTreeMap<String, Spec>,
    /// A spec shared by the table (`shared`), by name.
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
    /// The projected frames by key; a key ending in `/*` stands for every subtype.
    pub frames: BTreeMap<String, Spec>,
    #[serde(default)]
    pub shared: BTreeMap<String, Spec>,
}

/// Something the check found.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum Finding {
    /// A key outside the reviewed set of the object at `path`.
    Unreviewed { path: String, key: String },
    /// A mapped key whose value is not of its reviewed types.
    Type {
        path: String,
        key: String,
        want: String,
        got: String,
    },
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
    /// mapped and reviewed_ignored keys overlap, an unknown type name, an object/map/bag/array key that is not mapped,
    /// a discriminated spec with own keys or without variants, or a `$shared` name the table lacks.
    pub fn problems(&self) -> Vec<String> {
        let mut out = Vec::new();
        if self.schema_version != "1.0" {
            out.push(format!("schema_version {:?}", self.schema_version));
        }
        if !matches!(self.frame_key.as_str(), "claude" | "type" | "method") {
            out.push(format!("frame_key {:?}", self.frame_key));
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
        if depth > 32 {
            out.push(format!("{path}: nested deeper than 32"));
            return;
        }
        if let Some(name) = &spec.shared {
            if !self.shared.contains_key(name) {
                out.push(format!("{path}: no shared spec {name:?}"));
            }
            return;
        }
        if let Some(key) = &spec.discriminator {
            if key.is_empty() || spec.variants.is_empty() {
                out.push(format!("{path}: a discriminator without variants"));
            }
            if !spec.mapped.is_empty() || !spec.reviewed_ignored.is_empty() {
                out.push(format!("{path}: a discriminated spec has own keys"));
            }
            for (tag, variant) in &spec.variants {
                self.spec_problems(&format!("{path}[{tag}]"), variant, depth + 1, out);
                if !variant.mapped.contains_key(key) && variant.shared.is_none() {
                    out.push(format!(
                        "{path}[{tag}]: the discriminator {key:?} is not mapped"
                    ));
                }
            }
            return;
        }
        for key in &spec.reviewed_ignored {
            if spec.mapped.contains_key(key) {
                out.push(format!("{path}: {key:?} both mapped and reviewed_ignored"));
            }
        }
        let mut seen = std::collections::BTreeSet::new();
        for key in &spec.reviewed_ignored {
            if !seen.insert(key) {
                out.push(format!("{path}: {key:?} listed twice"));
            }
        }
        for (key, types) in &spec.mapped {
            if types.is_empty() || !types.split('|').all(|t| TYPES.contains(&t)) {
                out.push(format!("{path}/{key}: type {types:?}"));
            }
        }
        let nested = spec
            .objects
            .keys()
            .chain(spec.maps.keys())
            .chain(spec.bags.keys())
            .chain(spec.arrays.keys());
        for key in nested {
            if !spec.mapped.contains_key(key) {
                out.push(format!("{path}/{key}: checked but not mapped"));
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

    /// The spec of a frame key: exact, else the `<type>/*` entry.
    fn frame_spec(&self, key: &str) -> Option<&Spec> {
        self.frames.get(key).or_else(|| {
            key.split_once('/')
                .and_then(|(head, _)| self.frames.get(&format!("{head}/*")))
        })
    }

    /// Check `frame` (pure): empty when the frame is not projected or every object the projection reads has only
    /// reviewed keys of their reviewed types; otherwise each finding, sorted.
    pub fn check(&self, frame: &Value) -> Vec<Finding> {
        let mut out = Vec::new();
        if let Some(key) = self.frame_key(frame)
            && let Some(spec) = self.frame_spec(&key)
        {
            self.check_object(&key, spec, frame, 0, &mut out);
        }
        out.sort();
        out.dedup();
        out
    }

    fn check_object(
        &self,
        path: &str,
        spec: &Spec,
        value: &Value,
        depth: usize,
        out: &mut Vec<Finding>,
    ) {
        if depth > 32 {
            return;
        }
        let spec = match &spec.shared {
            Some(name) => match self.shared.get(name) {
                Some(shared) => shared,
                None => return,
            },
            None => spec,
        };
        let Some(object) = value.as_object() else {
            return;
        };
        if let Some(key) = &spec.discriminator {
            if let Some(variant) = object
                .get(key)
                .and_then(Value::as_str)
                .and_then(|tag| spec.variants.get(tag))
            {
                self.check_object(path, variant, value, depth + 1, out);
            }
            return;
        }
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
                if let Some(nested) = spec.objects.get(key) {
                    self.check_object(&inner, nested, v, depth + 1, out);
                }
                if let Some(nested) = spec.maps.get(key) {
                    for (name, item) in v.as_object().into_iter().flatten() {
                        self.check_object(
                            &format!("{inner}/{{{name}}}"),
                            nested,
                            item,
                            depth + 1,
                            out,
                        );
                    }
                }
                if let Some(nested) = spec.arrays.get(key) {
                    for (i, item) in v.as_array().into_iter().flatten().enumerate() {
                        self.check_object(&format!("{inner}/{i}"), nested, item, depth + 1, out);
                    }
                }
            } else if !spec.reviewed_ignored.contains(key) {
                out.push(Finding::Unreviewed {
                    path: path.to_owned(),
                    key: key.clone(),
                });
            }
        }
    }
}
