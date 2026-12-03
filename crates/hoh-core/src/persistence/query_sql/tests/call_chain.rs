//! DC-M4T02S3b / M4T02S3-300 item 5: the one-H source guard's file list is derived from the
//! getRun call chain (`commands::run_projection` and every persistence function it reaches),
//! never written by hand. Secondary defence only: the named-barrier test proves behaviour.
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;
type Fns = BTreeMap<String, Vec<Item>>;
type Uses = BTreeMap<String, Vec<String>>;

/// One function item of a production persistence source file.
struct Item {
    module: String,
    file: String,
    owner: Option<String>,
    has_self: bool,
    code: String,
    raw: String,
}

/// Replace comment bytes and string/char literal contents with ASCII filler, keeping offsets,
/// so braces, calls and keywords are searched in code only. Comments become spaces, literal
/// contents `s` (strings) or `c` (chars); newlines stay.
pub(super) fn code_only(src: &str) -> String {
    let b = src.as_bytes();
    let mut out = b.to_vec();
    let mut i = 0;
    let blank = |out: &mut Vec<u8>, from: usize, to: usize, fill: u8| {
        for byte in &mut out[from..to] {
            if *byte != b'\n' {
                *byte = fill;
            }
        }
    };
    while i < b.len() {
        let ident_before = i > 0 && (b[i - 1].is_ascii_alphanumeric() || b[i - 1] == b'_');
        if b[i..].starts_with(b"//") {
            let end = src[i..].find('\n').map_or(b.len(), |n| i + n);
            blank(&mut out, i, end, b' ');
            i = end;
        } else if b[i..].starts_with(b"/*") {
            let end = src[i + 2..].find("*/").map_or(b.len(), |n| i + 2 + n + 2);
            blank(&mut out, i, end, b' ');
            i = end;
        } else if !ident_before && (b[i] == b'r' || (b[i] == b'b' && b.get(i + 1) == Some(&b'r'))) {
            let start = if b[i] == b'b' { i + 2 } else { i + 1 };
            let hashes = b[start..].iter().take_while(|c| **c == b'#').count();
            if b.get(start + hashes) == Some(&b'"') {
                let close = format!("\"{}", "#".repeat(hashes));
                let body = start + hashes + 1;
                let end = src[body..].find(&close).map_or(b.len(), |n| body + n);
                blank(&mut out, body, end, b's');
                i = end + close.len();
            } else {
                i += 1;
            }
        } else if b[i] == b'"' {
            let mut j = i + 1;
            while j < b.len() && b[j] != b'"' {
                j += if b[j] == b'\\' { 2 } else { 1 };
            }
            blank(&mut out, i + 1, j.min(b.len()), b's');
            i = j + 1;
        } else if b[i] == b'\'' {
            // A char literal ('x', '\n', '\u{..}'); a lifetime has no closing quote nearby.
            let end = if b.get(i + 1) == Some(&b'\\') {
                src.get(i + 3..)
                    .and_then(|rest| rest.find('\''))
                    .map(|n| i + 3 + n)
            } else {
                src[i + 1..]
                    .char_indices()
                    .nth(1)
                    .filter(|(_, c)| *c == '\'')
                    .map(|(n, _)| i + 1 + n)
            };
            match end {
                Some(end) => {
                    blank(&mut out, i + 1, end, b'c');
                    i = end + 1;
                }
                None => i += 1,
            }
        } else {
            i += 1;
        }
    }
    String::from_utf8(out).expect("ASCII filler keeps UTF-8")
}

fn block_end(code: &str, open: usize) -> usize {
    let mut depth = 0usize;
    for (at, byte) in code.as_bytes().iter().enumerate().skip(open) {
        match byte {
            b'{' => depth += 1,
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    return at + 1;
                }
            }
            _ => {}
        }
    }
    code.len()
}

