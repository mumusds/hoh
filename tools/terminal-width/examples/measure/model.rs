//! CR-028 measurement tooling. The terminal's state, never a width function, is the oracle.
#![forbid(unsafe_code)]
#![forbid(clippy::disallowed_methods)]

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub type Result<T = ()> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Record {
    pub item: Vec<u32>,
    pub observation: serde_json::Value,
}

pub fn repeated(first: Record, second: Record) -> Result<Record> {
    if first != second {
        return Err(format!(
            "repeated probe disagreement for {}: {}",
            crate::table::key(&first.item),
            difference(&first.observation, &second.observation, "observation")
                .unwrap_or_else(|| "item identity differs".into())
        )
        .into());
    }
    Ok(first)
}

#[cfg(test)]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Run {
    pub identity: serde_json::Value,
    pub paths: BTreeMap<String, Vec<Record>>,
}

#[cfg(test)]
pub fn compare(expected: &Run, actual: &Run) -> Result {
    if let Some(diff) = difference(&expected.identity, &actual.identity, "identity") {
        return Err(diff.into());
    }
    check_paths(expected.paths.keys().map(String::as_str))?;
    check_paths(actual.paths.keys().map(String::as_str))?;
    for path in hoh_terminal_width::PATHS {
        compare_items(
            &crate::table::record_index(&expected.paths[path])?,
            &crate::table::record_index(&actual.paths[path])?,
            path,
        )?;
    }
    Ok(())
}

pub fn check_paths<'a>(paths: impl Iterator<Item = &'a str>) -> Result {
    let actual: std::collections::BTreeSet<_> = paths.collect();
    let expected: std::collections::BTreeSet<_> = hoh_terminal_width::PATHS.into_iter().collect();
    if actual != expected {
        return Err(
            format!("missing or extra path: expected {expected:?}, observed {actual:?}").into(),
        );
    }
    Ok(())
}

pub fn compare_items(
    expected: &BTreeMap<Vec<u32>, &serde_json::Value>,
    actual: &BTreeMap<Vec<u32>, &serde_json::Value>,
    path: &str,
) -> Result {
    for (item, value) in expected {
        let key = crate::table::key(item);
        let found = actual
            .get(item)
            .ok_or_else(|| format!("{path}: missing item {key}"))?;
        if let Some(diff) = difference(value, found, &format!("{path}/{key}")) {
            return Err(diff.into());
        }
    }
    if let Some(item) = actual.keys().find(|item| !expected.contains_key(*item)) {
        return Err(format!("{path}: extra item {}", crate::table::key(item)).into());
    }
    Ok(())
}

/// Locate a field difference, including absent/extra keys and array entries. Used by both the fault tests and the
/// actual full-corpus comparison; it never drops cursor/cell fields or compares just the usable width.
pub fn difference(
    expected: &serde_json::Value,
    actual: &serde_json::Value,
    at: &str,
) -> Option<String> {
    use serde_json::Value;
    match (expected, actual) {
        (Value::Object(a), Value::Object(b)) => {
            for (key, value) in a {
                let here = format!("{at}.{key}");
                let Some(found) = b.get(key) else {
                    return Some(format!("{here}: missing field"));
                };
                if let Some(diff) = difference(value, found, &here) {
                    return Some(diff);
                }
            }
            b.keys()
                .find(|key| !a.contains_key(*key))
                .map(|key| format!("{at}.{key}: extra field"))
        }
        (Value::Array(a), Value::Array(b)) => {
            if a.len() != b.len() {
                return Some(format!("{at}: array length {} != {}", a.len(), b.len()));
            }
            a.iter()
                .zip(b)
                .enumerate()
                .find_map(|(index, (x, y))| difference(x, y, &format!("{at}[{index}]")))
        }
        _ if expected != actual => Some(format!("{at}: {expected} != {actual}")),
        _ => None,
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use serde_json::json;

    fn record() -> Record {
        Record {
            item: vec![65],
            observation: json!({"cells":1}),
        }
    }

    fn run() -> Run {
        Run {
            identity: json!({"version":"tmux 3.6", "config":"fixed", "corpus":"sha"}),
            paths: ["direct", "ssh", "tmux", "ssh-tmux"]
                .into_iter()
                .map(|path| (path.into(), vec![record()]))
                .collect(),
        }
    }

    #[test]
    fn repeated_probe_disagreement_fails() {
        let a = record();
        let mut b = a.clone();
        b.observation["cells"] = json!(2);
        assert!(
            repeated(a, b).is_err(),
            "a disagreeing second actual probe was accepted"
        );
    }

    #[test]
    fn comparison_rejects_missing_path() {
        let expected = run();
        let mut changed = expected.clone();
        changed.paths.remove("ssh");
        assert!(
            compare(&expected, &changed).is_err(),
            "missing path accepted"
        );
    }

    #[test]
    fn comparison_rejects_missing_item() {
        let expected = run();
        let mut changed = expected.clone();
        changed.paths.get_mut("direct").unwrap().clear();
        assert!(
            compare(&expected, &changed).is_err(),
            "missing item accepted"
        );
    }

    #[test]
    fn comparison_rejects_extra_item() {
        let expected = run();
        let mut changed = expected.clone();
        let mut extra = record();
        extra.item = vec![66];
        changed.paths.get_mut("direct").unwrap().push(extra);
        assert!(compare(&expected, &changed).is_err(), "extra item accepted");
    }

    #[test]
    fn comparison_rejects_duplicate_item() {
        let expected = run();
        let mut changed = expected.clone();
        changed.paths.get_mut("direct").unwrap().push(record());
        assert!(
            compare(&expected, &changed).is_err(),
            "duplicate item accepted"
        );
    }

    #[test]
    fn comparison_rejects_changed_value() {
        let expected = run();
        let mut changed = expected.clone();
        changed.paths.get_mut("direct").unwrap()[0].observation["cells"] = json!(2);
        assert!(
            compare(&expected, &changed).is_err(),
            "changed value accepted"
        );
    }

    #[test]
    fn comparison_rejects_version_drift() {
        let expected = run();
        let mut changed = expected.clone();
        changed.identity["version"] = json!("tmux 3.7");
        assert!(
            compare(&expected, &changed).is_err(),
            "version drift accepted"
        );
    }

    #[test]
    fn comparison_rejects_config_and_corpus_drift() {
        let expected = run();
        for field in ["config", "corpus"] {
            let mut changed = expected.clone();
            changed.identity[field] = json!("changed");
            assert!(
                compare(&expected, &changed).is_err(),
                "{field} drift accepted"
            );
        }
    }

    #[test]
    fn comparison_accepts_equal_records_and_repetitions() {
        let expected = run();
        assert!(compare(&expected, &expected).is_ok());
        assert_eq!(repeated(record(), record()).unwrap(), record());
    }
}
