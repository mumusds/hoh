//! Canonical lossless observation templates. Range endpoints are compression, never measurement samples.
use crate::{Record, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Range {
    pub first: u32,
    pub last: u32,
    pub observation: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Sequence {
    pub item: Vec<u32>,
    pub observation: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Table {
    pub schema_version: String,
    pub platform: String,
    pub path: String,
    pub raw_file: String,
    pub raw_key: String,
    pub repetitions: u16,
    pub observations: Vec<Value>,
    pub ranges: Vec<Range>,
    pub sequences: Vec<Sequence>,
}

pub fn encode(table: &Table) -> Result<Vec<u8>> {
    let mut bytes = serde_json::to_vec(table)?;
    bytes.push(b'\n');
    Ok(bytes)
}

pub struct Builder {
    table: Table,
    profiles: BTreeMap<String, usize>,
    measured: BTreeMap<Vec<u32>, usize>,
}

impl Builder {
    pub fn new(platform: &str, path: &str) -> Self {
        Self { table: Table {
        schema_version: "1.0".into(),
        platform: platform.into(),
        path: path.into(),
        raw_file: format!("raw/{path}.jsonl.gz"),
        raw_key: "uppercase code points joined by '-' (minimum 4 hex digits); repetitions 0 and 1"
            .into(),
        repetitions: 2,
        observations: Vec::new(),
        ranges: Vec::new(),
        sequences: Vec::new(),
    }, profiles: BTreeMap::new(), measured: BTreeMap::new() }
    }

    pub fn push(&mut self, record: Record) -> Result {
        valid_item(&record.item)?;
        if self.measured.contains_key(&record.item) {
            return Err(format!("duplicate item {}", key(&record.item)).into());
        }
        let encoded = serde_json::to_string(&record.observation)?;
        let observation = match self.profiles.get(&encoded) {
            Some(&index) => index,
            None => {
                let index = self.table.observations.len();
                self.table.observations.push(record.observation);
                self.profiles.insert(encoded, index);
                index
            }
        };
        self.measured.insert(record.item, observation);
        Ok(())
    }

    pub fn finish(mut self) -> Result<Table> {
        for (item, &observation) in &self.measured {
            if item.len() == 1 {
                let cp = item[0];
                match self.table.ranges.last_mut() {
                    Some(last) if last.last + 1 == cp && last.observation == observation => {
                        last.last = cp
                    }
                    _ => self.table.ranges.push(Range {
                        first: cp,
                        last: cp,
                        observation,
                    }),
                }
            } else {
                self.table.sequences.push(Sequence {
                    item: item.clone(),
                    observation,
                });
            }
        }
        let expanded = index(&self.table)?;
        if expanded.len() != self.measured.len()
            || self.measured.iter().any(|(item, &profile)| {
                expanded.get(item).copied() != self.table.observations.get(profile)
            })
        {
            return Err("compression lost per-item observations".into());
        }
        Ok(self.table)
    }
}

#[cfg(test)]
pub fn compress(platform: &str, path: &str, records: &[Record]) -> Result<Table> {
    let mut builder = Builder::new(platform, path);
    for record in records {
        builder.push(record.clone())?;
    }
    builder.finish()
}

fn valid_item(item: &[u32]) -> Result {
    if item.is_empty() || item.iter().any(|&cp| char::from_u32(cp).is_none()) {
        return Err("invalid record item".into());
    }
    Ok(())
}

pub fn index(table: &Table) -> Result<BTreeMap<Vec<u32>, &Value>> {
    if table.schema_version != "1.0"
        || table.platform.is_empty()
        || !hoh_terminal_width::PATHS.contains(&table.path.as_str())
        || table.repetitions != 2
    {
        return Err("invalid table identity or repetition count".into());
    }
    let mut result = BTreeMap::new();
    let mut used = BTreeSet::new();
    let mut insert = |item: Vec<u32>, reference: usize| -> Result {
        valid_item(&item)?;
        let value = table
            .observations
            .get(reference)
            .ok_or("invalid observation reference")?;
        used.insert(reference);
        if result.insert(item.clone(), value).is_some() {
            return Err(format!("duplicate item {}", key(&item)).into());
        }
        Ok(())
    };
    let mut after = None;
    for range in &table.ranges {
        if range.last < range.first
            || after.is_some_and(|cp| range.first <= cp)
            || range.last > 0x10ffff
        {
            return Err("invalid or unordered range".into());
        }
        for cp in range.first..=range.last {
            insert(vec![cp], range.observation)?;
        }
        after = Some(range.last);
    }
    for seq in &table.sequences {
        if seq.item.len() < 2 {
            return Err("sequence has fewer than two points".into());
        }
        insert(seq.item.clone(), seq.observation)?;
    }
    if used.len() != table.observations.len() {
        return Err("unused observation profile".into());
    }
    Ok(result)
}

#[cfg(test)]
pub fn expand(table: &Table) -> Result<Vec<Record>> {
    Ok(index(table)?
        .into_iter()
        .map(|(item, observation)| Record {
            item,
            observation: observation.clone(),
        })
        .collect())
}

#[cfg(test)]
pub fn record_index(records: &[Record]) -> Result<BTreeMap<Vec<u32>, &Value>> {
    let mut result = BTreeMap::new();
    for record in records {
        valid_item(&record.item)?;
        if result
            .insert(record.item.clone(), &record.observation)
            .is_some()
        {
            return Err(format!("duplicate item {}", key(&record.item)).into());
        }
    }
    Ok(result)
}

pub fn corpus(value: &Value) -> Result<Vec<Vec<u32>>> {
    let mut items = BTreeSet::new();
    for range in value["single_code_point_ranges"]
        .as_array()
        .ok_or("corpus ranges")?
    {
        let first = u32::from_str_radix(range[0].as_str().ok_or("corpus first")?, 16)?;
        let last = u32::from_str_radix(range[1].as_str().ok_or("corpus last")?, 16)?;
        if first > last {
            return Err("reversed corpus range".into());
        }
        for cp in first..=last {
            if char::from_u32(cp).is_none() || !items.insert(vec![cp]) {
                return Err("invalid or duplicate corpus scalar".into());
            }
        }
    }
    for seq in value["sequences"].as_array().ok_or("corpus sequences")? {
        let item = seq["code_points"]
            .as_array()
            .ok_or("sequence points")?
            .iter()
            .map(|cp| {
                u32::from_str_radix(cp.as_str().ok_or("sequence point")?, 16).map_err(Into::into)
            })
            .collect::<Result<Vec<_>>>()?;
        if item.len() < 2
            || item.iter().any(|&cp| char::from_u32(cp).is_none())
            || !items.insert(item)
        {
            return Err("invalid or duplicate corpus sequence".into());
        }
    }
    Ok(items.into_iter().collect())
}

pub fn key(item: &[u32]) -> String {
    item.iter()
        .map(|cp| format!("{cp:04X}"))
        .collect::<Vec<_>>()
        .join("-")
}

#[cfg(test)]
pub fn indexed(records: &[Record]) -> Result<BTreeMap<Vec<u32>, Value>> {
    let mut result = BTreeMap::new();
    for record in records {
        if record.item.is_empty() || record.item.iter().any(|&cp| char::from_u32(cp).is_none()) {
            return Err("invalid record item".into());
        }
        if result
            .insert(record.item.clone(), record.observation.clone())
            .is_some()
        {
            return Err(format!("duplicate item {}", key(&record.item)).into());
        }
    }
    Ok(result)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use proptest::prelude::*;
    use serde_json::json;

    #[test]
    fn canonical_encoding_is_compact_and_lossless() {
        let table = compress(
            "synthetic",
            "direct",
            &[Record {
                item: vec![65],
                observation: json!({"cells":1,"cases":[{"cursor":[1,1]}]}),
            }],
        )
        .unwrap();
        let encoded = encode(&table).unwrap();
        assert_eq!(serde_json::from_slice::<Table>(&encoded).unwrap(), table);
        assert!(
            encoded.len() <= serde_json::to_vec(&table).unwrap().len() + 1,
            "canonical tables still contain pretty-print whitespace"
        );
    }

    proptest! {
        #![proptest_config(ProptestConfig {
            cases: 256,
            failure_persistence: None,
            rng_seed: proptest::test_runner::RngSeed::Fixed(0x4_07_04),
            ..ProptestConfig::default()
        })]
        #[test]
        fn compression_expansion_preserves_every_synthetic_field(
            points in prop::collection::btree_map(32u32..512, (0u16..12, any::<bool>()), 1..200)
        ) {
            let records: Vec<_> = points.into_iter().map(|(cp, (width, safe))| Record {
                item: vec![cp], observation: json!({"cells":width,"safe":safe,"cursor":[2,width],"cell_text":[-1],"raw":"derived-key"})
            }).collect();
            let table = compress("synthetic", "direct", &records).unwrap();
            prop_assert_eq!(expand(&table).unwrap(), records);
        }
    }

    #[test]
    fn compression_keeps_sequence_and_anomalous_middle_measurement() {
        let records: Vec<_> = [
            (vec![65], 1),
            (vec![66], 7),
            (vec![67], 1),
            (vec![65, 769], 2),
        ]
        .into_iter()
        .map(|(item, cells)| Record {
            item,
            observation: json!({"cells":cells}),
        })
        .collect();
        let actual = expand(&compress("synthetic", "tmux", &records).unwrap()).unwrap();
        assert_eq!(indexed(&actual).unwrap(), indexed(&records).unwrap());
    }

    #[test]
    fn named_clusters_appear_in_every_table() {
        let value: Value = serde_json::from_str(include_str!(
            "../../../../tests/fixtures/terminal-width/corpus.json"
        ))
        .unwrap();
        let records: Vec<_> = corpus(&value)
            .unwrap()
            .into_iter()
            .map(|item| Record {
                item,
                observation: json!({"cells":null}),
            })
            .collect();
        for path in ["direct", "ssh", "tmux", "ssh-tmux"] {
            let expanded =
                indexed(&expand(&compress("synthetic", path, &records).unwrap()).unwrap()).unwrap();
            for group in value["named_clusters"].as_array().unwrap() {
                for named in group["clusters"].as_array().unwrap() {
                    let item: Vec<_> = named["code_points"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|cp| u32::from_str_radix(cp.as_str().unwrap(), 16).unwrap())
                        .collect();
                    assert!(expanded.contains_key(&item), "{path} omits {}", key(&item));
                }
            }
        }
    }

    #[test]
    fn all_65_named_clusters_exist_in_each_committed_table() {
        let root = crate::repository_root(&std::env::current_dir().unwrap()).unwrap();
        let fixtures = root.join("tests/fixtures/terminal-width");
        let corpus: Value =
            serde_json::from_slice(&std::fs::read(fixtures.join("corpus.json")).unwrap()).unwrap();
        let mut named = BTreeSet::new();
        for group in corpus["named_clusters"].as_array().unwrap() {
            for cluster in group["clusters"].as_array().unwrap() {
                let item: Vec<u32> = cluster["code_points"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|cp| u32::from_str_radix(cp.as_str().unwrap(), 16).unwrap())
                    .collect();
                named.insert(item);
            }
        }
        assert_eq!(named.len(), 65);
        for path in hoh_terminal_width::PATHS {
            let bytes = std::fs::read(
                fixtures
                    .join("ubuntu-26.04-x86_64")
                    .join(format!("{path}.json")),
            )
            .unwrap();
            hoh_client::width::PathTable::from_measurements_json(&bytes).unwrap();
            let table: Table = serde_json::from_slice(&bytes).unwrap();
            let expanded = index(&table).unwrap();
            for item in &named {
                assert!(
                    expanded.contains_key(item),
                    "committed {path} table omits named cluster {}",
                    key(item)
                );
            }
        }
    }

    #[test]
    fn generated_shape_is_loadable_by_the_clients_checked_path_table() {
        let observation = crate::terminal::direct(&[65]).unwrap().0;
        let value = json!({"schema_version":"1.0", "platform":"synthetic", "path":"direct",
            "raw_file":"raw/direct.jsonl.gz", "raw_key":"hex code points", "repetitions":2,
            "observations":[observation],
            "ranges":[{"first":32,"last":126,"observation":0}], "sequences":[]});
        let loaded = hoh_client::width::PathTable::from_measurements_json(
            &serde_json::to_vec(&value).unwrap(),
        );
        assert!(loaded.is_ok(), "valid measured table rejected: {loaded:?}");
    }
}
