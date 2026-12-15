//! The sweeps over a producer's sealed call records (DC-T10S2B-OBS r6 Amendment 5 C7.2, C7.6; Amendment 6 C9.1, C9.4),
//! shared by m4measure_driver.rs (the driver's half) and m4measure_sealed.rs (the proxy's).
//!
//! - The edits: one record of one capture's calls file changed, nothing else. By value: every leaf of every `line`,
//!   `start` and `end` record (a number +1 and -1, a boolean flipped, a string by one byte, null, an empty array or
//!   object filled). By schema: for every object the schema names (a record; the end record's token, streams and files)
//!   each field deleted, each field given a value of every other JSON type, one unknown field added; of the other record
//!   kinds one record a shape (kind, thread, key set, result). By bound: each predicate of a class V field of the end
//!   record one past each of its bounds, and on it.
//! - The judge ([`judge`]): an edit is refused (not valid, a non-zero exit, nothing published) or output-equivalent
//!   (valid, the whole replay.json equal to the unedited one but for exactly the declared fields) under EVERY seed;
//!   a result missing for a seed, or two seeds that disagree, is neither.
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

/// The published fields that may change with an output-equivalent edit, each with its reason.
pub type May = &'static [(&'static str, &'static str)];

/// An edited capture's outcome over every seed.
#[derive(Debug, PartialEq, Eq)]
pub enum Verdict {
    Refused,
    Equivalent,
    /// Neither: why.
    Open(String),
}

/// C7.6, C9.4 (R-1604): `runs` is one (exit code, replay.json) a seed of `base` (the unedited capture's replay.json of
/// the same seeds); `half`: whose verdict decides; `may`: the edit is declared output-equivalent with these fields
/// changing.
pub fn judge(half: Half, runs: &[(i32, Value)], base: &[Value], may: Option<May>) -> Verdict {
    let part = |rep: &Value| match half {
        Half::Proxy => rep["verdict"]["valid"].clone(),
        Half::Driver => rep["driver"]["verdict"]["valid"].clone(),
    };
    if runs.len() != base.len() {
        return Verdict::Open(format!(
            "a result for {} of {} seeds",
            runs.len(),
            base.len()
        ));
    }
    let mut refusals = 0;
    let mut apart = Vec::new();
    for ((code, rep), base) in runs.iter().zip(base) {
        if rep.is_null() {
            return Verdict::Open(format!(
                "the replay ended with exit {code} and no replay.json (a crash is no verdict)"
            ));
        }
        let valid = part(rep) != json!(false);
        if !valid && *code != 0 {
            let left = published(rep);
            if !left.is_empty() {
                return Verdict::Open(format!("refused, published {left:?}"));
            }
            refusals += 1;
        } else if valid && *code == 0 {
            apart.push(changed(base, rep));
        } else {
            return Verdict::Open(format!("exit {code}, its verdict {}", part(rep)));
        }
    }
    if refusals == runs.len() {
        return Verdict::Refused;
    }
    if refusals > 0 {
        return Verdict::Open(format!("refused under {refusals} of {} seeds", runs.len()));
    }
    let want: Option<BTreeSet<String>> =
        may.map(|may| may.iter().map(|(f, _)| (*f).to_owned()).collect());
    if want.is_some_and(|want| apart.iter().all(|a| *a == want)) {
        return Verdict::Equivalent;
    }
    Verdict::Open(format!("the replay is valid, changed {:?}", apart.first()))
}

/// One edit: the record at `at` replaced.
#[derive(Debug, Clone)]
pub struct Edit {
    pub what: String,
    pub at: usize,
    pub rec: Value,
    pub class: Class,
    pub may: Option<May>,
    /// The row of the equivalence list it belongs to.
    pub listed: Option<(&'static str, &'static str)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Class {
    Value,
    Schema,
    Bound,
}

/// A declared output-equivalent field: (record kind, field, the published fields that change with it).
pub type Equivalent = (&'static str, &'static str, May);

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
            .map(|(k, f, may)| (*may, (*k, *f)))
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
                        may: row.map(|r| r.0),
                        listed: row.map(|r| r.1),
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
                may: None,
                listed: None,
            });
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
            may: row.map(|r| r.0),
            listed: row.map(|r| r.1),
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

