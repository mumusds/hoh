//! The judge's own pi-rpc-v1 domain (DC-LIVESHAPE L7), the pi part of G. It is never read from the product's
//! tests/fixtures/protocol/families/pi-rpc-v1/reviewed-keys.json: a member the product reviews alone stays outside G.
//!
//! One row a line: what the gate does with it, where it is, its JSON type and the line that shows it.
//!
//! | Use | The gate |
//! | --- | --- |
//! | frame, variant | closed: the rows below it are its only members |
//! | ignored-frame, ignored-variant | in G by its name alone, its content is not read |
//! | member, required | has this type; a required one is there |
//! | ignored | in G by its name alone. The type is what the cited line shows; the gate does not check it |
//! | bag | this key of a tool's open bag has this type when it is there; the bag's other keys are free |
//!
//! `message[role=user]` is the message whose role is user, `content[type=text]` each text item of an array. A citation
//! is a committed recording under tests/fixtures/protocol, `<file>:<line>`, one for each alternative of the type.
//! `_provider-faults` are recordings of the real CLI against a faulting provider (record_faults.py). What no committed
//! recording shows cites the protocol review that admitted it ([`REVIEWS`]); its type is from the sources that review
//! pins (pi-agent-core and pi-ai dist/types.d.ts, pi-coding-agent dist/core/agent-session.d.ts and tools/bash.d.ts).
//! tests.rs opens every cited line, and compares this table with the product's.
use serde_json::{Value, json};

#[cfg(test)]
mod tests;

/// The protocol reviews a row may cite, each with its record.
const REVIEWS: &[(&str, &str)] = &[
    // The family table, its unprojected lists and the message_end roles.
    ("S1-c", "reports/reviews/M4-T11-S1c.md"),
    // The tool end's details, an open bag read for fullOutputError only.
    ("S1-e", "reports/reviews/M4-T11-S1e.md"),
    // pi 1.8.0's Usage.imageOutput.
    ("S2-b3", "reports/reviews/M4-T11-S2b3.md"),
];

const ROWS: &str = "";

#[derive(Debug, Clone, Copy)]
struct Row<'a> {
    what: &'a str,
    at: &'a str,
    ty: &'a str,
    cite: &'a str,
}

fn rows(table: &str) -> Vec<Row<'_>> {
    let lines = table.lines().filter(|line| !line.trim().is_empty());
    lines
        .map(
            |line| match line.split_whitespace().collect::<Vec<_>>()[..] {
                [what, at, ty, cite] => Row { what, at, ty, cite },
                _ => panic!("pi table: not four columns: {line}"),
            },
        )
        .collect()
}

/// `content[type=text]` is the member `content` and the tag `(type, text)`; a plain name has no tag.
fn tagged(part: &str) -> (&str, Option<(&str, &str)>) {
    let tag = part.strip_suffix(']').and_then(|p| p.split_once('['));
    match tag.and_then(|(key, tag)| Some((key, tag.split_once('=')?))) {
        Some((key, tag)) => (key, Some(tag)),
        None => (part, None),
    }
}

/// The shape of a member's object, or of its array's elements.
fn edge<'t>(shape: &'t mut Value, key: &str) -> &'t mut Value {
    let array = shape["mapped"][key]
        .as_str()
        .is_some_and(|ty| ty.split('|').any(|ty| ty == "array"));
    &mut shape[if array { "arrays" } else { "objects" }][key]
}

fn shape<'t>(table: &'t mut Value, at: &str) -> &'t mut Value {
    let mut parts = at.split('/');
    let mut shape = &mut table["frames"][parts.next().unwrap_or_default()];
    for part in parts {
        let (key, tag) = tagged(part);
        shape = edge(shape, key);
        if let Some((_, name)) = tag {
            shape = &mut shape["variants"][name];
        }
    }
    shape
}

fn list(names: &mut Value, name: &str) {
    match names {
        Value::Array(names) => names.push(json!(name)),
        none => *none = json!([name]),
    }
}

/// The rows in the schema [`super::conforms`] follows, the one the protocol reviews are written in.
fn build(rows: &[Row<'_>]) -> Value {
    let mut table = json!({
        "schema_version": "1.0", "family": "pi-rpc-v1", "mapping_revision": 3, "frame_key": "type",
        "unprojected": [], "frames": {},
    });
    for Row { what, at, ty, .. } in rows {
        let (parent, last) = at.rsplit_once('/').unwrap_or(("", at));
        match *what {
            "frame" => table["frames"][last] = json!({}),
            "ignored-frame" => list(&mut table["unprojected"], last),
            "variant" | "ignored-variant" => {
                let (key, tag) = tagged(last);
                let (by, name) = tag.unwrap_or_else(|| panic!("pi table: {at} names no variant"));
                let member = edge(shape(&mut table, parent), key);
                member["discriminator"] = json!(by);
                if *what == "variant" {
                    member["variants"][name] = json!({});
                } else {
                    list(&mut member["unprojected"], name);
                }
            }
            "member" | "required" => {
                let shape = shape(&mut table, parent);
                shape["mapped"][last] = json!(ty);
                if *what == "required" {
                    list(&mut shape["required"], last);
                }
            }
            "ignored" => list(&mut shape(&mut table, parent)["reviewed_ignored"], last),
            "bag" => {
                let (owner, bag) = parent.rsplit_once('/').unwrap_or(("", parent));
                list(&mut shape(&mut table, owner)["bags"][bag], last);
            }
            _ => panic!("pi table: no use {what}"),
        }
    }
    table
}

pub(super) fn table() -> Value {
    build(&rows(ROWS))
}
