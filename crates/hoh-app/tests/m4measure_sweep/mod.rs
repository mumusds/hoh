//! The sweeps over a producer's sealed call records (DC-T10S2B-OBS r6 Amendment 5 C7.2, C7.6; Amendment 6 C9.1, C9.4),
//! shared by m4measure_driver.rs (the driver's half) and m4measure_sealed.rs (the proxy's).
//!
//! - The edits: one record of one capture's calls file changed, nothing else. By value: every leaf of every `line`,
//!   `start` and `end` record (a number +1 and -1, a boolean flipped, a string by one byte, null, an empty array or
//!   object filled). By schema: for every object the schema names (a record; the end record's token, streams and files)
//!   each field deleted, each field given a value of every other JSON type, one unknown field added; of the other record
//!   kinds one record a shape (kind, thread, key set, result). By bound: each predicate of a class V field of the end
//!   record one past each of its bounds, and on it; of each call kind's shape every number +1, -1, 0 and 2^64 - 1 and
//!   each producer's bound itself and one past it ([`call_bounds`], Amendment 7 C13.3).
//! - The judge ([`judge`]): an edit is refused (not valid, a non-zero exit, nothing published) or output-equivalent
//!   (valid, the whole replay.json equal to the unedited one but for exactly the declared fields) under EVERY seed;
//!   a result missing for a seed, or two seeds that disagree, is neither. An INVALID result is scanned whole
//!   ([`undeclared`], Amendment 7 C11.3): no key and no word outside the producer's DIAGNOSTICS schema, no journal line.
//! - The schema is the producer's own table (examples/m4_measure/schema.rs) as `m4_measure schema` prints it: [`shapes`]
//!   holds every record and every line of a capture to it, by this module's own reading of it, and says which of its
//!   rows the capture reached.

#![allow(dead_code)] // each of the two test binaries uses its part

use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// A half of the run: whose call records are edited.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Half {
    Proxy,
    Driver,
}

/// The metamorphic seeds an edit is judged under (C7.6: at least two).
pub const SEEDS: [u64; 2] = [4242, 77];

#[derive(Debug, Clone)]
pub enum Step {
    Key(String),
    At(usize),
}

/// Every leaf of `v` (a scalar, or an empty array or object) with its path.
pub fn leaves(v: &Value, path: &mut Vec<Step>, out: &mut Vec<(Vec<Step>, Value)>) {
    match v {
        Value::Object(m) if !m.is_empty() => {
            for (k, x) in m {
                path.push(Step::Key(k.clone()));
                leaves(x, path, out);
                path.pop();
            }
        }
        Value::Array(a) if !a.is_empty() => {
            for (i, x) in a.iter().enumerate() {
                path.push(Step::At(i));
                leaves(x, path, out);
                path.pop();
            }
        }
        _ => out.push((path.clone(), v.clone())),
    }
}

pub fn path_name(path: &[Step]) -> String {
    path.iter()
        .map(|s| match s {
            Step::Key(k) => k.clone(),
            Step::At(i) => i.to_string(),
        })
        .collect::<Vec<_>>()
        .join(".")
}

fn at<'a>(v: &'a mut Value, path: &[Step]) -> &'a mut Value {
    let mut at = v;
    for s in path {
        at = match s {
            Step::Key(k) => &mut at[k.as_str()],
            Step::At(i) => &mut at[*i],
        };
    }
    at
}

pub fn set(v: &mut Value, path: &[Step], to: Value) {
    *at(v, path) = to;
}

/// A one-byte edit of `s`: its last byte to another ASCII byte (an empty string gets one byte).
pub fn one_byte(s: &str) -> String {
    let mut b = s.as_bytes().to_vec();
    match b.last().copied() {
        None => "x".to_owned(),
        Some(c) if c.is_ascii() => {
            let last = b.len() - 1;
            b[last] = match c {
                b'z' => b'a',
                b'Z' => b'A',
                b'9' => b'0',
                c if c.is_ascii_alphanumeric() => c + 1,
                _ => b'x',
            };
            String::from_utf8(b).unwrap()
        }
        Some(_) => {
            let mut t = s.to_owned();
            t.pop();
            t.push('x');
            t
        }
    }
}

/// C5.5's edits of one leaf: (label, the new value).
pub fn edits(v: &Value) -> Vec<(&'static str, Value)> {
    match v {
        Value::Number(n) => match (n.as_i64(), n.as_u64(), n.as_f64()) {
            (Some(i), _, _) => vec![("+1", json!(i + 1)), ("-1", json!(i - 1))],
            (None, Some(u), _) => vec![("+1", json!(u.wrapping_add(1))), ("-1", json!(u - 1))],
            (_, _, Some(f)) => vec![("+1", json!(f + 1.0)), ("-1", json!(f - 1.0))],
            _ => unreachable!("a JSON number"),
        },
        Value::Bool(b) => vec![("flipped", json!(!b))],
        Value::String(s) => vec![("one byte", json!(one_byte(s)))],
        Value::Null => vec![("null to 0", json!(0))],
        Value::Array(_) => vec![("[] to [0]", json!([0]))],
        Value::Object(_) => vec![("{} to {x: 0}", json!({"x": 0}))],
    }
}

/// The leaves where two JSON values differ (a leaf of one that the other lacks too).
pub fn changed(a: &Value, b: &Value) -> BTreeSet<String> {
    let map = |v: &Value| {
        let mut found = Vec::new();
        leaves(v, &mut Vec::new(), &mut found);
        found
            .into_iter()
            .map(|(p, v)| (path_name(&p), v))
            .collect::<BTreeMap<String, Value>>()
    };
    let (a, b) = (map(a), map(b));
    a.keys()
        .chain(b.keys())
        .filter(|k| a.get(*k) != b.get(*k))
        .cloned()
        .collect()
}