/// Blank every `#[cfg(test)]` item so test-only helpers never enter the chain.
fn without_test_items(code: &str) -> String {
    let mut code = code.to_owned();
    while let Some(at) = code.find("#[cfg(test)]") {
        let after = at + "#[cfg(test)]".len();
        let semi = code[after..].find(';').map(|n| after + n);
        let brace = code[after..].find('{').map(|n| after + n);
        let end = match (semi, brace) {
            (Some(s), Some(b)) if s < b => s + 1,
            (_, Some(b)) => block_end(&code, b),
            (Some(s), None) => s + 1,
            (None, None) => code.len(),
        };
        // Keep byte offsets: every byte of the item becomes a space, newlines stay.
        let filler: String = code[at..end]
            .chars()
            .map(|c| {
                if c == '\n' {
                    "\n".to_owned()
                } else {
                    " ".repeat(c.len_utf8())
                }
            })
            .collect();
        code.replace_range(at..end, &filler);
    }
    code
}

fn rs_files(dir: &Path, out: &mut Vec<PathBuf>) -> R {
    for entry in std::fs::read_dir(dir)? {
        let path = entry?.path();
        if path.is_dir() {
            if path.file_name().is_some_and(|n| n != "tests") {
                rs_files(&path, out)?;
            }
        } else if path.extension().is_some_and(|e| e == "rs")
            && path.file_name().is_some_and(|n| n != "tests.rs")
        {
            out.push(path);
        }
    }
    Ok(())
}

fn items(root: &Path) -> R<(Fns, Uses)> {
    let mut files = Vec::new();
    rs_files(root, &mut files)?;
    files.sort();
    let impl_re = regex::Regex::new(
        r"\bimpl\b(?:<[^{;]*?>)?\s+(?:[\w:<>, ']+?\s+for\s+)?([A-Z]\w*)[^{;]*\{",
    )?;
    let fn_re = regex::Regex::new(r"\bfn\s+([a-z_]\w*)\s*(?:<[^{;]*?>)?\s*\(")?;
    let use_re = regex::Regex::new(r"\buse\s+([^;]+);")?;
    let mut fns: Fns = BTreeMap::new();
    let mut uses = BTreeMap::new();
    for path in files {
        let rel = path.strip_prefix(root)?.with_extension("");
        let mut module: Vec<String> = rel
            .components()
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .collect();
        if module.last().is_some_and(|m| m == "mod") {
            module.pop();
        }
        let module = module.join("/");
        let file = path.strip_prefix(root)?.to_string_lossy().into_owned();
        let raw = std::fs::read_to_string(&path)?;
        let code = without_test_items(&code_only(&raw));
        let impls: Vec<(usize, usize, String)> = impl_re
            .captures_iter(&code)
            .map(|c| {
                let open = c.get(0).expect("match").end() - 1;
                (open, block_end(&code, open), c[1].to_owned())
            })
            .collect();
        uses.insert(
            module.clone(),
            use_re
                .captures_iter(&code)
                .map(|c| c[1].split_whitespace().collect::<String>())
                .collect(),
        );
        for found in fn_re.captures_iter(&code) {
            let whole = found.get(0).expect("match");
            // Close the parameter list, then the body opens at the first `{` before any `;`.
            let mut depth = 1usize;
            let mut at = whole.end();
            let bytes = code.as_bytes();
            while at < bytes.len() && depth > 0 {
                match bytes[at] {
                    b'(' | b'[' => depth += 1,
                    b')' | b']' => depth -= 1,
                    _ => {}
                }
                at += 1;
            }
            let rest = &code[at..];
            let (Some(open), semi) = (rest.find('{'), rest.find(';')) else {
                continue;
            };
            if semi.is_some_and(|s| s < open) {
                continue;
            }
            let open = at + open;
            let end = block_end(&code, open);
            let params = code[whole.end()..at].trim_start();
            let has_self = ["self", "&self", "&mut self", "mut self", "&'"]
                .iter()
                .any(|p| params.starts_with(p))
                && params
                    .split([',', ')'])
                    .next()
                    .is_some_and(|p| p.contains("self"));
            let owner = impls
                .iter()
                .find(|(from, to, _)| *from < whole.start() && whole.start() < *to)
                .map(|(_, _, t)| t.clone());
            fns.entry(found[1].to_owned()).or_default().push(Item {
                module: module.clone(),
                file: file.clone(),
                owner,
                has_self,
                code: code[open..end].to_owned(),
                raw: raw[open..end].to_owned(),
            });
        }
    }
    Ok((fns, uses))
}

type Key = (String, String, Option<String>);

