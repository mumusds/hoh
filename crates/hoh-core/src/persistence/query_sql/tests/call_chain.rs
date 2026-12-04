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

/// The production persistence sources by path relative to `src/persistence` (DC-CR046e amendment 2:
/// the guard reads these, and mutated copies of them in its own negative cases).
type Sources = BTreeMap<PathBuf, String>;

fn sources(root: &Path) -> R<Sources> {
    let mut files = Vec::new();
    rs_files(root, &mut files)?;
    files
        .into_iter()
        .map(|path| {
            Ok((
                path.strip_prefix(root)?.to_path_buf(),
                std::fs::read_to_string(&path)?,
            ))
        })
        .collect()
}

fn items(src: &Sources) -> R<(Fns, Uses)> {
    let impl_re = regex::Regex::new(
        r"\bimpl\b(?:<[^{;]*?>)?\s+(?:[\w:<>, ']+?\s+for\s+)?([A-Z]\w*)[^{;]*\{",
    )?;
    let fn_re = regex::Regex::new(r"\bfn\s+([a-z_]\w*)\s*(?:<[^{;]*?>)?\s*\(")?;
    let use_re = regex::Regex::new(r"\buse\s+([^;]+);")?;
    let mut fns: Fns = BTreeMap::new();
    let mut uses = BTreeMap::new();
    for (path, raw) in src {
        let rel = path.with_extension("");
        let mut module: Vec<String> = rel
            .components()
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .collect();
        if module.last().is_some_and(|m| m == "mod") {
            module.pop();
        }
        let module = module.join("/");
        let file = path.to_string_lossy().into_owned();
        let code = without_test_items(&code_only(raw));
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
                            || u.contains(&format!("{{{first}}}"))
                            || imports_self(u, first))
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

/// `use super::m::{self, ..}` (whitespace removed) imports module `m` itself (M4-T06 S3 fix2: snapshot.rs
/// `use super::closing::{self, Round}` made every `closing::f(..)` call of snapshot.rs invisible).
fn imports_self(used: &str, module: &str) -> bool {
    used.strip_prefix(&format!("super::{module}::{{"))
        .and_then(|list| list.strip_suffix('}'))
        .is_some_and(|list| list.split(',').any(|name| name == "self"))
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
    let (fns, uses) = items(&sources(&root)?)?;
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

/// DC-CR046e amendment (M4-T06 S3 fix2, M4T06S3-201/202): the functions of the getRun call chain
/// that hold an SQL statement text: a literal (its first word `SELECT` or `WITH`), a registered
/// statement (`StmtId::`) or a persistence SQL text constant named in its body. A function the
/// chain reaches with such a text and no entry here fails, and so does an entry the chain does not
/// reach with one. Counting is not the check: every text of these functions is compared by text in
/// [`cr046e_get_run_statement_texts_are_listed`].
const GET_RUN_READ_FUNCTIONS: &[&str] = &[
    "activity_projection::binding_window",
    "activity_projection::in_flight",
    "activity_projection::load",
    "baseline::regression",
    "baseline::tests_asked",
    "baseline::unsettled",
    "blockers::load::Claims",
    "closing::attempts",
    "closing::candidate_evidence",
    "closing::closed",
    "closing::rounds",
    "commands::degraded_tracking",
    "commands::max_seq",
    "commands::run_projection",
    "commands::snapshot_rows",
    "decide::criteria_satisfied",
    "handover::first_input_pending",
    "issues::issues",
    "issues::world",
    "questions::asked_seq",
    "questions::commander",
    "questions::open",
    "questions::runtime",
    "questions::task_question",
    "readiness::plan",
    "readiness::plan_ids",
    "readiness::review",
    "readiness::revision",
    "readiness::run_questions",
    "readiness::run_readiness",
    "readiness::spec_questions",
    "reports::report_status",
    "requirement_progress::previous_requirement_ids",
    "requirement_progress::task_requirement_ids",
    "resources::latest",
    "results::view",
    "retry::run_cost",
    "series::latest",
    "snapshot::candidates",
    "snapshot::claimed",
    "snapshot::evidence_links",
    "snapshot::reports",
    "snapshot::rows",
    "snapshot::run_spec",
    "snapshot::scenario_checks",
    "snapshot::scope",
    "snapshot::standing",
    "snapshot::view_in",
    "spec::indexed",
    "spec_review::authors",
    "spec_review::identities_of",
    "team::at_revision",
    "team::bound",
    "team::lag_scope",
    "team::verdicts",
    "team::view",
    "trace::export",
    "trace::tasks",
    "ui::status_counted",
    "ui_projection::read_in_tx_counted",
    "ui_projection::read_last_activity",
    "ui_projection::read_project_baseline",
    "ui_projection::read_run_baseline",
    "ui_projection::read_spec",
    "ui_task::task_phase_counted",
    "ui_task::ui_task_in_counted",
    "verification::refused",
    "verification::round_of_task",
];

/// A Rust string literal's value: `\n`, `\t`, `\r`, `\0`, `\\`, `\"`, `\'` resolved, and a `\` before a
/// newline drops the newline and the next line's leading whitespace.
fn unescape(body: &str) -> String {
    let mut out = String::with_capacity(body.len());
    let mut chars = body.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('\n') => {
                while chars.peek().is_some_and(|c| c.is_whitespace()) {
                    chars.next();
                }
            }
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('r') => out.push('\r'),
            Some('0') => out.push('\0'),
            Some(other) => out.push(other),
            None => {}
        }
    }
    out
}