/// C7.5: what an INVALID replay's output holds beyond its verdict, reasons and diagnostics (empty: nothing), of either
/// half.
pub fn published(rep: &Value) -> Vec<String> {
    let mut out = Vec::new();
    for (half, v) in [("proxy", rep), ("driver", &rep["driver"])] {
        match v["journal"].as_array().map_or(0, Vec::len) {
            0 => {}
            n => out.push(format!("{n} journal line(s) of the {half}'s")),
        }
        if !v["capture"]["exit"].is_null() {
            out.push(format!("the {half}'s exit line in its capture"));
        }
        for fact in ["consumed", "resizes", "frames", "connections"] {
            if !v["metamorphic"][fact].is_null() {
                out.push(format!("the {half}'s metamorphic {fact}"));
            }
        }
    }
    out
}

/// The number a hold file's name may hold at most in a diagnostic (`hold-<cols>x<rows>-<n>`).
fn hold_name(name: &str) -> bool {
    let number = |s: &str| s.len() <= 6 && s.parse::<u32>().is_ok_and(|n| n.to_string() == s);
    let Some((stem, ext)) = name.strip_prefix("hold-").and_then(|n| n.split_once('.')) else {
        return false;
    };
    let Some((size, n)) = stem.split_once('-') else {
        return false;
    };
    ["json", "on", "off"].contains(&ext)
        && number(n)
        && size
            .split_once('x')
            .is_some_and(|(c, r)| number(c) && number(r))
}

/// `v` is of the DIAGNOSTICS type `ty` (its scalars only; an object's keys are [`walk`]'s).
fn diagnostic(v: &Value, ty: &Value) -> bool {
    if let Some(words) = ty["words"].as_array() {
        let hold = ty["hold"] == json!(true);
        return v
            .as_str()
            .is_some_and(|s| words.iter().any(|w| w == s) || (hold && hold_name(s)));
    }
    if let Some(most) = ty["count"].as_u64() {
        return v.as_u64().is_some_and(|n| n <= most);
    }
    if !ty["or_null"].is_null() {
        return v.is_null() || diagnostic(v, &ty["or_null"]);
    }
    if !ty["list"].is_null() {
        return v
            .as_array()
            .is_some_and(|a| a.iter().all(|x| diagnostic(x, &ty["list"])));
    }
    match ty.as_str() {
        Some("false") => *v == json!(false),
        Some("flag") => v.is_boolean(),
        Some("object") => v.is_object(),
        _ => false,
    }
}

fn walk(v: &Value, at: &str, keys: &Value, out: &mut BTreeSet<String>) {
    match v {
        Value::Object(map) => {
            if map.contains_key("mono_ns") {
                out.insert(format!("a journal line at {at}"));
                return;
            }
            for (k, x) in map {
                let here = format!("{at}.{k}");
                if keys.is_object() && keys[k.as_str()].is_null() {
                    out.insert(format!("{here}: no key of the DIAGNOSTICS schema"));
                } else if keys.is_object() && !diagnostic(x, &keys[k.as_str()]) {
                    out.insert(format!("{here}: not of its DIAGNOSTICS type"));
                }
                walk(x, &here, keys, out);
            }
        }
        Value::Array(a) => {
            for x in a {
                walk(x, at, keys, out);
            }
        }
        Value::String(s) if s.contains("mono_ns") => {
            out.insert(format!("a journal line's text at {at}"));
        }
        _ => {}
    }
}

/// C11.3: what an INVALID artifact (replay.json, `<producer>-invalid.json`, token-verdict.json) holds that the
/// producer's closed DIAGNOSTICS schema (`table`: what `m4_measure schema` prints) does not name (empty: nothing), of
/// the whole object, recursively: a journal line (as an object or as text), a key outside the schema, a value that is
/// not one of its key's closed words or within its key's bound: so no string of a sealed record.
pub fn undeclared(artifact: &Value, table: &Value) -> Vec<String> {
    let mut out = BTreeSet::new();
    walk(artifact, "", &table["diagnostics"], &mut out);
    if !table["diagnostics"].is_object() {
        out.insert("the producer has no closed DIAGNOSTICS schema".to_owned());
    }
    let mut out: Vec<String> = out.into_iter().collect();
    // The journal lines first: what the finding is about.
    out.sort_by_key(|o| !o.starts_with("a journal line"));
    out
}

/// One replay's outcome: its exit code and the replay.json it wrote (no bytes, Null: it wrote none).
#[derive(Debug, Clone, Default)]
pub struct Run {
    pub code: i32,
    pub raw: Vec<u8>,
    pub rep: Value,
}

/// An edited capture's outcome over every seed.
#[derive(Debug, PartialEq, Eq)]
pub enum Verdict {
    Refused,
    Equivalent,
    /// Neither: why.
    Open(String),
}

/// What an edit's results are judged against: the half whose verdict decides, the unedited capture's result of each seed
/// of [`SEEDS`], the producer's printed table, the digest of the calls file as it was and as it was edited.
#[derive(Debug)]
pub struct Judge<'a> {
    pub half: Half,
    pub base: &'a [Run],
    pub table: &'a Value,
    pub digests: [String; 2],
}

/// C12.4: the whole output of `run` is `base`'s byte for byte, but for the one thing that must differ: the digest of the
/// edited file in `sources` (C12.2 binds the report to the bytes read).
fn same_output(base: &Run, run: &Run, [was, is]: &[String; 2]) -> bool {
    let text = |run: &Run| String::from_utf8_lossy(&run.raw).into_owned();
    let (base, run) = (text(base), text(run));
    run.matches(is.as_str()).count() <= 1 && run.replace(is.as_str(), was) == base
}