/// Resolve `super::`/`crate::persistence::`/`self::` paths, child and `use`-imported modules,
/// same-module calls, `Type::f`/`Self::f`, and method calls whose name has exactly one
/// `self` method in persistence (an over-approximation strengthens the guard).
fn callees(module: &str, body: &str, fns: &Fns, uses: &Uses) -> BTreeSet<Key> {
    let call = regex::Regex::new(r"([A-Za-z_]\w*)\s*(?:::<[^>]*>)?\s*\(").expect("call regex");
    let path_tail = regex::Regex::new(r"((?:[A-Za-z_]\w*\s*::\s*)+)$").expect("path regex");
    let here: Vec<&str> = if module.is_empty() {
        vec![]
    } else {
        module.split('/').collect()
    };
    let parent = here[..here.len().saturating_sub(1)].to_vec();
    let free = |target: &str, name: &str| -> BTreeSet<Key> {
        fns.get(name)
            .into_iter()
            .flatten()
            .filter(|i| i.module == target && i.owner.is_none())
            .map(|i| (i.module.clone(), name.to_owned(), None))
            .collect()
    };
    let mut out = BTreeSet::new();
    for c in call.captures_iter(body) {
        let found = c.get(1).expect("name");
        let name = found.as_str();
        if !name.starts_with(|ch: char| ch.is_ascii_lowercase() || ch == '_')
            || !fns.contains_key(name)
        {
            continue;
        }
        let before = body[..found.start()].trim_end();
        if before.ends_with('.') {
            let candidates: Vec<_> = fns
                .get(name)
                .into_iter()
                .flatten()
                .filter(|i| i.has_self)
                .collect();
            if let [only] = candidates.as_slice() {
                out.insert((only.module.clone(), name.to_owned(), only.owner.clone()));
            }
            continue;
        }
        // Only the text right before the name can hold its path.
        let cut = before.len().saturating_sub(160);
        let cut = (cut..=before.len())
            .find(|at| before.is_char_boundary(*at))
            .unwrap_or(before.len());
        let path = path_tail
            .captures(&before[cut..])
            .map(|p| p[1].split_whitespace().collect::<String>())
            .unwrap_or_default();
        let segs: Vec<&str> = path.split("::").filter(|s| !s.is_empty()).collect();
        if segs.is_empty() {
            let same = free(module, name);
            if !same.is_empty() {
                out.extend(same);
                continue;
            }
            // `use super::m::f;` or `use super::m::{f, g};`
            for used in uses.get(module).into_iter().flatten() {
                let Some(prefix) = used.strip_prefix("super::") else {
                    continue;
                };
                let prefix = if prefix.starts_with('{') {
                    format!("::{prefix}")
                } else {
                    prefix.to_owned()
                };
                let (path, names) = match prefix.split_once("::{") {
                    Some((p, list)) => (
                        p.to_owned(),
                        list.trim_end_matches('}')
                            .split(',')
                            .map(str::to_owned)
                            .collect::<Vec<_>>(),
                    ),
                    None => match prefix.rsplit_once("::") {
                        Some((p, n)) => (p.to_owned(), vec![n.to_owned()]),
                        None => continue,
                    },
                };
                if names.iter().any(|n| n == name) {
                    let target: Vec<&str> = parent
                        .iter()
                        .copied()
                        .chain(path.split("::").filter(|s| !s.is_empty()))
                        .collect();
                    out.extend(free(&target.join("/"), name));
                }
            }
            continue;
        }
        if segs
            .last()
            .is_some_and(|s| s.starts_with(char::is_uppercase))
        {
            let owner = segs
                .last()
                .filter(|s| **s != "Self")
                .map(|s| (*s).to_owned());
            out.extend(
                fns[name]
                    .iter()
                    .filter(|i| i.owner.is_some() && (owner.is_none() || i.owner == owner))
                    .map(|i| (i.module.clone(), name.to_owned(), i.owner.clone())),
            );
            continue;
        }
        let target: Option<Vec<&str>> = match segs[0] {
            "crate" if segs.get(1) == Some(&"persistence") => Some(segs[2..].to_vec()),
            "crate" | "std" | "rusqlite" | "serde" | "serde_json" | "regex" => None,
            "self" => Some(
                here.iter()
                    .copied()
                    .chain(segs[1..].iter().copied())
                    .collect(),
            ),
            "super" => {
                let ups = segs.iter().take_while(|s| **s == "super").count();
                let base = &here[..here.len().saturating_sub(ups)];
                Some(
                    base.iter()
                        .copied()
                        .chain(segs[ups..].iter().copied())
                        .collect(),
                )
            }
            // A child module of this file, or a sibling module this file imports.
            first => {
                let child: Vec<&str> = here.iter().copied().chain(segs.iter().copied()).collect();
                if !free(&child.join("/"), name).is_empty() {
                    Some(child)
                } else if uses.get(module).into_iter().flatten().any(|u| {
                    u.starts_with("super::")
                        && (u.ends_with(&format!("::{first}"))
                            || u.contains(&format!("{{{first},"))
                            || u.contains(&format!(",{first},"))
                            || u.contains(&format!(",{first}}}"))
                            || u.contains(&format!("{{{first}}}")))
                }) {
                    Some(parent.iter().copied().chain(segs.iter().copied()).collect())
                } else if !free(module, name).is_empty() {
                    // An inline child module (`mod debug_barrier { .. }`) belongs to this file.
                    Some(here.clone())
                } else {
                    None
                }
            }
        };
        if let Some(target) = target {
            out.extend(free(&target.join("/"), name));
        }
    }
    out
}

