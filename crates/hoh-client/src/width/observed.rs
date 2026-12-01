//! Loading the canonical observation tables without introducing a width oracle into the client.
use super::{Measure, PathTable, Range, TableError, TerminalPath};
use serde::Deserialize;

#[derive(Deserialize)]
struct Input {
    schema_version: String,
    platform: String,
    path: String,
    repetitions: u16,
    raw_file: String,
    raw_key: String,
    observations: Vec<Observation>,
    ranges: Vec<InputRange>,
    sequences: Vec<InputSequence>,
}
#[derive(Deserialize)]
struct Observation {
    cells: Option<u16>,
    unsafe_reasons: Vec<String>,
    cases: Vec<Case>,
}
// Deserialize the observation shape, without reimplementing the terminal's safety classifier in the client.
#[derive(Deserialize)]
struct Case {
    start: [u16; 2],
    copies: u16,
    #[serde(rename = "before_ruler")]
    _before: Stage,
    #[serde(rename = "after_ruler")]
    _after: Stage,
}
#[derive(Deserialize)]
struct Stage {
    #[serde(rename = "outer")]
    _outer: Screen,
    #[serde(rename = "pane")]
    _pane: Option<Pane>,
    #[serde(rename = "dsr")]
    _dsr: Option<[u16; 2]>,
}
#[derive(Deserialize)]
struct Screen {
    #[serde(rename = "cursor")]
    _cursor: [u16; 2],
    #[serde(rename = "cells")]
    _cells: Vec<(u16, u16, Vec<i64>, bool, bool)>,
}
#[derive(Deserialize)]
struct Pane {
    #[serde(rename = "origin")]
    _origin: [u16; 2],
    #[serde(rename = "cursor")]
    _cursor: [u16; 2],
    #[serde(rename = "rows")]
    _rows: Vec<Vec<i64>>,
}

fn check_cases(cases: &[Case]) -> Result<(), TableError> {
    let expected = [([1, 0], 1), ([1, 5], 1), ([1, 5], 2), ([1, 127], 1)];
    if cases.len() != expected.len()
        || cases
            .iter()
            .zip(expected)
            .any(|(case, (start, copies))| case.start != start || case.copies != copies)
    {
        return Err(invalid("missing or invalid measurement cases"));
    }
    Ok(())
}
#[derive(Deserialize)]
struct InputRange {
    first: u32,
    last: u32,
    observation: usize,
}
#[derive(Deserialize)]
struct InputSequence {
    item: Vec<u32>,
    observation: usize,
}

fn invalid(reason: impl Into<String>) -> TableError {
    TableError::InvalidMeasurements(reason.into())
}