/// The string literals of `raw` (located in its `code_only` twin `code`): byte offset and value.
fn literals(code: &str, raw: &str) -> Vec<(usize, String)> {
    let quoted = regex::Regex::new(r#""[s\n]*""#).expect("literal regex");
    quoted
        .find_iter(code)
        .map(|found| {
            let (open, close) = (found.start(), found.end() - 1);
            let body = &raw[open + 1..close];
            let is_raw = open > 0 && matches!(code.as_bytes()[open - 1], b'r' | b'#');
            (
                open,
                if is_raw {
                    body.to_owned()
                } else {
                    unescape(body)
                },
            )
        })
        .collect()
}

fn first_word(text: &str) -> String {
    text.split(|c: char| !c.is_ascii_alphabetic())
        .find(|word| !word.is_empty())
        .unwrap_or("")
        .to_ascii_uppercase()
}

fn is_statement(text: &str) -> bool {
    matches!(first_word(text).as_str(), "SELECT" | "WITH")
}

/// The SQL text of the registered statement whose `StmtId` is `name` (as `debug_registered_sql`,
/// which release builds do not have).
fn registered_sql(name: &str) -> Option<String> {
    crate::persistence::query_sql::REGISTER
        .iter()
        .find(|path| format!("{:?}", path.id) == name)
        .map(|path| path.sql.clone())
}

/// Every persistence SQL text constant (`const NAME: &str = "SELECT ..";` or `"WITH ..`), by module
/// (`a/b` as `items` names it) and name.
fn sql_constants(src: &Sources) -> R<BTreeMap<(String, String), String>> {
    let constant = regex::Regex::new(
        r#"(?ms)^\s*(?:pub(?:\([^)]*\))?\s+)?const ([A-Z][A-Z0-9_]*): &str =\s*"((?:[^"\\]|\\.)*)";"#,
    )?;
    let mut out = BTreeMap::new();
    for (path, raw) in src {
        let mut module: Vec<String> = path
            .with_extension("")
            .components()
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .collect();
        if module.last().is_some_and(|m| m == "mod") {
            module.pop();
        }
        for found in constant.captures_iter(raw) {
            let text = unescape(&found[2]);
            if is_statement(&text) {
                out.insert((module.join("/"), found[1].to_owned()), text);
            }
        }
    }
    Ok(out)
}

/// One SQL statement text of a chain function, or why it has none that can be compared.
#[derive(Debug, PartialEq, Eq)]
enum Text {
    /// The exact text the function prepares: a literal, a constant or a registered statement.
    Exact(String, String),
    /// A statement the function builds at run time (a format-family template or a fragment).
    Built(String),
}

/// The SQL statement texts of one chain function `item` of module `module`.
fn statement_texts(
    module: &str,
    item: &Item,
    constants: &BTreeMap<(String, String), String>,
) -> Vec<Text> {
    let built = regex::Regex::new(
        r"(?:format!|format_args!|write!|writeln!|concat!|\.push_str)\s*\(\s*(?:[A-Za-z_]\w*\s*,\s*)?$",
    )
    .expect("macro regex");
    let fragment = regex::Regex::new(r"\?\d|\b(?:FROM|WHERE|JOIN)\b").expect("fragment regex");
    let mut out = Vec::new();
    for (at, text) in literals(&item.code, &item.raw) {
        let made = built.is_match(item.code[..at].trim_end());
        if is_statement(&text) {
            out.push(if made {
                Text::Built(text)
            } else {
                Text::Exact("literal".to_owned(), text)
            });
        } else if fragment.is_match(&text) && (made || text.contains(" = ?")) {
            out.push(Text::Built(text));
        }
    }
    let registered = regex::Regex::new(r"\bStmtId::([A-Z]\w*)").expect("stmt regex");
    for found in registered.captures_iter(&item.code) {
        let name = found[1].to_owned();
        match registered_sql(&name) {
            Some(sql) => out.push(Text::Exact(
                format!("StmtId::{name}"),
                sql.trim().to_owned(),
            )),
            None => out.push(Text::Built(format!("StmtId::{name} is not registered"))),
        }
    }
    let named =
        regex::Regex::new(r"(?:\b((?:[a-z_]\w*::)+))?\b([A-Z][A-Z0-9_]+)\b").expect("const regex");
    for found in named.captures_iter(&item.code) {
        let path: Vec<&str> = found
            .get(1)
            .map_or("", |p| p.as_str())
            .split("::")
            .filter(|s| !s.is_empty() && !matches!(*s, "super" | "self" | "crate" | "persistence"))
            .collect();
        let owner = path.last().map_or(module.to_owned(), |m| {
            constants
                .keys()
                .map(|(module, _)| module)
                .find(|known| known.rsplit('/').next() == Some(m))
                .cloned()
                .unwrap_or_else(|| (*m).to_owned())
        });
        if let Some(text) = constants.get(&(owner, found[2].to_owned())) {
            out.push(Text::Exact(format!("constant {}", &found[2]), text.clone()));
        }
    }
    out
}

/// The union DC-CR046e amendment (a) compares with: CR-046's named inventory, `OUTSIDE_INVENTORY`
/// and `CONDITIONAL_READS` of the getRun state matrix (`crates/hoh-app/tests/ui_queries/s3_one_h.rs`),
/// each statement by the exact text the matrix compares with the statement trace.
fn listed_texts() -> R<BTreeSet<String>> {
    let path =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../hoh-app/tests/ui_queries/s3_one_h.rs");
    let source = std::fs::read_to_string(&path)?;
    let block = |name: &str| -> R<&str> {
        let from = source
            .find(&format!("const {name}: "))
            .ok_or(format!("{name} is not in {}", path.display()))?;
        let rest = &source[from..];
        Ok(&rest[..rest.find("\n];").ok_or(format!("{name} has no end"))?])
    };
    let mut out = BTreeSet::new();
    for name in ["OUTSIDE_INVENTORY", "CONDITIONAL_READS"] {
        let text = block(name)?;
        out.extend(
            literals(&code_only(text), text)
                .into_iter()
                .map(|(_, sql)| sql)
                .filter(|sql| is_statement(sql)),
        );
    }
    // The named inventory as s3_one_h.rs `inventory_sql` resolves it: its inline reads by their
    // constants there, the others registered statements, trimmed.
    let constant = |name: &str| -> R<String> {
        let found = regex::Regex::new(&format!(r#"const {name}: &str = "((?:[^"\\]|\\.)*)";"#))?
            .captures(&source)
            .ok_or(format!("{name} is not in {}", path.display()))?;
        Ok(unescape(&found[1]))
    };
    let stmt = regex::Regex::new(r#"stmt: "([^"]+)""#)?;
    for found in stmt.captures_iter(block("INVENTORY")?) {
        out.insert(match &found[1] {
            "max_seq" => constant("H_SQL")?,
            "team::view inline SQL" => constant("TEAM_REVISION_SQL")?,
            "snapshot::evidence_links inline SQL" => constant("EVIDENCE_LINKS_SQL")?,
            name => registered_sql(name)
                .ok_or(format!("{name}: not a registered statement"))?
                .trim()
                .to_owned(),
        });
    }
    Ok(out)
}

/// DC-CR046e amendment (a) (M4-T06 S3 fix2): every SQL statement text of every function of getRun's
/// read path is in CR-046's named inventory, `OUTSIDE_INVENTORY` or `CONDITIONAL_READS`, by text,
/// whatever any fixture runs; a statement built at run time cannot be compared and fails; the
/// functions that hold texts are [`GET_RUN_READ_FUNCTIONS`]; and every listed text is a text of
/// the chain (no stale entry).
#[test]
fn cr046e_get_run_statement_texts_are_listed() -> R {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/persistence");
    let wrong = text_guard(&sources(&root)?, &listed_texts()?)?;
    assert!(
        wrong.is_empty(),
        "getRun statement texts:\n{}",
        wrong.join("\n")
    );
    Ok(())
}

/// What the text guard finds wrong in the persistence sources `src`, given the listed texts.
fn text_guard(src: &Sources, listed: &BTreeSet<String>) -> R<Vec<String>> {
    let (fns, uses) = items(src)?;
    let constants = sql_constants(src)?;
    let start: Key = ("commands".into(), "run_projection".into(), None);
    let mut holders = BTreeSet::new();
    let mut seen = BTreeSet::new();
    let mut wrong = Vec::new();
    for (module, name, owner) in reachable(&start, &fns, &uses) {
        let key = match &owner {
            Some(owner) => format!("{module}::{name}::{owner}"),
            None => format!("{module}::{name}"),
        };
        for item in fns[&name]
            .iter()
            .filter(|i| i.module == module && i.owner == owner)
        {
            for text in statement_texts(&module, item, &constants) {
                holders.insert(key.clone());
                match text {
                    Text::Exact(how, sql) => {
                        if !listed.contains(&sql) {
                            wrong.push(format!("{key}: {how} in no list: {sql:?}"));
                        }
                        seen.insert(sql);
                    }
                    Text::Built(sql) => wrong.push(format!(
                        "{key}: SQL built at run time cannot be compared by text: {sql:?}"
                    )),
                }
            }
        }
    }
    let reviewed: BTreeSet<String> = GET_RUN_READ_FUNCTIONS
        .iter()
        .map(|key| (*key).to_owned())
        .collect();
    for key in holders.difference(&reviewed) {
        wrong.push(format!(
            "{key}: a getRun function with SQL and no GET_RUN_READ_FUNCTIONS entry"
        ));
    }
    for key in reviewed.difference(&holders) {
        wrong.push(format!(
            "{key}: listed in GET_RUN_READ_FUNCTIONS but holds no SQL on the chain"
        ));
    }
    for sql in listed.difference(&seen) {
        wrong.push(format!("listed but no getRun function holds it: {sql:?}"));
    }
    Ok(wrong)
}

/// The text guard's own negative cases: a literal, a constant, a registered statement, a
/// format-built statement, a fragment, an escaped continuation and a raw string.
#[test]
fn cr046e_statement_texts_are_exact_and_refuse_built_sql() {
    let item = |raw: &str| Item {
        module: "m".to_owned(),
        file: "m.rs".to_owned(),
        owner: None,
        has_self: false,
        code: code_only(raw),
        raw: raw.to_owned(),
    };
    let constants =
        BTreeMap::from([(("m".to_owned(), "WINDOW".to_owned()), "SELECT 2".to_owned())]);
    let texts = |raw: &str| statement_texts("m", &item(raw), &constants);
    let exact = |how: &str, sql: &str| Text::Exact(how.to_owned(), sql.to_owned());
    assert_eq!(
        texts("{ conn.query_row(\"SELECT a \\\n          FROM t WHERE b = ?1\", [], f); }"),
        [exact("literal", "SELECT a FROM t WHERE b = ?1")]
    );
    assert_eq!(
        texts("{ conn.prepare(WINDOW)?; }"),
        [exact("constant WINDOW", "SELECT 2")]
    );
    assert_eq!(
        texts("{ let s = r#\"SELECT \"x\" FROM t\"#; }"),
        [exact("literal", "SELECT \"x\" FROM t")]
    );
    assert!(matches!(
        texts("{ conn.query_row(&format!(\"SELECT a FROM t WHERE {}\", c), [], f); }").as_slice(),
        [Text::Built(_)]
    ));
    assert!(matches!(
        texts("{ let filter = \"run_id = ?1 AND kind = ?2\"; }").as_slice(),
        [Text::Built(_)]
    ));
    assert!(matches!(
        texts("{ sql.push_str(\" WHERE b = ?2\"); }").as_slice(),
        [Text::Built(_)]
    ));
    assert!(texts("{ let commit = json!({\"commit\": 1}); let e = \"no row\"; }").is_empty());
    assert!(matches!(
        texts("{ stmt(conn, StmtId::NotAStatement)?; }").as_slice(),
        [Text::Built(_)]
    ));
    assert!(imports_self("super::closing::{self,Round}", "closing"));
    assert!(!imports_self("super::closing::{Round,current}", "closing"));
}

/// One edit of a guard mutant: in `file`, `anchor` (which must occur) becomes `with`.
type Edit = (&'static str, &'static str, &'static str);

/// A new read of getRun's path, as the round-3 reviewer's mutants add it (closing.rs).
const PROBE_FN: &str = "\n/// Guard mutant: a read on getRun's path.\npub(super) fn probe_cr046e(conn: &Connection, run_id: &str) -> Result<i64, PersistError> {\n    conn.query_row(\"SELECT count(*) FROM runs WHERE run_id = ?1\", params![run_id], |r| r.get(0))\n        .map_err(sqlite_error)\n}\n";
/// Where closing.rs's production items end.
const CLOSING_TAIL: &str = "\n#[cfg(test)]\npub(super) mod tests;\n";
const QUESTIONS_USE: &str = "use super::blockers::{self, Claims};\n";
const TASK_QUESTION: &str = "    let refusal = refused.contains(task);\n";
const COMMANDER: &str = "    let seq = asked_seq(conn, run_id, decision_id)?;\n";
const MS4_FROM: &str = "            \"SELECT count(*) FROM events WHERE run_id = ?1 AND kind IN (?4, ?5) \\\n             AND json_extract(payload_json, '$.role') = ?2 AND json_extract(payload_json, '$.config_revision') = ?3\",\n";
const MS4_TO: &str = "            &(\"SELECT count(*) FROM events WHERE run_id = ?1 AND kind IN (?4, ?5) \\\n             AND json_extract(payload_json, '$.role') = ?2 AND json_extract(payload_json, '$.config_revision') = ?3\"\n                .to_owned()\n                + \" AND seq > 0\"),\n";

/// DC-CR046e amendment 2 (M4-T06 S3 fix3, M4T06S3-300): the text guard fails CLOSED. Every
/// mutant below adds a statement that is in no list to a function of getRun's path, in a form the
/// round-3 guard skipped or could not parse; the guard must report each, and must report nothing
/// for the unmutated sources. MS4 and MS6 are the round-3 reviewer's (both stayed green in the
/// static guard and in the state matrix); the path call is the reviewer's control MS0.
#[test]
fn cr046e_amendment2_the_text_guard_fails_closed_on_every_bypass_form() -> R {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/persistence");
    let base = sources(&root)?;
    let listed = listed_texts()?;
    let clean = text_guard(&base, &listed)?;
    assert!(clean.is_empty(), "unmutated: {clean:#?}");
    let mutants: Vec<(&str, Vec<Edit>)> = vec![
        (
            "MS4: + suffix on a listed statement (reviewer)",
            vec![("team.rs", MS4_FROM, MS4_TO)],
        ),
        (
            "MS6: a re-exported helper in the Commander branch (reviewer)",
            vec![(
                "questions.rs",
                COMMANDER,
                "    let _details = super::consult::task_details(conn, decision_id).ok();\n    let seq = asked_seq(conn, run_id, decision_id)?;\n",
            )],
        ),
        (
            "MS0: a path call (reviewer's control)",
            vec![
                ("closing.rs", CLOSING_TAIL, "PROBE_FN"),
                (
                    "questions.rs",
                    TASK_QUESTION,
                    "    let refusal = refused.contains(task);\n    let _probe = super::closing::probe_cr046e(conn, run_id)?;\n",
                ),
            ],
        ),
        (
            "alias: use .. as ..",
            vec![
                ("closing.rs", CLOSING_TAIL, "PROBE_FN"),
                (
                    "questions.rs",
                    QUESTIONS_USE,
                    "use super::blockers::{self, Claims};\nuse super::closing::probe_cr046e as probe_count;\n",
                ),
                (
                    "questions.rs",
                    TASK_QUESTION,
                    "    let refusal = refused.contains(task);\n    let _probe = probe_count(conn, run_id)?;\n",
                ),
            ],
        ),
        (
            "glob: use super::closing::*",
            vec![
                ("closing.rs", CLOSING_TAIL, "PROBE_FN"),
                (
                    "questions.rs",
                    QUESTIONS_USE,
                    "use super::blockers::{self, Claims};\n#[allow(unused_imports)]\nuse super::closing::*;\n",
                ),
                (
                    "questions.rs",
                    TASK_QUESTION,
                    "    let refusal = refused.contains(task);\n    let _probe = probe_cr046e(conn, run_id)?;\n",
                ),
            ],
        ),
        (
            "re-export: pub(super) use in another module",
            vec![
                ("closing.rs", CLOSING_TAIL, "PROBE_FN"),
                (
                    "consult.rs",
                    "pub(super) use listing::task_details;\n",
                    "pub(super) use listing::task_details;\npub(super) use super::closing::probe_cr046e;\n",
                ),
                (
                    "questions.rs",
                    COMMANDER,
                    "    let _probe = super::consult::probe_cr046e(conn, run_id)?;\n    let seq = asked_seq(conn, run_id, decision_id)?;\n",
                ),
            ],
        ),
        (
            "imported constant",
            vec![
                (
                    "closing.rs",
                    CLOSING_TAIL,
                    "\npub(super) const PROBE_SQL: &str = \"SELECT count(*) FROM runs WHERE run_id = ?1\";\n\n#[cfg(test)]\npub(super) mod tests;\n",
                ),
                (
                    "questions.rs",
                    QUESTIONS_USE,
                    "use super::blockers::{self, Claims};\nuse super::closing::PROBE_SQL;\n",
                ),
                (
                    "questions.rs",
                    TASK_QUESTION,
                    "    let refusal = refused.contains(task);\n    let _probe: i64 = conn.query_row(PROBE_SQL, params![run_id], |r| r.get(0)).map_err(sqlite_error)?;\n",
                ),
            ],
        ),
        (
            "+ on a listed literal",
            vec![(
                "questions.rs",
                TASK_QUESTION,
                "    let refusal = refused.contains(task);\n    let _probe: i64 = conn.query_row(&(String::from(\"SELECT state FROM candidates WHERE candidate_id = ?1\") + \" OR 1\"), params![task], |r| r.get(0)).map_err(sqlite_error)?;\n",
            )],
        ),
        (
            "format! around a listed literal",
            vec![(
                "questions.rs",
                TASK_QUESTION,
                "    let refusal = refused.contains(task);\n    let _probe: i64 = conn.query_row(&format!(\"{}{}\", \"SELECT state FROM candidates WHERE candidate_id = ?1\", \" OR 1\"), params![task], |r| r.get(0)).map_err(sqlite_error)?;\n",
            )],
        ),
        (
            "a variable",
            vec![(
                "questions.rs",
                TASK_QUESTION,
                "    let refusal = refused.contains(task);\n    let probe = [\"sel\", \"ect 1\"].concat();\n    let _probe: i64 = conn.query_row(&probe, [], |r| r.get(0)).map_err(sqlite_error)?;\n",
            )],
        ),
        (
            "a function value",
            vec![
                ("closing.rs", CLOSING_TAIL, "PROBE_FN"),
                (
                    "questions.rs",
                    TASK_QUESTION,
                    "    let refusal = refused.contains(task);\n    let probe = super::closing::probe_cr046e;\n    let _probe = probe(conn, run_id)?;\n",
                ),
            ],
        ),
        (
            "a method name of two impls",
            vec![
                (
                    "closing.rs",
                    CLOSING_TAIL,
                    "\npub(super) struct Probe;\nimpl Probe {\n    pub(super) fn probe_rows(&self, conn: &Connection) -> rusqlite::Result<i64> {\n        conn.query_row(\"SELECT count(*) FROM runs\", [], |r| r.get(0))\n    }\n}\n\n#[cfg(test)]\npub(super) mod tests;\n",
                ),
                (
                    "blockers.rs",
                    "impl Claims {\n",
                    "impl Claims {\n    pub(super) fn probe_rows(&self, _conn: &Connection) -> rusqlite::Result<i64> {\n        Ok(0)\n    }\n\n",
                ),
                (
                    "questions.rs",
                    TASK_QUESTION,
                    "    let refusal = refused.contains(task);\n    let _probe = super::closing::Probe.probe_rows(conn).map_err(sqlite_error)?;\n",
                ),
            ],
        ),
    ];
    let mut passed = Vec::new();
    for (name, edits) in &mutants {
        let mut src = base.clone();
        for (file, anchor, with) in edits {
            let with = if *with == "PROBE_FN" {
                format!("{PROBE_FN}{CLOSING_TAIL}")
            } else {
                (*with).to_owned()
            };
            let text = src
                .get_mut(Path::new(file))
                .ok_or(format!("{name}: no {file}"))?;
            assert_eq!(
                text.matches(anchor).count(),
                1,
                "{name}: anchor in {file}: {anchor:?}"
            );
            *text = text.replacen(anchor, &with, 1);
        }
        let wrong = text_guard(&src, &listed)?;
        eprintln!("{name}: {wrong:#?}");
        if wrong.is_empty() {
            passed.push(*name);
        }
    }
    assert!(
        passed.is_empty(),
        "the text guard passed these mutants: {passed:#?}"
    );
    Ok(())
}
