//! DC-LIVESHAPE L7: the judge's pi table against its citations and against the product's table.
use super::super::{super::native::Family, attempt, type_ok};
use super::{REVIEWS, ROWS, Row, rows, table, tagged};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

fn repo(path: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(path)
}

/// Every frame of every committed pi recording, each with the name a row cites it by.
static RECORDED: LazyLock<Vec<(String, Value)>> = LazyLock::new(|| {
    let mut frames = Vec::new();
    for root in ["pi", "_provider-faults/pi"] {
        let base = repo("tests/fixtures/protocol").join(root);
        for version in dirs(&base) {
            for case in dirs(&base.join(&version)) {
                let name = format!("{root}/{version}/{case}/stdout.jsonl");
                let text = std::fs::read_to_string(repo("tests/fixtures/protocol").join(&name))
                    .expect(&name);
                for (n, line) in text.lines().enumerate() {
                    let frame = serde_json::from_str(line).expect(&name);
                    frames.push((format!("{name}:{}", n + 1), frame));
                }
            }
        }
    }
    frames
});

fn dirs(path: &Path) -> Vec<String> {
    let mut names: Vec<_> = std::fs::read_dir(path)
        .expect("a fixture directory")
        .map(|e| e.expect("a fixture"))
        .filter(|e| e.path().is_dir())
        .map(|e| e.file_name().into_string().expect("utf8"))
        .collect();
    names.sort();
    names
}

/// The values a row's place names in one frame: none when the kind, a variant or the member is not there.
fn found<'v>(frame: &'v Value, at: &str) -> Vec<&'v Value> {
    let mut parts = at.split('/');
    let mut here = Vec::new();
    if frame["type"].as_str() == parts.next() {
        here.push(frame);
    }
    for part in parts {
        let (key, tag) = tagged(part);
        let is = |v: &Value| tag.is_none_or(|(by, name)| v[by] == name);
        here = here
            .iter()
            .filter_map(|v| v.get(key))
            .flat_map(|v| match v.as_array() {
                Some(items) if tag.is_some() => items.iter().collect(),
                _ => vec![v],
            })
            .filter(|v| is(v))
            .collect();
    }
    here
}

fn shows(frame: &Value, at: &str, ty: &str) -> bool {
    found(frame, at).iter().any(|v| type_ok(ty, v))
}