impl PathTable {
    /// Load a canonical S4a table. Observation details remain in the input artifact; the client consumes only the
    /// safe measured span and validates ranges, sequences, observation references and explicit Unsafe entries.
    pub fn from_measurements_json(bytes: &[u8]) -> Result<Self, TableError> {
        let input: Input = serde_json::from_slice(bytes).map_err(|err| invalid(err.to_string()))?;
        if input.schema_version != "1.0" || input.platform.is_empty() {
            return Err(invalid("invalid table identity"));
        }
        if input.repetitions < 2
            || input.raw_file != format!("raw/{}.jsonl.gz", input.path)
            || input.raw_key.trim().is_empty()
        {
            return Err(invalid("missing repetitions or raw record reference"));
        }
        if input.ranges.is_empty() && input.sequences.is_empty() {
            return Err(invalid("empty measurement table"));
        }
        let path = match input.path.as_str() {
            "direct" => TerminalPath::Direct,
            "ssh" => TerminalPath::Ssh,
            "tmux" => TerminalPath::Tmux,
            "ssh-tmux" => TerminalPath::SshTmux,
            _ => return Err(invalid("unknown terminal path")),
        };
        let observations = input
            .observations
            .into_iter()
            .map(|value| {
                check_cases(&value.cases)?;
                match (value.cells, value.unsafe_reasons.is_empty()) {
                    (Some(cells), true) if cells > 0 => Ok(Measure::Cells(cells)),
                    (None, false) if value.unsafe_reasons.iter().all(|s| !s.is_empty()) => {
                        Ok(Measure::Unsafe)
                    }
                    _ => Err(invalid("inconsistent safe measurement or Unsafe reason")),
                }
            })
            .collect::<Result<Vec<_>, _>>()?;
        let mut used = std::collections::BTreeSet::new();
        let mut measure = |reference: usize| {
            used.insert(reference);
            observations
                .get(reference)
                .copied()
                .ok_or_else(|| invalid("unknown observation reference"))
        };
        let ranges = input
            .ranges
            .into_iter()
            .map(|r| {
                Ok(Range {
                    first: r.first,
                    last: r.last,
                    measure: measure(r.observation)?,
                })
            })
            .collect::<Result<Vec<_>, TableError>>()?;
        super::check(&ranges)?;
        let mut sequences = std::collections::BTreeMap::new();
        for sequence in input.sequences {
            if sequence.item.len() < 2 {
                return Err(invalid("sequence has fewer than two code points"));
            }
            let text = sequence
                .item
                .into_iter()
                .map(|cp| char::from_u32(cp).ok_or(TableError::NotAScalar { at: cp }))
                .collect::<Result<String, _>>()?;
            if sequences
                .insert(text, measure(sequence.observation)?)
                .is_some()
            {
                return Err(invalid("duplicate sequence"));
            }
        }
        if used.len() != observations.len() {
            return Err(invalid("unreferenced observation"));
        }
        Ok(Self {
            platform: input.platform,
            path,
            ranges,
            sequences,
        })
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::width::{Measure, TerminalPath, expand};
    use serde_json::{Value, json};

    fn fixture() -> Value {
        let mut value = json!({"schema_version":"1.0","platform":"synthetic","path":"direct",
            "observations":[{"cells":1,"unsafe_reasons":[]},{"cells":null,"unsafe_reasons":["zero-span"]}],
            "ranges":[{"first":32,"last":126,"observation":0}],
            "sequences":[{"item":[101,769],"observation":1}],
            "raw_file":"raw/direct.jsonl.gz", "repetitions":2,
            "raw_key":"hex code points"});
        let stage = json!({"outer":{"cursor":[1,1],"cells":[]},"pane":null,"dsr":null});
        let cases: Vec<_> = [(0,1),(5,1),(5,2),(127,1)].into_iter().map(|(col,copies)| {
            json!({"start":[1,col],"copies":copies,"before_ruler":stage,"after_ruler":stage})
        }).collect();
        for observation in value["observations"].as_array_mut().unwrap() {
            observation["cases"] = json!(cases);
        }
        value
    }

    #[test]
    fn canonical_measurements_load_as_checked_ranges_and_explicit_unsafe_sequences() {
        let table =
            PathTable::from_measurements_json(&serde_json::to_vec(&fixture()).unwrap()).unwrap();
        assert_eq!(table.path, TerminalPath::Direct);
        assert_eq!(expand(&table.ranges).unwrap().len(), 95);
        assert_eq!(table.sequences.get("e\u{301}"), Some(&Measure::Unsafe));
    }

    #[test]
    fn malformed_measurement_tables_are_rejected() {
        for fault in [
            "reference",
            "duplicate",
            "range",
            "path",
            "zero",
            "unsafe-number",
            "missing-reason",
            "scalar-sequence",
        ] {
            let mut value = fixture();
            match fault {
                "reference" => value["ranges"][0]["observation"] = json!(99),
                "duplicate" => {
                    let seq = value["sequences"][0].clone();
                    value["sequences"].as_array_mut().unwrap().push(seq);
                }
                "range" => value["ranges"][0]["last"] = json!(31),
                "path" => value["path"] = json!("invented"),
                "zero" => value["observations"][0]["cells"] = json!(0),
                "unsafe-number" => value["observations"][0]["unsafe_reasons"] = json!(["drift"]),
                "missing-reason" => value["observations"][1]["unsafe_reasons"] = json!([]),
                "scalar-sequence" => value["sequences"][0]["item"] = json!([101]),
                _ => unreachable!(),
            }
            assert!(
                PathTable::from_measurements_json(&serde_json::to_vec(&value).unwrap()).is_err(),
                "{fault}"
            );
        }
    }

    fn reject_mutation(fault: &str) {
        let mut value: Value = serde_json::from_str(include_str!(
            "../../../../tests/fixtures/terminal-width/ubuntu-26.04-x86_64/direct.json"
        ))
        .unwrap();
        match fault {
            "repetitions" => value["repetitions"] = json!(1),
            "raw-file" => {
                value.as_object_mut().unwrap().remove("raw_file");
            }
            "raw-key" => {
                value.as_object_mut().unwrap().remove("raw_key");
            }
            "empty-raw-file" => value["raw_file"] = json!(""),
            "empty-raw-key" => value["raw_key"] = json!(" "),
            "cases" => value["observations"][0]["cases"] = json!([]),
            "missing-cases" => {
                value["observations"][0]
                    .as_object_mut()
                    .unwrap()
                    .remove("cases");
            }
            "truncated-cases" => {
                value["observations"][0]["cases"]
                    .as_array_mut()
                    .unwrap()
                    .pop();
            }
            "empty" => {
                value["ranges"] = json!([]);
                value["sequences"] = json!([]);
            }
            "unreferenced" => {
                let extra = value["observations"][0].clone();
                value["observations"].as_array_mut().unwrap().push(extra);
            }
            _ => unreachable!(),
        }
        assert!(
            PathTable::from_measurements_json(&serde_json::to_vec(&value).unwrap()).is_err(),
            "accepted malformed committed table: {fault}"
        );
    }

    macro_rules! mutation_test {
        ($name:ident, $fault:literal) => {
            #[test]
            fn $name() {
                reject_mutation($fault);
            }
        };
    }
    mutation_test!(reject_repetitions_below_two, "repetitions");
    mutation_test!(reject_missing_raw_file, "raw-file");
    mutation_test!(reject_missing_raw_key, "raw-key");
    mutation_test!(reject_empty_raw_file, "empty-raw-file");
    mutation_test!(reject_empty_raw_key, "empty-raw-key");
    mutation_test!(reject_empty_cases, "cases");
    mutation_test!(reject_missing_cases, "missing-cases");
    mutation_test!(reject_truncated_cases, "truncated-cases");
    mutation_test!(reject_empty_table, "empty");
    mutation_test!(reject_unreferenced_observations, "unreferenced");
}