/// C7.6, C9.4 (R-1604), C13.5: `runs` is one result a seed, each with an explicit verdict of the half judged and the seed
/// it was asked for; `listed`: the edit is declared output-equivalent.
pub fn judge(of: &Judge<'_>, runs: &[Run], listed: bool) -> Verdict {
    if of.base.len() != SEEDS.len() {
        return Verdict::Open(format!("{} unedited results", of.base.len()));
    }
    if runs.len() != of.base.len() {
        return Verdict::Open(format!(
            "a result for {} of {} seeds",
            runs.len(),
            of.base.len()
        ));
    }
    let (mut refusals, mut apart) = (0, BTreeSet::new());
    for ((run, base), seed) in runs.iter().zip(of.base).zip(SEEDS) {
        let Run { code, rep, .. } = run;
        if rep.is_null() {
            return Verdict::Open(format!(
                "the replay ended with exit {code} and no replay.json (a crash is no verdict)"
            ));
        }
        let part = match of.half {
            Half::Proxy => rep,
            Half::Driver => &rep["driver"],
        };
        let (valid, asked) = (&part["verdict"]["valid"], &part["metamorphic"]["seed"]);
        if *asked != json!(seed) {
            return Verdict::Open(format!("a result of seed {asked}, not {seed}"));
        }
        if *valid == json!(false) && *code != 0 {
            let left = undeclared(rep, of.table);
            if !left.is_empty() {
                return Verdict::Open(format!(
                    "refused, its output holds {} thing(s) outside the DIAGNOSTICS schema: {:?}",
                    left.len(),
                    left.iter().take(3).collect::<Vec<_>>()
                ));
            }
            refusals += 1;
        } else if *valid == json!(true) && *code == 0 {
            if !same_output(base, run, &of.digests) {
                apart.extend(changed(&base.rep, rep));
                apart.insert("its bytes".to_owned());
            }
        } else {
            return Verdict::Open(format!("exit {code}, its verdict {valid}"));
        }
    }
    if refusals == runs.len() {
        return Verdict::Refused;
    }
    if refusals > 0 {
        return Verdict::Open(format!("refused under {refusals} of {} seeds", runs.len()));
    }
    if listed && apart.is_empty() {
        return Verdict::Equivalent;
    }
    Verdict::Open(format!("the replay is valid, changed {apart:?}"))
}