/// What is wrong with the rows' citations: every alternative of a type needs a recorded line that shows the kind, the
/// variant, the member and that type, or the protocol review that admitted what no recording shows.
fn problems(rows: &[Row<'_>]) -> Vec<String> {
    let mut out = Vec::new();
    for (n, row) in rows.iter().enumerate() {
        let Row { at, ty, cite, .. } = *row;
        if rows[..n].iter().any(|other| other.at == at) {
            out.push(format!("{at}: two rows"));
        }
        let (types, cites) = (ty.split('|'), cite.split('|'));
        if types.clone().count() != cites.clone().count() {
            out.push(format!(
                "{at}: {ty} needs one citation for each alternative: {cite}"
            ));
        }
        for (ty, cite) in types.zip(cites) {
            if let Some((_, record)) = REVIEWS.iter().find(|(id, _)| *id == cite) {
                if !repo(record).is_file() {
                    out.push(format!("{at}: review {cite} has no record {record}"));
                }
                if let Some((line, _)) = RECORDED.iter().find(|(_, f)| shows(f, at, ty)) {
                    out.push(format!(
                        "{at} {ty}: cites review {cite}, but {line} shows it"
                    ));
                }
            } else {
                match RECORDED.iter().find(|(line, _)| line == cite) {
                    None => out.push(format!("{at} {ty}: no committed pi recording line {cite}")),
                    Some((_, frame)) if !shows(frame, at, ty) => {
                        out.push(format!("{at} {ty}: {cite} does not show it"));
                    }
                    Some(_) => {}
                }
            }
        }
    }
    out
}

/// L7 (a): each row's kind, variant, member and JSON type are in the line it cites; a row cites a review only for what
/// no committed recording shows.
#[test]
fn s2b5_l7_every_pi_row_cites_a_line_that_shows_it() {
    let rows = rows(ROWS);
    assert!(!rows.is_empty(), "the judge has no pi table of its own");
    let bad = problems(&rows);
    assert!(bad.is_empty(), "{}", bad.join("\n"));
    // S2-b5's row is decided from its recording, not from a review.
    let details = rows
        .iter()
        .find(|row| row.at == "message_end/message[role=toolResult]/details")
        .expect("the toolResult details row");
    assert_eq!(
        (details.what, details.ty, details.cite),
        (
            "ignored",
            "object",
            "pi/1.10.0/rpc-tool-details-success/stdout.jsonl:85"
        )
    );
}

/// The citation check sees each way a citation can be wrong.
#[test]
fn s2b5_l7_a_wrong_pi_citation_is_refused() {
    const DETAILS: &str = "message_end/message[role=toolResult]/details";
    const LINE: &str = "pi/1.10.0/rpc-tool-details-success/stdout.jsonl:85";
    let check = |at: &str, ty: &str, cite: &str| {
        let what = "ignored";
        problems(&[Row { what, at, ty, cite }])
    };
    assert_eq!(check(DETAILS, "object", LINE), Vec::<String>::new());
    let next = LINE.replace(":85", ":84");
    let beyond = LINE.replace(":85", ":191");
    let synthetic = "crates/hoh-agents/src/compat/fixtures/pi/tool.jsonl:1";
    let other_kind = "message_start/message[role=toolResult]/details";
    let other_role = "message_end/message[role=user]/details";
    for (at, ty, cite, why) in [
        (DETAILS, "object", &*next, "does not show it"),
        (
            DETAILS,
            "object",
            &*beyond,
            "no committed pi recording line",
        ),
        (
            DETAILS,
            "object",
            synthetic,
            "no committed pi recording line",
        ),
        (DETAILS, "string", LINE, "does not show it"),
        (other_kind, "object", LINE, "does not show it"),
        (other_role, "object", LINE, "does not show it"),
        (DETAILS, "object", "S1-c", "shows it"),
        (DETAILS, "object", "S9-z", "no committed pi recording line"),
        (DETAILS, "object|null", LINE, "one citation for each"),
    ] {
        let got = check(at, ty, cite);
        assert!(
            got.len() == 1 && got[0].contains(why),
            "{at} {ty} {cite}: want {why}, got {got:?}"
        );
    }
    let twice = [Row {
        what: "ignored",
        at: DETAILS,
        ty: "object",
        cite: LINE,
    }; 2];
    assert_eq!(problems(&twice), [format!("{DETAILS}: two rows")]);
}

fn differences(at: &str, judge: &Value, product: &Value, out: &mut Vec<String>) {
    let only = |side: &str, at: String, v: &Value| format!("{at}: only in the {side}'s table: {v}");
    match (judge, product) {
        (Value::Object(j), Value::Object(p)) => {
            for (key, v) in j {
                match p.get(key) {
                    Some(other) => differences(&format!("{at}/{key}"), v, other, out),
                    None => out.push(only("judge", format!("{at}/{key}"), v)),
                }
            }
            let rest = p.iter().filter(|(key, _)| !j.contains_key(*key));
            out.extend(rest.map(|(key, v)| only("product", format!("{at}/{key}"), v)));
        }
        (Value::Array(j), Value::Array(p)) if j != p => {
            let before = out.len();
            let extra = j.iter().filter(|v| !p.contains(v));
            out.extend(extra.map(|v| only("judge", at.to_owned(), v)));
            let extra = p.iter().filter(|v| !j.contains(v));
            out.extend(extra.map(|v| only("product", at.to_owned(), v)));
            if out.len() == before {
                out.push(format!("{at}: the same names in another order or number"));
            }
        }
        _ if judge != product => out.push(format!("{at}: judge {judge}, product {product}")),
        _ => {}
    }
}

/// L7 (b): the judge's table and the product's are the same domain, member for member. Only the product's `sources`
/// prose is not compared. Neither side takes a change from the other.
#[test]
fn s2b5_l7_the_judges_pi_table_and_the_products_have_no_difference() {
    const PRODUCT: &str = "tests/fixtures/protocol/families/pi-rpc-v1/reviewed-keys.json";
    let text = std::fs::read_to_string(repo(PRODUCT)).expect(PRODUCT);
    let mut product: Value = serde_json::from_str(&text).expect(PRODUCT);
    product
        .as_object_mut()
        .expect(PRODUCT)
        .remove("sources")
        .expect("the review's sources");
    let mut out = Vec::new();
    differences("", &table(), &product, &mut out);
    assert!(
        out.is_empty(),
        "the judge's pi-rpc-v1 table and the product's differ. A change needs two edits, each decided from a \
         recorded line: {PRODUCT} (the product) and \
         crates/hoh-app/tests/public_streams_live/judge/gate/pi.rs ROWS (the judge).\n{}",
        out.join("\n")
    );
}

/// L7: the gate validates pi frames against the judge's own table. The product's has a `sources` member, so a gate that
/// reads it again is not equal.
#[test]
fn s2b5_l7_the_gate_reads_the_judges_own_pi_table() {
    let gate = super::super::table(Family::Pi);
    assert!(
        gate == &table(),
        "the gate's pi table is not the judge's own: it has {:?}",
        gate.as_object().map(|t| t.keys().collect::<Vec<_>>())
    );
}

/// The first failed assistant `message_start` of pi against a provider that answers 429.
const FAILED_START: &str = "_provider-faults/pi/1.8.0/rpc-fault-429-retry-after/stdout.jsonl:9";

fn raw(frames: &[&Value]) -> Vec<u8> {
    frames
        .iter()
        .flat_map(|frame| format!("{frame}\n").into_bytes())
        .collect()
}

/// DC-LIVESHAPE L8: every committed pi recording is in G, the provider faults included.
#[test]
fn s2b5_l8_every_committed_pi_recording_is_in_g() {
    let mut cases: Vec<(&str, Vec<&Value>)> = Vec::new();
    for (line, frame) in RECORDED.iter() {
        let (file, _) = line.rsplit_once(':').expect("a line number");
        match cases.last_mut() {
            Some((last, frames)) if *last == file => frames.push(frame),
            _ => cases.push((file, vec![frame])),
        }
    }
    assert!(
        cases
            .iter()
            .any(|(file, _)| file.starts_with("_provider-faults/")),
        "no provider-fault recording"
    );
    let refused: Vec<_> = cases
        .iter()
        .filter_map(|(file, frames)| {
            let why = attempt(Family::Pi, &raw(frames)).err()?;
            Some(format!("{file}: {why}"))
        })
        .collect();
    assert!(refused.is_empty(), "{}", refused.join("\n"));
}

/// L8: what a failed response adds to `message_start` is in G as recorded, and nothing beside it.
#[test]
fn s2b5_l8_a_failed_message_start_is_in_g_and_an_unknown_member_beside_it_is_not() {
    const ADDED: [&str; 3] = ["durationMs", "errorMessage", "thinkingLevel"];
    let (_, frame) = RECORDED
        .iter()
        .find(|(line, _)| line == FAILED_START)
        .expect(FAILED_START);
    assert!(
        frame["type"] == "message_start" && frame["message"]["role"] == "assistant",
        "{frame}"
    );
    for name in ADDED {
        assert!(frame["message"].get(name).is_some(), "{name}: {frame}");
    }
    let judged = |frame: &Value| attempt(Family::Pi, &raw(&[frame])).map(|frames| frames.len());
    assert_eq!(judged(frame), Ok(1));
    let outside = Err("non-conformant message_start, 1".to_owned());
    let mut beside = frame.clone();
    beside["message"]["hoh_unknown"] = serde_json::json!(1);
    assert_eq!(judged(&beside), outside, "a fourth member");
    for name in ADDED {
        let mut envelope = frame.clone();
        envelope[name] = frame["message"][name].clone();
        assert_eq!(judged(&envelope), outside, "{name} outside the message");
    }
}
