/// ADR-044 D6 / CR-053 section 4: names, exclusivity and the independent text snapshot.
/// This function only compares its inputs; neither a source parser nor a trace provides its inventory.
fn registry_problems(
    _names: &[String],
    _lookup: impl Fn(&str) -> Option<String>,
    _inventory: &[&str],
    _outside: &[(&str, &str)],
    _conditional: &[(&str, &str, &str)],
    _snapshot: &[(&str, &str)],
) -> Vec<String> {
    Vec::new() // RED: comparison is not implemented yet.
}

#[test]
fn cr046_typed_g3_eight_negatives_are_independent() {
    let names: Vec<String> = ["A", "B", "C"].map(str::to_owned).into();
    let texts = [("A", "SELECT 1"), ("B", "SELECT 2"), ("C", "SELECT 3")];
    let inventory = ["A", "A"];
    let outside = [("f", "B")];
    let conditional = [("g", "state", "C")];
    let lookup = |name: &str| {
        texts
            .iter()
            .find(|(n, _)| *n == name)
            .map(|(_, text)| (*text).to_owned())
    };
    assert!(
        registry_problems(&names, lookup, &inventory, &outside, &conditional, &texts).is_empty()
    );
    let mut cases = Vec::new();
    cases.push((
        "unlisted",
        registry_problems(&names, lookup, &inventory, &[], &conditional, &texts),
        "registry variant not listed: B",
    ));
    cases.push((
        "unknown",
        registry_problems(&names, lookup, &["A", "X"], &outside, &conditional, &texts),
        "listed name not in registry: X",
    ));
    cases.push((
        "outside-conditional",
        registry_problems(
            &names,
            lookup,
            &inventory,
            &outside,
            &[("g", "state", "C"), ("f", "state", "B")],
            &texts,
        ),
        "variant in outside and conditional inventories: B",
    ));
    cases.push((
        "named-outside",
        registry_problems(
            &names,
            lookup,
            &inventory,
            &[("f", "B"), ("h", "A")],
            &conditional,
            &texts,
        ),
        "named variant also in another inventory: A",
    ));
    cases.push((
        "no-text",
        registry_problems(
            &names,
            |name| if name == "B" { None } else { lookup(name) },
            &inventory,
            &outside,
            &conditional,
            &texts,
        ),
        "registry name has no text: B",
    ));
    cases.push((
        "snapshot-mismatch",
        registry_problems(
            &names,
            lookup,
            &inventory,
            &outside,
            &conditional,
            &[("A", "SELECT 1"), ("B", "SELECT 9"), ("C", "SELECT 3")],
        ),
        "snapshot text differs: B",
    ));
    cases.push((
        "snapshot-missing",
        registry_problems(
            &names,
            lookup,
            &inventory,
            &outside,
            &conditional,
            &[("A", "SELECT 1"), ("C", "SELECT 3")],
        ),
        "snapshot missing name: B",
    ));
    cases.push((
        "snapshot-extra",
        registry_problems(
            &names,
            lookup,
            &inventory,
            &outside,
            &conditional,
            &[
                ("A", "SELECT 1"),
                ("B", "SELECT 2"),
                ("C", "SELECT 3"),
                ("D", "SELECT 4"),
            ],
        ),
        "snapshot name not in registry: D",
    ));
    let mut wrong = Vec::new();
    for (case, problems, expected) in cases {
        println!("G3 {case}: {problems:?}");
        if problems != [expected] {
            wrong.push((case, problems, expected));
        }
    }
    assert!(
        wrong.is_empty(),
        "each negative must report only its own problem: {wrong:?}"
    );
}

/// CR-053 section 4: keep the old text-only duplicate policy until the red run records its gap.
fn outside_duplicates(outside: &[(&str, &str)]) -> bool {
    let texts: std::collections::BTreeSet<&str> = outside.iter().map(|(_, text)| *text).collect();
    texts.len() != outside.len()
}

/// CR-053 section 15.3: the old variant_stream policy drops lookup failures.
fn variant_inventory(
    names: &[&str],
    lookup: impl Fn(&str) -> Result<String, String>,
) -> Result<std::collections::BTreeSet<String>, String> {
    Ok(names.iter().filter_map(|name| lookup(name).ok()).collect())
}

#[test]
fn cr046_typed_g3_duplicates_are_function_variant_pairs() {
    assert!(outside_duplicates(&[("f", "A"), ("f", "A")]));
    assert!(
        !outside_duplicates(&[("f", "A"), ("g", "A")]),
        "one variant in two functions is allowed"
    );
    assert!(!outside_duplicates(&[("f", "A"), ("f", "B")]));
}

#[test]
fn cr046_typed_g3_variant_lookup_failure_propagates() {
    let actual = variant_inventory(&["H", "Missing"], |name| {
        if name == "H" {
            Ok("SELECT 1".into())
        } else {
            Err("Missing: snapshot lookup failed".into())
        }
    });
    assert_eq!(actual, Err("Missing: snapshot lookup failed".into()));
}