/// One edit: the record at `at` replaced.
#[derive(Debug, Clone)]
pub struct Edit {
    pub what: String,
    pub at: usize,
    pub rec: Value,
    pub class: Class,
    /// The row of the equivalence list it belongs to.
    pub listed: Option<(&'static str, &'static str)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Class {
    Value,
    Schema,
    Bound,
}

/// A declared output-equivalent field (C12.4: nothing published changes with it): (record kind, or `*` for every call
/// kind; field; why the replay cannot tell the two values apart).
pub type Equivalent = (&'static str, &'static str, &'static str);

/// A value of every JSON type `v` is not of.
fn other_types(v: &Value) -> Vec<(&'static str, Value)> {
    [
        ("null", json!(null)),
        ("a boolean", json!(true)),
        ("a number", json!(7)),
        ("a string", json!("x")),
        ("an array", json!([])),
        ("an object", json!({})),
    ]
    .into_iter()
    .filter(|(_, to)| std::mem::discriminant(to) != std::mem::discriminant(v))
    .collect()
}

/// The objects of a record the schema names, each with its path (the record itself first; the end record's nested ones).
fn objects(rec: &Value) -> Vec<Vec<Step>> {
    let mut out = vec![Vec::new()];
    if rec["k"] == "end" {
        for name in ["token", "c2h", "h2c", "pty"] {
            if rec[name].is_object() {
                out.push(vec![Step::Key(name.to_owned())]);
            }
        }
        for i in 0..rec["conns"].as_array().map_or(0, Vec::len) {
            out.push(vec![Step::Key("conns".to_owned()), Step::At(i)]);
        }
    }
    out
}

/// The field that holds any JSON value (another process's file, a result of the call): no other type of it is wrong.
const ANY_JSON: (&str, &str) = ("wait_file", "v");

/// C9.4: each field of `rec` deleted, of every other type, an unknown one added: (the edit, the edited record).
pub fn schema_edits(rec: &Value) -> Vec<(String, Value)> {
    let kind = rec["k"].as_str().unwrap_or("?");
    let mut out = Vec::new();
    for path in objects(rec) {
        let within = path_name(&path);
        let name = |k: &str| {
            if within.is_empty() {
                format!("{kind}.{k}")
            } else {
                format!("{kind}.{within}.{k}")
            }
        };
        let object = at(&mut rec.clone(), &path).clone();
        for (k, v) in object.as_object().into_iter().flatten() {
            let mut without = rec.clone();
            at(&mut without, &path)
                .as_object_mut()
                .expect("an object")
                .remove(k);
            out.push((format!("{} deleted", name(k)), without));
            if (kind, k.as_str()) == ANY_JSON {
                continue;
            }
            for (label, to) in other_types(v) {
                let mut other = rec.clone();
                at(&mut other, &path)[k.as_str()] = to;
                out.push((format!("{} to {label}", name(k)), other));
            }
        }
        let mut more = rec.clone();
        at(&mut more, &path)["s2bBf2"] = json!(1);
        out.push((format!("{} added", name("an unknown field")), more));
    }
    out
}

/// The producer's bound on the known set (proxy_env.rs KNOWN_MAX).
pub const KNOWN_MAX: u64 = 64;

/// The latest write-out duration the sealed stamps allow (C9.2-V): the exit line's stamp less the last record's.
pub fn write_out_bound(recs: &[Value]) -> R<u64> {
    let (end, recs) = recs.split_last().ok_or("no records")?;
    let exit: Value = serde_json::from_str(end["exit"].as_str().ok_or("no exit line")?)?;
    let last = recs.last().ok_or("no records")?["ns"].as_u64();
    let exit = exit["mono_ns"].as_u64();
    Ok(exit
        .zip(last)
        .and_then(|(exit, last)| exit.checked_sub(last))
        .ok_or("the stamps")?)
}

/// C9.4, C9.2-V: each predicate of the end record one past each of its bounds (refused), and on it (`known_max`: the
/// largest known set the capture's header values allow): (field, label, the value, whether the bound allows it).
pub fn bounds(recs: &[Value], known_max: u64) -> R<Vec<(&'static str, &'static str, Value, bool)>> {
    let most = write_out_bound(recs)?;
    Ok(vec![
        ("token.known", "to 0", json!(0), false),
        (
            "token.known",
            "to its largest",
            json!(known_max.min(KNOWN_MAX)),
            true,
        ),
        (
            "token.known",
            "one past the header values",
            json!(known_max + 1),
            false,
        ),
        (
            "token.known",
            "one past KNOWN_MAX",
            json!(KNOWN_MAX + 1),
            false,
        ),
        ("token.elsewhere", "to 1", json!(1), false),
        ("token.invalid", "to 1", json!(1), false),
        ("token.unparsed_heads", "to 1", json!(1), false),
        ("token.set_overflow", "to true", json!(true), false),
        ("overflow", "to 0", json!(0), false),
        ("write_out_ns", "to -1", json!(-1), false),
        ("write_out_ns", "to 0", json!(0), true),
        ("write_out_ns", "to its largest", json!(most), true),
        (
            "write_out_ns",
            "one past its largest",
            json!(most + 1),
            false,
        ),
        ("write_out_ns", "to 2^64 - 1", json!(u64::MAX), false),
    ])
}

/// The events a poll reports without being asked (POLLERR, POLLHUP, POLLNVAL).
const UNASKED: u64 = 0x8 | 0x10 | 0x20;

/// C13.3 (R-1705, R-1707): the edits of the numbers of the call record at `i`: every number +1, -1, to 0 and to
/// 2^64 - 1 (what the replay makes of them is the judge's: None); and each predicate of a class V field on its bound
/// (Some(true)) and one past it (Some(false): refused): the record's stamp between the records beside it and its own
/// `pre`, `pre` between its thread's record before and its own stamp, an errno within the kernel's range, a count
/// within the buffer, a poll's ready count within its descriptors and its events within the asked ones.
pub fn call_bounds(
    recs: &[Value],
    i: usize,
) -> Vec<(&'static str, &'static str, Value, Option<bool>)> {
    const NAMES: [&str; 20] = [
        "g",
        "ns",
        "pre",
        "n",
        "off",
        "len",
        "e",
        "r",
        "ec",
        "eh",
        "rc",
        "rh",
        "ev",
        "rv",
        "req",
        "wait",
        "i",
        "at",
        "pid",
        "start_time",
    ];
    let r = &recs[i];
    let mut out = Vec::new();
    for name in NAMES {
        let Some(n) = r[name].as_u64() else {
            continue;
        };
        out.push((name, "+1", json!(n.wrapping_add(1)), None));
        let less = n.checked_sub(1).map_or(json!(-1), |m| json!(m));
        out.push((name, "-1", less, None));
        out.push((name, "to 0", json!(0), None));
        out.push((name, "to 2^64 - 1", json!(u64::MAX), None));
    }
    let same = |x: &&Value| x["c"] == r["c"];
    let ns = |x: &Value| x["ns"].as_u64();
    let calls = &recs[..recs.len() - 1];
    if let Some(own) = ns(r) {
        let before = i.checked_sub(1).and_then(|p| ns(&recs[p])).unwrap_or(0);
        let low = before.max(r["pre"].as_u64().unwrap_or(0));
        out.push(("ns", "to its lowest", json!(low), Some(true)));
        if low > 0 {
            out.push(("ns", "below its lowest", json!(low - 1), Some(false)));
        }
        let after = calls.get(i + 1).and_then(ns);
        let next = calls[i + 1..]
            .iter()
            .find(same)
            .and_then(|x| x["pre"].as_u64());
        if let Some(high) = after.into_iter().chain(next).min() {
            out.push(("ns", "to its highest", json!(high), Some(true)));
            out.push(("ns", "past its highest", json!(high + 1), Some(false)));
        }
        if r["pre"].is_u64() {
            let low = calls[..i].iter().rfind(same).and_then(ns).unwrap_or(0);
            out.push(("pre", "to its lowest", json!(low), Some(true)));
            if low > 0 {
                out.push(("pre", "below its lowest", json!(low - 1), Some(false)));
            }
            out.push(("pre", "to its highest", json!(own), Some(true)));
            out.push(("pre", "past its highest", json!(own + 1), Some(false)));
        }
    }
    if r["e"].is_i64() {
        for (label, to) in [("to 4096", 4096), ("to -2", -2)] {
            out.push(("e", label, json!(to), Some(false)));
        }
    }
    if let (true, Some(len), true) = (r["r"] == "n", r["len"].as_u64(), r["k"] != "send") {
        out.push(("n", "past its buffer", json!(len + 1), Some(false)));
    }
    if r["k"] == "poll" {
        let asked: Vec<(&'static str, u64)> = [("ec", "rc"), ("eh", "rh"), ("ev", "rv")]
            .into_iter()
            .filter_map(|(ask, got)| Some((got, r[ask].as_u64()?)))
            .collect();
        let polled = u64::try_from(asked.len()).expect("a count");
        if r["r"].is_u64() {
            out.push(("r", "past its descriptors", json!(polled + 1), Some(false)));
        }
        for (got, ask) in asked {
            let free = (0..16)
                .map(|b| 1u64 << b)
                .find(|b| (ask | UNASKED) & b == 0);
            let more = r[got].as_u64().unwrap_or(0) | free.expect("an event not asked");
            out.push((got, "with an event not asked", json!(more), Some(false)));
            out.push((got, "past 16 bits", json!(1u64 << 16), Some(false)));
            // A connected stream's hang-up is an end of file too: POLLIN with POLLHUP when it was asked (the proxy's).
            if got != "rv" && ask & 1 != 0 {
                let alone = (r[got].as_u64().unwrap_or(0) | 0x10) & !1;
                out.push((got, "a hang-up without POLLIN", json!(alone), Some(false)));
            }
        }
    }
    out
}

/// The path of a dotted field name of the end record.
pub fn path_of(name: &str) -> Vec<Step> {
    name.split('.')
        .map(|s| s.parse().map_or_else(|_| Step::Key(s.to_owned()), Step::At))
        .collect()
}

/// Every edit of a capture's records (the module's first paragraph); `known_max` as [`bounds`] takes it.
pub fn all_edits(
    recs: &[Value],
    equivalent: &'static [Equivalent],
    known_max: u64,
) -> R<(Vec<Edit>, [usize; 2])> {
    let listed = |kind: &str, name: &str| {
        equivalent
            .iter()
            .find(|(k, f, _)| *k == kind && *f == name)
            .map(|(k, f, _)| (*k, *f))
    };
    let mut out = Vec::new();
    let mut shapes = BTreeSet::new();
    let (mut records, mut fields) = (0, 0);
    for (i, r) in recs.iter().enumerate() {
        let kind = r["k"].as_str().unwrap_or("?");
        let whole = ["line", "start", "end"].contains(&kind);
        if !whole {
            let names: Vec<&String> = r.as_object().into_iter().flat_map(|m| m.keys()).collect();
            let result = r["r"].as_str().unwrap_or("");
            if !shapes.insert(format!("{} {kind} {names:?} {result}", r["c"])) {
                continue;
            }
        }
        records += 1;
        let mut found = Vec::new();
        leaves(r, &mut Vec::new(), &mut found);
        fields += found.len();
        if whole {
            for (path, leaf) in found {
                let name = path_name(&path);
                let row = listed(kind, &name);
                for (label, to) in edits(&leaf) {
                    let mut rec = r.clone();
                    set(&mut rec, &path, to);
                    out.push(Edit {
                        what: format!("record {i} {kind}.{name} {label}"),
                        at: i,
                        rec,
                        class: Class::Value,
                        listed: row,
                    });
                }
            }
        }
        for (what, rec) in schema_edits(r) {
            out.push(Edit {
                what: format!("record {i} {what}"),
                at: i,
                rec,
                class: Class::Schema,
                listed: None,
            });
        }
        if kind != "end" && (!whole || shapes.insert(format!("{} {kind} of the bounds", r["c"]))) {
            for (field, label, to, allowed) in call_bounds(recs, i) {
                let mut rec = r.clone();
                rec[field] = to;
                if rec == *r {
                    continue;
                }
                let row = listed(kind, field)
                    .or_else(|| listed("*", field))
                    .filter(|_| allowed != Some(false));
                out.push(Edit {
                    what: format!("record {i} {kind}.{field} {label}"),
                    at: i,
                    rec,
                    class: Class::Bound,
                    listed: row,
                });
            }
        }
    }
    let last = recs.len() - 1;
    for (field, label, to, allowed) in bounds(recs, known_max)? {
        let mut rec = recs[last].clone();
        set(&mut rec, &path_of(field), to);
        if rec == recs[last] {
            continue;
        }
        let row = listed("end", field).filter(|_| allowed);
        out.push(Edit {
            what: format!("record {last} end.{field} {label}"),
            at: last,
            rec,
            class: Class::Bound,
            listed: row,
        });
    }
    Ok((out, [records, fields]))
}

/// A capture's directory, its calls file there and its half.
#[derive(Debug, Clone)]
pub struct Capture {
    pub name: &'static str,
    pub dir: PathBuf,
    pub calls: &'static str,
    pub half: Half,
}

/// `example replay --dir DIR --seed SEED`: its exit code and the replay.json it wrote.
pub fn replay(example: &Path, dir: &Path, seed: u64) -> R<Run> {
    let path = dir.join("replay.json");
    let _ = std::fs::remove_file(&path);
    let out = Command::new(example)
        .args(["replay", "--dir", &dir.to_string_lossy()])
        .args(["--seed", &seed.to_string()])
        .stdin(Stdio::null())
        .output()?;
    let raw = std::fs::read(&path).unwrap_or_default();
    let rep = if raw.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&raw)?
    };
    Ok(Run {
        code: out.status.code().unwrap_or(-1),
        raw,
        rep,
    })
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::Digest as _;
    sha2::Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn write_calls(path: &Path, lines: &[String], at: usize, rec: &Value) -> std::io::Result<()> {
    let mut text = String::new();
    for (i, line) in lines.iter().enumerate() {
        if i == at {
            text.push_str(&rec.to_string());
        } else {
            text.push_str(line);
        }
        text.push('\n');
    }
    std::fs::write(path, text)
}

/// Each edit judged under every seed of [`SEEDS`], over copies of the capture's directory (its files only): the verdicts
/// in the edits' order. The unedited capture is valid under each seed.
pub fn verdicts(cap: &Capture, edits: &[Edit], example: &Path) -> R<Vec<Verdict>> {
    const WORKERS: usize = 4;
    let text = std::fs::read_to_string(cap.dir.join(cap.calls))?;
    let lines: Vec<String> = text.lines().map(str::to_owned).collect();
    // (C9.1's schema is asked of the producer by its own tests; without one every INVALID result is refused here.)
    let table = schema(example).unwrap_or_default();
    let mut base = Vec::new();
    for seed in SEEDS {
        let run = replay(example, &cap.dir, seed)?;
        let rep = &run.rep;
        assert_eq!(
            (run.code, &rep["verdict"]["valid"]),
            (0, &json!(true)),
            "{}: the control: {} {}",
            cap.name,
            rep["verdict"],
            rep["driver"]["verdict"]
        );
        base.push(run);
    }
    let was = sha256_hex(text.as_bytes());
    let one = |dir: &Path, edit: &Edit| -> R<Verdict> {
        let calls = dir.join(cap.calls);
        write_calls(&calls, &lines, edit.at, &edit.rec)?;
        let of = Judge {
            half: cap.half,
            base: &base,
            table: &table,
            digests: [was.clone(), sha256_hex(&std::fs::read(calls)?)],
        };
        let mut runs = Vec::new();
        for seed in SEEDS {
            runs.push(replay(example, dir, seed)?);
        }
        Ok(judge(&of, &runs, edit.listed.is_some()))
    };
    let mut dirs = Vec::new();
    for w in 0..WORKERS {
        let dir = cap.dir.join(format!("sweep-{w}"));
        std::fs::create_dir_all(&dir)?;
        for entry in std::fs::read_dir(&cap.dir)? {
            let entry = entry?;
            if entry.file_type()?.is_file() {
                std::fs::copy(entry.path(), dir.join(entry.file_name()))?;
            }
        }
        dirs.push(dir);
    }
    let found = std::thread::scope(|s| {
        let (one, dirs) = (&one, &dirs);
        let workers: Vec<_> = (0..WORKERS)
            .map(|w| {
                s.spawn(move || {
                    let mine = edits.iter().enumerate().skip(w).step_by(WORKERS);
                    mine.map(|(i, e)| one(&dirs[w], e).map(|v| (i, v)).map_err(|e| e.to_string()))
                        .collect::<Result<Vec<_>, String>>()
                })
            })
            .collect();
        workers
            .into_iter()
            .map(|w| w.join().expect("a worker"))
            .collect::<Result<Vec<_>, String>>()
    })?;
    for dir in dirs {
        std::fs::remove_dir_all(dir)?;
    }
    let mut found: Vec<(usize, Verdict)> = found.into_iter().flatten().collect();
    found.sort_by_key(|(i, _)| *i);
    assert_eq!(found.len(), edits.len());
    Ok(found.into_iter().map(|(_, v)| v).collect())
}

/// C7.2, C9.4: the sweep over `captures` (each with its largest known set): every edit refused, or output-equivalent as
/// `equivalent` declares it; every declared row is needed. The counts go to stdout.
pub fn sweep(captures: &[(Capture, u64)], equivalent: &'static [Equivalent], example: &Path) -> R {
    let mut open = Vec::new();
    let mut used = BTreeSet::new();
    let mut total = 0;
    for (cap, known_max) in captures {
        let recs: Vec<Value> = std::fs::read_to_string(cap.dir.join(cap.calls))?
            .lines()
            .map(serde_json::from_str)
            .collect::<Result<_, _>>()?;
        let (edits, [records, fields]) = all_edits(&recs, equivalent, *known_max)?;
        let found = verdicts(cap, &edits, example)?;
        total += edits.len();
        let of = |class: Class| edits.iter().filter(|e| e.class == class).count();
        let (mut refused, mut same) = (0, 0);
        let before = open.len();
        for (edit, verdict) in edits.iter().zip(found) {
            match verdict {
                Verdict::Refused => refused += 1,
                Verdict::Equivalent => {
                    same += 1;
                    used.extend(edit.listed);
                }
                Verdict::Open(why) => open.push(format!("{}: {}: {why}", cap.name, edit.what)),
            }
        }
        println!(
            "sweep {}: {records} of {} records, {fields} fields, {} edits ({} by value, {} of the schema, {} of the \
             bounds): {refused} refused, {same} equivalent, {} neither",
            cap.name,
            recs.len(),
            edits.len(),
            of(Class::Value),
            of(Class::Schema),
            of(Class::Bound),
            open.len() - before
        );
    }
    // The end record's first, then the starting state's: what a replay publishes.
    open.sort_by_key(|o| (!o.contains(" end."), !o.contains(" start.")));
    assert!(
        open.is_empty(),
        "{} of {total} edits of the sealed records are neither refused nor equivalent under every seed:\n{}",
        open.len(),
        open.iter()
            .take(240)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n")
    );
    let declared: BTreeSet<_> = equivalent.iter().map(|(k, f, _)| (*k, *f)).collect();
    assert_eq!(used, declared, "a declared row no edit needs");
    Ok(())
}

/// C9.4: named edits of one capture (the round-2 report's), each refused under every seed: what is not.
pub fn named(cap: &Capture, rows: Vec<(String, usize, Value)>, example: &Path) -> R<Vec<String>> {
    let edits: Vec<Edit> = rows
        .into_iter()
        .map(|(what, at, rec)| Edit {
            what,
            at,
            rec,
            class: Class::Value,
            listed: None,
        })
        .collect();
    Ok(edits
        .iter()
        .zip(verdicts(cap, &edits, example)?)
        .filter(|(_, v)| *v != Verdict::Refused)
        .map(|(e, v)| format!("{}: {}: {v:?}", cap.name, e.what))
        .collect())
}

/// The producer's one closed table (C9.1): what `example schema` prints.
pub fn schema(example: &Path) -> R<Value> {
    let out = Command::new(example)
        .arg("schema")
        .stdin(Stdio::null())
        .output()?;
    if !out.status.success() {
        return Err(format!(
            "the producer has no closed schema: `m4_measure schema` ended with {}",
            out.status
        )
        .into());
    }
    Ok(serde_json::from_slice(&out.stdout)?)
}

/// `v` is of the table's type `ty`.
fn is(v: &Value, ty: &Value) -> bool {
    if let Some(tag) = ty["is"].as_str() {
        return v.as_str() == Some(tag);
    }
    if !ty["or_null"].is_null() {
        return v.is_null() || is(v, &ty["or_null"]);
    }
    if ty["obj"].is_array() {
        return exactly(v, &[&ty["obj"]]);
    }
    if ty["list"].is_array() {
        return v
            .as_array()
            .is_some_and(|a| a.iter().all(|x| exactly(x, &[&ty["list"]])));
    }
    let errno = v.as_u64().is_some_and(|e| (1..=4095).contains(&e));
    match ty.as_str() {
        Some("u64") => v.is_u64(),
        Some("errno") => errno,
        Some("os_error") => errno || v.as_i64() == Some(-1),
        Some("bool") => v.is_boolean(),
        Some("str") => v.is_string(),
        Some("true") => *v == json!(true),
        Some("json") => true,
        Some("pair") => v
            .as_array()
            .is_some_and(|a| a.len() == 2 && a.iter().all(Value::is_u64)),
        _ => false,
    }
}

/// `v`'s key set is exactly that of the field lists `of` together, each value of its field's type.
fn exactly(v: &Value, of: &[&Value]) -> bool {
    let fields: Vec<&Value> = of
        .iter()
        .flat_map(|list| list.as_array().into_iter().flatten())
        .collect();
    v.as_object().is_some_and(|map| {
        map.len() == fields.len()
            && fields.iter().all(|f| {
                map.get(f["name"].as_str().unwrap_or(""))
                    .is_some_and(|v| is(v, &f["type"]))
            })
    })
}

fn half_name(half: Half) -> &'static str {
    match half {
        Half::Proxy => "proxy",
        Half::Driver => "driver",
    }
}

/// A record row's name: its thread, its kind, the result.
fn row_name(row: &Value, result: &Value) -> String {
    let mut name = format!(
        "{} {}",
        row["on"].as_str().unwrap_or("?"),
        row["k"].as_str().unwrap_or("?")
    );
    for f in result.as_array().into_iter().flatten() {
        match (f["name"].as_str(), f["type"]["is"].as_str()) {
            (Some("end"), _) => name.push_str(" end"),
            (Some("r"), Some(tag)) => name.push_str(&format!(" {tag}")),
            (Some("e"), _) if row["k"] == "poll" && row["on"] == "relay" => name.push_str(" err"),
            _ => {}
        }
    }
    name
}

/// C9.1: every record and every journal line of a capture against the table: what is not exactly a row of it, and the
/// record rows the capture reached.
pub fn shapes(
    table: &Value,
    half: Half,
    recs: &[Value],
    journal: &[Value],
) -> (Vec<String>, BTreeSet<String>) {
    let mut wrong = BTreeSet::new();
    let mut reached = BTreeSet::new();
    let of = half_name(half);
    let (end, calls) = recs.split_last().expect("an end record");
    let shape = |r: &Value| {
        let names: Vec<&String> = r.as_object().into_iter().flat_map(|m| m.keys()).collect();
        format!("{names:?}")
    };
    for r in calls {
        let on = match (half, r["c"].as_u64()) {
            (_, None) => "main",
            (Half::Proxy, Some(_)) => "relay",
            (Half::Driver, Some(0)) => "section",
            (Half::Driver, Some(_)) => "reader",
        };
        let row = rows_of(table, of).find(|row| row["on"] == on && row["k"] == r["k"]);
        let found = row.and_then(|row| {
            let thread = if on == "main" {
                json!([])
            } else {
                table["thread"].clone()
            };
            let mut results = row["results"].as_array().into_iter().flatten();
            let is = |result: &&Value| exactly(r, &[&table["base"], &thread, &row["args"], result]);
            results.find(is).map(|result| row_name(row, result))
        });
        match found {
            Some(name) => {
                reached.insert(name);
            }
            None => {
                wrong.insert(format!("a {on} {} record: {}", r["k"], shape(r)));
            }
        }
    }
    if !exactly(end, &[&table["end"][of]]) {
        wrong.insert(format!("the end record: {}", shape(end)));
    }
    for line in journal {
        let row = table["lines"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|row| row["half"] == of && row["kind"] == line["kind"]);
        let mut base = vec![
            json!({"name": "seq", "type": "u64"}),
            json!({"name": "mono_ns", "type": "u64"}),
            json!({"name": "kind", "type": "str"}),
        ];
        let names = row.map_or("", |r| r["of"].as_str().unwrap_or(""));
        if names == "yes" || (names == "maybe" && !line["of"].is_null()) {
            base.push(json!({"name": "of", "type": "u64"}));
        }
        if !row.is_some_and(|row| exactly(line, &[&json!(base), &row["fields"]])) {
            wrong.insert(format!("a {} line: {}", line["kind"], shape(line)));
        }
    }
    (wrong.into_iter().collect(), reached)
}

/// R-1708 (C13.6): the class of each journal line of a capture against the table's: a class D line's record carries the
/// line's bytes (`t`), a class R line's does not; the table's `unreleased` is the class in a run without a `start`
/// record. What is not so.
pub fn classes(table: &Value, half: Half, recs: &[Value]) -> Vec<String> {
    let released = half == Half::Proxy || recs.iter().any(|r| r["k"] == "start");
    let rows = table["lines"].as_array().into_iter().flatten();
    let rows: Vec<&Value> = rows.filter(|l| l["half"] == half_name(half)).collect();
    recs.iter()
        .filter(|r| r["k"] == "line")
        .filter_map(|r| {
            let row = rows.iter().find(|l| l["kind"] == r["jk"])?;
            let class = if released || row["unreleased"].is_null() {
                &row["class"]
            } else {
                &row["unreleased"]
            };
            let sealed = if r["t"].is_string() { "D" } else { "R" };
            (class != sealed).then(|| {
                format!(
                    "a {} line: class {class} of the table, sealed as {sealed}",
                    r["jk"]
                )
            })
        })
        .collect()
}

/// C12.4: the class V fields of the half's end record that `capture` (what a valid replay publishes of it) holds.
pub fn v_fields(table: &Value, half: Half, capture: &Value) -> Vec<String> {
    fn held(fields: &Value, v: &Value, within: &str, out: &mut Vec<String>) {
        for f in fields.as_array().into_iter().flatten() {
            let name = f["name"].as_str().unwrap_or("?");
            let x = &v[name];
            if f["type"]["obj"].is_array() {
                held(&f["type"]["obj"], x, &format!("{within}{name}."), out);
            } else if f["class"] == "V" && v.as_object().is_some_and(|m| m.contains_key(name)) {
                out.push(format!("{within}{name}"));
            }
        }
    }
    let mut out = Vec::new();
    held(&table["end"][half_name(half)], capture, "", &mut out);
    out
}

fn rows_of<'a>(table: &'a Value, half: &'a str) -> impl Iterator<Item = &'a Value> {
    table["records"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(move |r| r["half"] == half)
}

/// Every record row of the half, named as [`shapes`] names them.
pub fn rows(table: &Value, half: Half) -> BTreeSet<String> {
    rows_of(table, half_name(half))
        .flat_map(|row| {
            let results = row["results"].as_array().into_iter().flatten();
            results.map(move |r| row_name(row, r))
        })
        .collect()
}

/// How many journal line kinds the half's table has.
pub fn line_kinds(table: &Value, half: Half) -> usize {
    let lines = table["lines"].as_array().into_iter().flatten();
    lines.filter(|l| l["half"] == half_name(half)).count()
}

/// A result of `seed` as the replay writes it: `valid`, `known` something its output holds.
#[cfg(test)]
fn result(seed: u64, valid: bool, known: u64) -> Run {
    let rep = if valid {
        json!({"verdict": {"valid": true}, "metamorphic": {"seed": seed}, "journal": [{"seq": 0}],
               "capture": {"records": known}})
    } else {
        json!({"verdict": {"valid": false}, "metamorphic": {"seed": seed}})
    };
    Run {
        code: i32::from(!valid),
        raw: rep.to_string().into_bytes(),
        rep,
    }
}

/// The DIAGNOSTICS schema of [`result`]'s refusals.
#[cfg(test)]
fn table() -> Value {
    json!({"diagnostics": {"verdict": "object", "valid": "false", "metamorphic": "object",
                           "seed": {"count": u64::MAX}}})
}

#[cfg(test)]
fn judged(half: Half, base: &[Run], runs: &[Run]) -> Verdict {
    let of = Judge {
        half,
        base,
        table: &table(),
        digests: ["was".to_owned(), "is".to_owned()],
    };
    judge(&of, runs, true)
}

/// R-1604 (C9.4): an equivalence needs a result of every seed. An edit valid (with the unedited output) under the first
/// seed and refused under the second is not equivalent, nor is one refused under the first and valid under the second,
/// nor one without the second seed's result; both refused is refused, both valid is equivalent; C12.4: valid with any
/// other output is neither.
#[test]
fn t10s2b_r6b_fix2_a_seed_that_refuses_is_no_equivalence() {
    let [a, b] = SEEDS;
    let base = [result(a, true, 1), result(b, true, 1)];
    let judged = |runs: &[Run]| judged(Half::Proxy, &base, runs);
    let yes = |seed| result(seed, true, 1);
    let no = |seed| result(seed, false, 1);
    assert_eq!(judged(&[yes(a), yes(b)]), Verdict::Equivalent, "both valid");
    assert_eq!(judged(&[no(a), no(b)]), Verdict::Refused, "both refused");
    let mut wrong = Vec::new();
    for (name, runs) in [
        ("the second seed refuses", vec![yes(a), no(b)]),
        ("the first seed refuses", vec![no(a), yes(b)]),
        ("the second seed has no result", vec![yes(a)]),
        ("another output", vec![yes(a), result(b, true, 2)]),
    ] {
        let verdict = judged(&runs);
        if !matches!(verdict, Verdict::Open(_)) {
            wrong.push(format!("{name}: {verdict:?}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// R-1707 (C13.5): a result without an explicit verdict of the half judged and of the seed asked for is neither valid nor
/// refused, whatever its exit code says.
#[test]
fn t10s2b_r6b_fix3_the_judge_takes_an_explicit_verdict_of_the_seed_only() {
    let [a, b] = SEEDS;
    let with = |run: Run, f: &dyn Fn(&mut Value)| {
        let mut rep = run.rep;
        f(&mut rep);
        Run {
            code: run.code,
            raw: rep.to_string().into_bytes(),
            rep,
        }
    };
    let both = |half: Half, f: &dyn Fn(&mut Value)| {
        let runs = [with(result(a, true, 1), f), with(result(b, true, 1), f)];
        // The unedited results are the same: nothing else tells the edit apart.
        judged(half, &runs.clone(), &runs)
    };
    let base = [result(a, true, 1), result(b, true, 1)];
    let rows = [
        (
            "no verdict",
            both(Half::Proxy, &|r| r["verdict"] = json!({})),
        ),
        (
            "a verdict of another type",
            both(Half::Proxy, &|r| r["verdict"]["valid"] = json!("yes")),
        ),
        (
            "a null verdict",
            both(Half::Proxy, &|r| r["verdict"]["valid"] = json!(null)),
        ),
        ("no driver half", both(Half::Driver, &|_| {})),
        (
            "the first seed's result twice",
            judged(
                Half::Proxy,
                &[result(a, true, 1), result(a, true, 1)],
                &[result(a, true, 1), result(a, true, 1)],
            ),
        ),
        (
            "a refusal of another seed",
            judged(
                Half::Proxy,
                &base,
                &[result(a, false, 1), result(a, false, 1)],
            ),
        ),
    ];
    let wrong: Vec<String> = rows
        .iter()
        .filter(|(_, v)| !matches!(v, Verdict::Open(_)))
        .map(|(name, v)| format!("{name}: {v:?}"))
        .collect();
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}