fn reachable(start: &Key, fns: &Fns, uses: &Uses) -> BTreeSet<Key> {
    let mut seen = BTreeSet::from([start.clone()]);
    let mut stack = vec![start.clone()];
    while let Some((module, name, owner)) = stack.pop() {
        for item in fns.get(&name).into_iter().flatten() {
            if item.module != module || item.owner != owner {
                continue;
            }
            for next in callees(&module, &item.code, fns, uses) {
                if seen.insert(next.clone()) {
                    stack.push(next);
                }
            }
        }
    }
    seen
}

/// Transaction control or a second connection in a function of the getRun read.
fn split_in(item: &Item) -> Option<String> {
    for forbidden in [
        "execute_batch(",
        "execute(",
        "unchecked_transaction",
        "transaction(",
        "savepoint(",
        "Connection::open",
        "open_reader(",
        "reader(",
    ] {
        if item.code.contains(forbidden) {
            return Some(forbidden.to_owned());
        }
    }
    // A literal that is (or contains, after `;`) a transaction statement. JSON keys and index
    // strings such as `"commit":` or `["commit"]` are data, not SQL.
    let literal = regex::Regex::new(r#""((?:[^"\\]|\\.)*)"\s*(.?)"#).expect("literal regex");
    let control =
        regex::Regex::new(r"(?i)(?:^|;)\s*(?:BEGIN|COMMIT|ROLLBACK|SAVEPOINT|RELEASE|END)\b")
            .expect("control regex");
    literal
        .captures_iter(&item.raw)
        .find(|c| !matches!(&c[2], ":" | "]") && control.is_match(&c[1]))
        .map(|c| c[0].to_owned())
}

#[test]
fn cr044_m4t02s3_300_get_run_call_chain_derives_the_guard_file_list() -> R {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/persistence");
    let (fns, uses) = items(&root)?;
    let start: Key = ("commands".into(), "run_projection".into(), None);
    let chain = reachable(&start, &fns, &uses);
    let mut files = BTreeSet::new();
    let mut splits = Vec::new();
    for (module, name, owner) in &chain {
        for item in fns[name]
            .iter()
            .filter(|i| &i.module == module && &i.owner == owner)
        {
            files.insert(item.file.clone());
            if (module, name) != (&start.0, &start.1)
                && let Some(found) = split_in(item)
            {
                splits.push(format!("{}::{name}: {found}", item.file));
            }
        }
    }
    eprintln!("getRun call chain: {} functions in {files:?}", chain.len());
    for required in [
        "commands.rs",
        "ui_projection.rs",
        "ui.rs",
        "ui_task.rs",
        "team.rs",
        "pages.rs",
    ] {
        assert!(
            files.contains(required),
            "derived file list lacks {required}: {files:?}"
        );
    }
    // CR-046 C46-2: read_in_tx reads the serving generation through read_in_tx_counted and
    // status_counted; ui::serving_at is no longer on the getRun path.
    for required in [
        "read_in_tx",
        "read_in_tx_counted",
        "ui_task_in_counted",
        "task_phase_counted",
        "view",
        "status_counted",
    ] {
        assert!(
            chain.iter().any(|(_, n, _)| n == required),
            "derived chain lacks {required}"
        );
    }
    assert!(
        splits.is_empty(),
        "M4T02S3-300: the getRun read must stay one transaction: {splits:#?}"
    );
    Ok(())
}

#[test]
fn cr044_m4t02s3_300_call_chain_guard_refuses_callee_splits() {
    // Negative canaries for the reviewer's O4/R1/R2/R3/R4 shapes and the lower-case spelling.
    for body in [
        "{ let mut serving = status_counted(conn, &mut stats)?; conn.execute_batch(\"COMMIT\")?; conn.execute_batch(\"BEGIN\")?; }",
        "{ conn.execute_batch(\"COMMIT; BEGIN\").map_err(sqlite_error)?; }",
        "{ let reader = Connection::open(conn.path().unwrap_or_default())?; }",
        "{ conn.execute(\"commit\", [])?; }",
        "{ let s = stmt(conn, \"end transaction\"); }",
        "{ let tx = conn.unchecked_transaction()?; }",
    ] {
        let code = code_only(body);
        let item = Item {
            module: String::new(),
            file: String::new(),
            owner: None,
            has_self: false,
            code,
            raw: body.to_owned(),
        };
        assert!(split_in(&item).is_some(), "canary passed: {body}");
    }
    let clean = "{ let x = stmt(conn, StmtId::Watermark)?; let y = json!({\"commit\": 1}); }";
    let item = Item {
        module: String::new(),
        file: String::new(),
        owner: None,
        has_self: false,
        code: code_only(clean),
        raw: clean.to_owned(),
    };
    assert_eq!(split_in(&item), None);
}

/// DC-CR046e item 2 (M4-T06 S3 fix1): every read site of the getRun call chain, by function
/// (`module::name`, `::Owner` for a method): the SQL literals (`"SELECT`, `"WITH`), registered
/// statements (`StmtId::`) and uses of the module's SQL text constants in its body. SQL passed in
/// as a parameter is counted where the constant is named (activity_projection::load). A new read in a chain function, or a new function with
/// one, changes this table and fails until the table and the branch list of the getRun state
/// matrix (`crates/hoh-app/tests/ui_queries/s3_one_h.rs` `BRANCHES`, `CONDITIONAL_READS`) name
/// the state that runs it. A new condition around an existing site does not change the table:
/// the branch list is the reviewed record for that (ADR-041).
const GET_RUN_READ_SITES: &[(&str, usize)] = &[
    ("activity_projection::activity_facts", 1),
    ("activity_projection::attempts", 1),
    ("activity_projection::events_of_kind", 1),
    ("baseline::regression", 3),
    ("baseline::tests_asked", 1),
    ("baseline::unsettled", 1),
    ("blockers::load::Claims", 3),
    ("closing::rounds", 1),
    ("commands::degraded_tracking", 1),
    ("commands::max_seq", 1),
    ("commands::run_projection", 1),
    ("commands::snapshot_rows", 1),
    ("decide::criteria_satisfied", 3),
    ("handover::first_input_pending", 1),
    ("issues::issues", 1),
    ("issues::world", 4),
    ("questions::asked_seq", 2),
    ("questions::commander", 1),
    ("questions::open", 1),
    ("questions::runtime", 1),
    ("questions::task_question", 2),
    ("readiness::plan", 2),
    ("readiness::plan_ids", 1),
    ("readiness::review", 3),
    ("readiness::revision", 3),
    ("readiness::run_questions", 1),
    ("readiness::run_readiness", 1),
    ("readiness::spec_questions", 1),
    ("reports::report_status", 1),
    ("requirement_progress::previous_requirement_ids", 2),
    ("requirement_progress::task_requirement_ids", 1),
    ("resources::latest", 1),
    ("results::view", 3),
    ("retry::run_cost", 2),
    ("series::latest", 1),
    ("snapshot::candidates", 1),
    ("snapshot::claimed", 1),
    ("snapshot::evidence_links", 1),
    ("snapshot::reports", 1),
    ("snapshot::rows", 1),
    ("snapshot::run_spec", 1),
    ("snapshot::scenario_checks", 1),
    ("snapshot::scope", 1),
    ("snapshot::standing", 1),
    ("snapshot::view_in", 1),
    ("spec::indexed", 2),
    ("spec_review::authors", 1),
    ("spec_review::identities_of", 1),
    ("team::at_revision", 1),
    ("team::bound", 1),
    ("team::lag_scope", 1),
    ("team::verdicts", 2),
    ("team::view", 2),
    ("trace::export", 5),
    ("trace::tasks", 1),
    ("ui::status_counted", 1),
    ("ui_projection::read_in_tx_counted", 1),
    ("ui_projection::read_last_activity", 1),
    ("ui_projection::read_project_baseline", 1),
    ("ui_projection::read_run_baseline", 4),
    ("ui_projection::read_spec", 1),
    ("ui_task::task_phase_counted", 2),
    ("ui_task::ui_task_in_counted", 4),
    ("verification::refused", 1),
    ("verification::round_of_task", 1),
];

fn read_sites(raw: &str, code: &str, consts: &[String]) -> usize {
    let named = consts
        .iter()
        .map(|name| {
            regex::Regex::new(&format!(r"\b{name}\b"))
                .map_or(0, |word| word.find_iter(code).count())
        })
        .sum::<usize>();
    raw.matches("\"SELECT").count()
        + raw.matches("\"WITH").count()
        + raw.matches("StmtId::").count()
        + named
}

/// The names of a file's module-level SQL text constants (`const NAME: &str = "SELECT ..`).
fn sql_consts(source: &str) -> Vec<String> {
    regex::Regex::new(
        r#"(?m)^\s*(?:pub(?:\([^)]*\))?\s+)?const ([A-Z][A-Z0-9_]*): &str = "(?:SELECT|WITH)\b"#,
    )
    .map(|re| re.captures_iter(source).map(|c| c[1].to_owned()).collect())
    .unwrap_or_default()
}

#[test]
fn cr046e_get_run_read_sites_are_the_reviewed_table() -> R {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/persistence");
    let (fns, uses) = items(&root)?;
    let start: Key = ("commands".into(), "run_projection".into(), None);
    let mut found = BTreeMap::new();
    let mut consts: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (module, name, owner) in reachable(&start, &fns, &uses) {
        for item in fns[&name]
            .iter()
            .filter(|i| i.module == module && i.owner == owner)
        {
            if !consts.contains_key(&item.file) {
                let source = std::fs::read_to_string(root.join(&item.file))?;
                consts.insert(item.file.clone(), sql_consts(&source));
            }
            let sites = read_sites(&item.raw, &item.code, &consts[&item.file]);
            if sites > 0 {
                let key = match &owner {
                    Some(owner) => format!("{module}::{name}::{owner}"),
                    None => format!("{module}::{name}"),
                };
                *found.entry(key).or_insert(0) += sites;
            }
        }
    }
    let reviewed: BTreeMap<String, usize> = GET_RUN_READ_SITES
        .iter()
        .map(|(key, sites)| ((*key).to_owned(), *sites))
        .collect();
    let table: String = found
        .iter()
        .map(|(key, sites)| format!("    (\"{key}\", {sites}),\n"))
        .collect();
    assert_eq!(
        found, reviewed,
        "getRun's read sites changed: add the state that runs the new read to s3_one_h's matrix, then this table:\n{table}"
    );
    Ok(())
}

#[test]
fn cr046e_read_sites_count_literals_registered_statements_and_sql_constants() {
    let none: &[String] = &[];
    let site = |raw: &str, consts: &[String]| read_sites(raw, &code_only(raw), consts);
    assert_eq!(site("{ conn.query_row(\"SELECT 1\", [], f); }", none), 1);
    assert_eq!(
        site(
            "{ stmt(conn, StmtId::Watermark)?; let w = \"WITH x AS (SELECT 1) SELECT * FROM x\"; }",
            none
        ),
        2
    );
    assert_eq!(site("{ let commit = json!({\"commit\": 1}); }", none), 0);
    let consts = sql_consts(
        "const IN_FLIGHT: &str = \"SELECT 1\";\npub(super) const OTHER: &str = \"WITH x AS (SELECT 1) SELECT 1\";\nconst NOT_SQL: &str = \"x\";",
    );
    assert_eq!(consts, ["IN_FLIGHT", "OTHER"]);
    assert_eq!(
        site(
            "{ conn.prepare(IN_FLIGHT)?; let s = \"IN_FLIGHT\"; }",
            &consts
        ),
        1
    );
}