/// `example replay --dir DIR --seed SEED`: its exit code and the replay.json it wrote (Null: it wrote none).
pub fn replay(example: &Path, dir: &Path, seed: u64) -> R<(i32, Value)> {
    let path = dir.join("replay.json");
    let _ = std::fs::remove_file(&path);
    let out = Command::new(example)
        .args(["replay", "--dir", &dir.to_string_lossy()])
        .args(["--seed", &seed.to_string()])
        .stdin(Stdio::null())
        .output()?;
    let rep = std::fs::read(&path)
        .ok()
        .map_or(Ok(Value::Null), |b| serde_json::from_slice(&b))?;
    Ok((out.status.code().unwrap_or(-1), rep))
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
/// in the edits' order. The unedited capture is valid under each seed, with nothing withheld.
pub fn verdicts(cap: &Capture, edits: &[Edit], example: &Path) -> R<Vec<Verdict>> {
    const WORKERS: usize = 4;
    let text = std::fs::read_to_string(cap.dir.join(cap.calls))?;
    let lines: Vec<String> = text.lines().map(str::to_owned).collect();
    let mut base = Vec::new();
    for seed in SEEDS {
        let (code, rep) = replay(example, &cap.dir, seed)?;
        assert_eq!(
            (code, &rep["verdict"]["valid"]),
            (0, &json!(true)),
            "{}: the control: {} {}",
            cap.name,
            rep["verdict"],
            rep["driver"]["verdict"]
        );
        base.push(rep);
    }
    let one = |dir: &Path, edit: &Edit| -> R<Verdict> {
        write_calls(&dir.join(cap.calls), &lines, edit.at, &edit.rec)?;
        let mut runs = Vec::new();
        for seed in SEEDS {
            runs.push(replay(example, dir, seed)?);
        }
        Ok(judge(cap.half, &runs, &base, edit.may))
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
            may: None,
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

/// R-1604 (C9.4): an equivalence needs a result of every seed. An edit valid (with only its declared field changed) under
/// the first seed and refused under the second is not equivalent, nor is one refused under the first and valid under the
/// second, nor one without the second seed's result; both refused is refused, both valid is equivalent.
#[test]
fn t10s2b_r6b_fix2_a_seed_that_refuses_is_no_equivalence() {
    const MAY: May = &[("capture.token.known", "a test's")];
    let valid = |known: u64| json!({"verdict": {"valid": true}, "journal": [{"seq": 0}], "capture": {"token": {"known": known}}});
    let refused =
        json!({"verdict": {"valid": false, "problems": ["x"]}, "journal": [], "withheld": true});
    let base = [valid(1), valid(1)];
    let judged = |runs: &[(i32, Value)]| judge(Half::Proxy, runs, &base, Some(MAY));
    let (yes, no) = ((0, valid(2)), (1, refused));
    assert_eq!(
        judged(&[yes.clone(), yes.clone()]),
        Verdict::Equivalent,
        "valid under both seeds"
    );
    assert_eq!(
        judged(&[no.clone(), no.clone()]),
        Verdict::Refused,
        "refused under both seeds"
    );
    let mut wrong = Vec::new();
    for (name, runs) in [
        ("the second seed refuses", vec![yes.clone(), no.clone()]),
        ("the first seed refuses", vec![no, yes.clone()]),
        ("the second seed has no result", vec![yes]),
    ] {
        let verdict = judged(&runs);
        if !matches!(verdict, Verdict::Open(_)) {
            wrong.push(format!("{name}: {verdict:?}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}
