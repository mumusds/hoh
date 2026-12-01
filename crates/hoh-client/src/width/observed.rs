//! Loading the canonical observation tables without introducing a width oracle into the client.
use super::{Measure, PathTable, Range, TableError, TerminalPath};
use serde::Deserialize;

#[derive(Deserialize)]
struct Input {
    schema_version: String,
    platform: String,
    path: String,
    observations: Vec<Observation>,
    ranges: Vec<InputRange>,
    sequences: Vec<InputSequence>,
}
#[derive(Deserialize)]
struct Observation {
    cells: Option<u16>,
    unsafe_reasons: Vec<String>,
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
            .map(
                |value| match (value.cells, value.unsafe_reasons.is_empty()) {
                    (Some(cells), true) if cells > 0 => Ok(Measure::Cells(cells)),
                    (None, false) if value.unsafe_reasons.iter().all(|s| !s.is_empty()) => {
                        Ok(Measure::Unsafe)
                    }
                    _ => Err(invalid("inconsistent safe measurement or Unsafe reason")),
                },
            )
            .collect::<Result<Vec<_>, _>>()?;
        let measure = |reference: usize| {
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
        json!({"schema_version":"1.0","platform":"synthetic","path":"direct",
            "observations":[{"cells":1,"unsafe_reasons":[]},{"cells":null,"unsafe_reasons":["zero-span"]}],
            "ranges":[{"first":32,"last":126,"observation":0}],
            "sequences":[{"item":[101,769],"observation":1}],
            "raw_file":"raw/direct.jsonl.gz", "repetitions":2,
            "raw_key":"hex code points"})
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
}
