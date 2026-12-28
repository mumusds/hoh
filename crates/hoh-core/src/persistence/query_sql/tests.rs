use super::*;
use rusqlite::{params, params_from_iter};

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

#[test]
fn registered_query_plans_use_declared_identity_and_range_searches() -> R {
    let conn = Connection::open_in_memory()?;
    crate::persistence::migrate(&conn, crate::persistence::MIGRATIONS)?;
    conn.execute_batch(
        "INSERT INTO projects VALUES('p','/repo',0,'now');
         INSERT INTO specs VALUES('s','p',printf('%064d',0),1);
         INSERT INTO runs(run_id,project_id,spec_id,state,mode,created_at) VALUES('r','p','s','RUNNING','BUILD','now');
         INSERT INTO tasks(task_id,run_id,spec_id,state,role,writer,created_seq) VALUES('t','r','s','RUNNING','qa',0,0);
         INSERT INTO attempts(attempt_id,task_id,state,role_epoch,host_epoch,config_revision) VALUES('a','t','RUNNING',1,1,1);
         INSERT INTO candidates VALUES('c','r',printf('%040d',0),printf('%040d',0),printf('%064d',0),printf('%064d',0),printf('%064d',0),'/repo','VERIFYING','now');
         INSERT INTO artifacts VALUES('art',printf('%064d',0),'object',0,'application/json');",
    )?;
    conn.execute_batch(
        "UPDATE ui_index_generations SET indexed_through=1000,target_watermark=1000 WHERE generation=1;
        INSERT INTO ui_iteration_ranges VALUES(1,'r',1,'iteration',0,NULL);
        INSERT INTO sessions VALUES('session','codex','qa',NULL,NULL,'fixture','{}');",
    )?;
    for i in 0..1000 {
        let id = format!("e-{i}");
        conn.execute(
            "INSERT INTO evidence VALUES(?1,'c','a','art','unit','check','PASS','product','now')",
            params![id],
        )?;
        conn.execute("INSERT INTO events(project_id,event_id,run_id,kind,payload_json,created_at) VALUES('p',?1,'r','evidence.recorded',?2,'now')", params![crate::ids::child_id(&id,"evidence"),serde_json::json!({"evidence_id":id}).to_string()])?;
    }
    conn.execute_batch("INSERT INTO ui_event_index(generation,seq,run_id,iteration_key,attempt_id,role,role_epoch,session_id,input_id,task_id,candidate_id,kind)
        SELECT 1,seq,'r','iteration','a','qa',1,'session','input-'||seq,'task-'||seq,'c',kind FROM events;
        INSERT INTO runs(run_id,project_id,spec_id,state,mode,created_at) SELECT 'run-'||seq,'p','s','RUNNING','BUILD','now' FROM events;
        INSERT INTO ui_pending_runs SELECT 1,1,'run-'||seq FROM events;
        INSERT INTO ui_index_generations(generation,target_watermark) SELECT seq+1,1000 FROM events;")?;
    for i in 0..1000 {
        conn.execute(
            "INSERT INTO ui_task_facts VALUES(1,?1,?2,'r',1,'RUNNING',1,'a',1,?1,0)",
            params![i + 1, format!("task-{i}")],
        )?;
        conn.execute(
            "INSERT INTO ui_task_heads VALUES(1,?1,'r','RUNNING',1,?2,0)",
            params![format!("task-{i}"), i],
        )?;
        conn.execute(
            "INSERT INTO ui_attempt_heads VALUES(1,?1,?2,'RUNNING','2026-11-28T00:00:00Z')",
            params![format!("attempt-{i}"), format!("task-{i}")],
        )?;
        conn.execute(
            "INSERT INTO ui_run_winner_facts VALUES(1,'r',?1,'t')",
            [i + 1],
        )?;
        conn.execute(
            "INSERT INTO ui_evidence_publications VALUES(1,?1,?2)",
            params![format!("e-{i}"), i + 1],
        )?;
    }
    // Keep the original default-planner assertions and also prove every registered plan
    // with the production connection's query planner stability guarantee enabled.
    for qpsg in [false, true] {
        conn.set_db_config(
            rusqlite::config::DbConfig::SQLITE_DBCONFIG_ENABLE_QPSG,
            qpsg,
        )?;
        for (i, path) in REGISTER.iter().enumerate() {
            assert!(
                !REGISTER[..i].iter().any(|p| p.id == path.id),
                "duplicate {:?}",
                path.id
            );
            assert!(!path.purpose.is_empty() && !path.bound.is_empty());
            // A VALUES/UPSERT writer has no read-plan node; all other paths retain named SEARCHes.
            assert!(
                !path.indexes.is_empty()
                    || (path.sql.starts_with("INSERT INTO") && path.searches.is_empty())
            );
            for index in path.indexes {
                assert!(path.searches.iter().any(|plan| plan.contains(index)));
            }
            for key in path.equality_keys {
                assert!(
                    path.searches
                        .iter()
                        .any(|plan| plan.contains(&format!("{key}=?")))
                );
            }
            let mut plan = conn.prepare(&format!("EXPLAIN QUERY PLAN {}", path.sql))?;
            let args = vec![rusqlite::types::Value::Null; plan.parameter_count()];
            let details = plan
                .query_map(params_from_iter(args), |r| r.get::<_, String>(3))?
                .collect::<Result<Vec<_>, _>>()?;
            eprintln!(
                "CR046_PLAN qpsg={qpsg} id={:?} details={details:?}",
                path.id
            );
            for expected in path.searches {
                assert!(
                    details.iter().any(|line| line == expected),
                    "{:?}: missing {expected}; {details:?}",
                    path.id
                );
            }
            let sorts = details
                .iter()
                .filter(|line| line.contains("TEMP B-TREE"))
                .count();
            let bounded_sorts = match path.id {
                StmtId::InputBirthWindow => 6, // Each separately LIMITED branch contains <=768 rows.
                StmtId::InputLifecycle | StmtId::InputAnswer | StmtId::CandidateLifecycle => 1, // Fixed 8/2/2/4 full event ids.
                _ => 0,
            };
            assert_eq!(
                sorts, bounded_sorts,
                "{:?}: unexpected unbounded sort: {details:?}",
                path.id
            );
            for table in [
                "events",
                "evidence",
                "input_queue",
                "ui_event_index",
                "candidates",
                "ev",
                "e",
                "i",
                "ui_task_facts",
                "ui_task_heads",
                "ui_attempt_heads",
                "ui_run_winner_facts",
                "ui_evidence_publications",
                "ui_pending_runs",
                "ui_project_baseline_runs",
                "ui_project_baseline_facts",
                "ui_run_baseline_process_facts",
                "ui_run_last_activity_facts",
            ] {
                assert!(
                    !details.iter().any(|line| line == &format!("SCAN {table}")
                        || line.starts_with(&format!("SCAN {table} "))),
                    "{:?}: {details:?}",
                    path.id
                );
            }
        }
    }
    eprintln!(
        "CR044_REGISTER registered={} plan_tested={}",
        REGISTER.len(),
        REGISTER.len()
    );
    Ok(())
}

// A reader may pass a Connection only into the audited closure. Local helper bodies are
// scanned in full; the two external UI helpers and the statement factory are scanned below.
// Normalise reborrows/casts before deciding whether an argument escapes the audited closure.
fn connection_expression(raw: &str) -> String {
    let deref = regex::Regex::new(r"\.\s*deref\s*\(\s*\)").unwrap();
    let cast = regex::Regex::new(r"\bas\s*&\s*(?:mut\s+)?(?:rusqlite::)?Connection\b").unwrap();
    let raw = deref.replace_all(raw, "");
    let raw = cast.replace_all(&raw, "");
    let mut value = raw.trim();
    loop {
        let previous = value;
        value = value.trim_start_matches(['&', '*']).trim_start();
        if let Some(rest) = value.strip_prefix("mut ") {
            value = rest.trim_start();
        }
        if value.starts_with('(') && value.ends_with(')') {
            let mut depth = 0;
            let wraps = value.char_indices().all(|(i, c)| {
                if c == '(' {
                    depth += 1;
                }
                if c == ')' {
                    depth -= 1;
                }
                depth != 0 || i == value.len() - 1
            });
            if wraps {
                value = value[1..value.len() - 1].trim();
            }
        }
        if value == previous {
            return value.replace("r#", "");
        }
    }
}

/// What a binding of a CR-044 route's source holds: a `&Connection`, or (ADR-044 D7 item 3, CR-053 §3.3) the route
/// handle `&dyn RouteReads`, recognised by that type name as `&Connection` is by its own.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Binding {
    Connection,
    RouteReads,
}

/// Every binding of `source` with what it holds: a parameter or a typed `let` of either type, and an untyped `let`
/// alias of a binding (the same kinds). A name bound as both kinds keeps both, and is held to what both allow.
fn bindings(
    source: &str,
) -> std::collections::BTreeMap<String, std::collections::BTreeSet<Binding>> {
    let parameters =
        regex::Regex::new(r"([A-Za-z_][A-Za-z0-9_]*)\s*:\s*&(?:mut\s+)?(?:rusqlite::)?Connection")
            .unwrap();
    let route =
        regex::Regex::new(r"([A-Za-z_][A-Za-z0-9_]*)\s*:\s*&\s*dyn\s+RouteReads\b").unwrap();
    let mut out: std::collections::BTreeMap<String, std::collections::BTreeSet<Binding>> =
        std::collections::BTreeMap::new();
    for (re, kind) in [
        (&parameters, Binding::Connection),
        (&route, Binding::RouteReads),
    ] {
        for c in re.captures_iter(source) {
            out.entry(c[1].to_owned()).or_default().insert(kind);
        }
    }
    let aliases =
        regex::Regex::new(r"\blet\s+(?:mut\s+)?([A-Za-z_][A-Za-z0-9_]*)\s*=\s*([^;]+);").unwrap();
    loop {
        let before: usize = out.values().map(std::collections::BTreeSet::len).sum();
        for c in aliases.captures_iter(source) {
            let raw = c[2].split(".unchecked_transaction(").next().unwrap();
            if c[1] != *"_"
                && let Some(kinds) = out.get(&connection_expression(raw)).cloned()
            {
                out.entry(c[1].to_owned()).or_default().extend(kinds);
            }
        }
        if out
            .values()
            .map(std::collections::BTreeSet::len)
            .sum::<usize>()
            == before
        {
            return out;
        }
    }
}

fn connection_bindings(source: &str) -> std::collections::BTreeSet<String> {
    bindings(source).into_keys().collect()
}

/// The methods a binding may call: on `&Connection` as before; on `&dyn RouteReads` its two methods. A name bound as
/// both may call what both allow.
fn allowed_methods(kinds: &std::collections::BTreeSet<Binding>) -> Vec<&'static str> {
    let of = |kind: &Binding| match kind {
        Binding::Connection => vec!["is_autocommit", "unchecked_transaction", "execute_batch"],
        Binding::RouteReads => vec!["registered", "is_autocommit"],
    };
    let mut kinds = kinds.iter();
    let mut allowed = kinds.next().map(of).unwrap_or_default();
    for kind in kinds {
        let other = of(kind);
        allowed.retain(|m| other.contains(m));
    }
    allowed
}

fn forbidden_connection_method(source: &str) -> bool {
    let connections = bindings(source);
    let deref = regex::Regex::new(r"\.\s*deref\s*\(\s*\)").unwrap();
    let source = deref.replace_all(source, "");
    let methods = regex::Regex::new(r"\.\s*([A-Za-z_][A-Za-z0-9_]*)\s*\(").unwrap();
    for c in methods.captures_iter(&source) {
        let prefix = source[..c.get(0).unwrap().start()].trim_end();
        let start = if prefix.ends_with(')') {
            let mut depth = 0;
            prefix
                .char_indices()
                .rev()
                .find_map(|(i, ch)| {
                    if ch == ')' {
                        depth += 1;
                    }
                    if ch == '(' {
                        depth -= 1;
                    }
                    (depth == 0).then_some(i)
                })
                .unwrap_or(0)
        } else {
            prefix
                .rfind(|c: char| !c.is_ascii_alphanumeric() && c != '_' && c != '#')
                .map_or(0, |i| i + 1)
        };
        let receiver = connection_expression(&prefix[start..]);
        if let Some(kinds) = connections.get(&receiver)
            && !allowed_methods(kinds).contains(&&c[1])
        {
            eprintln!("Connection method is not allowlisted: {receiver}.{}", &c[1]);
            return true;
        }
    }
    false
}

fn connection_escapes(source: &str) -> bool {
    use std::collections::BTreeSet;
    let connections = connection_bindings(source);
    let definitions = regex::Regex::new(r"\bfn\s+([A-Za-z_][A-Za-z0-9_]*)\s*[(<]").unwrap();
    let local: BTreeSet<String> = [
        source,
        include_str!("../input_page.rs"),
        include_str!("../timeline.rs"),
        include_str!("../evidence_page.rs"),
        include_str!("../ui_task.rs"),
        include_str!("../ui_projection.rs"),
        include_str!("../pages.rs"),
        include_str!("../ui/baseline.rs"),
    ]
    .into_iter()
    .flat_map(|s| {
        definitions
            .captures_iter(s.split("#[cfg(test)]").next().unwrap())
            .map(|c| c[1].to_owned())
    })
    .collect();
    let calls = regex::Regex::new(r"([A-Za-z_][A-Za-z0-9_:.]*)\s*\(").unwrap();
    for c in calls.captures_iter(source) {
        let name = &c[1];
        let begin = c.get(0).unwrap().end();
        let mut nesting = 0;
        let mut quoted = false;
        let mut escaped = false;
        let mut start = begin;
        let mut args = Vec::new();
        for (offset, ch) in source[begin..].char_indices() {
            let at = begin + offset;
            if quoted {
                if escaped {
                    escaped = false;
                } else if ch == '\\' {
                    escaped = true;
                } else if ch == '"' {
                    quoted = false;
                }
                continue;
            }
            match ch {
                '"' => quoted = true,
                '(' | '[' | '{' => nesting += 1,
                ')' if nesting == 0 => {
                    args.push(source[start..at].trim());
                    break;
                }
                ')' | ']' | '}' => nesting -= 1,
                ',' if nesting == 0 => {
                    args.push(source[start..at].trim());
                    start = at + 1;
                }
                _ => {}
            }
        }
        let passes = args
            .iter()
            .any(|a| connections.contains(&connection_expression(a)));
        if !passes {
            continue;
        }
        let allowed = matches!(
            name,
            "stmt"
                | "super::query_sql::stmt"
                | "drop"
                | "stats.registered_row"
                | "stats.registered_row_optional"
                | "stats.read_row"
                | "stats.read_row_optional"
                | "super::ui::status_counted"
                | "super::ui::serving_at"
                | "super::ui::tail_hidden_counted"
                | "super::ui_task::ui_task_in"
                | "super::ui_task::ui_task_in_counted"
                | "status_counted"
        ) || (!name.contains([':', '.']) && local.contains(name));
        if !allowed {
            eprintln!("unregistered Connection callee {name}, args={args:?}");
            return true;
        }
    }
    false
}

fn unregistered(source: &str) -> bool {
    unregistered_in("", source)
}

/// The positions in `compact` (whitespace removed) of the bodies of pages.rs's `QueryStats::read_row` and
/// `read_row_optional`, signatures included: the one place a `RouteSql` parameter is passed on, `db.registered(sql)`
/// (CR-053 §3.3 item 4, CR053-R-100's file and names). Empty for any other file.
fn route_forwarders(file: &str, compact: &str) -> Vec<std::ops::Range<usize>> {
    if file != "pages.rs" {
        return Vec::new();
    }
    let mut out = Vec::new();
    for head in ["fnread_row<", "fnread_row_optional<"] {
        for (start, _) in compact.match_indices(head) {
            let mut depth = 0usize;
            let Some(open) = compact[start..].find('{').map(|n| start + n) else {
                continue;
            };
            for (at, c) in compact[open..].char_indices() {
                match c {
                    '{' => depth += 1,
                    '}' => {
                        depth -= 1;
                        if depth == 0 {
                            out.push(start..open + at + 1);
                            break;
                        }
                    }
                    _ => {}
                }
            }
        }
    }
    out
}

/// Whether `arg` (whitespace removed) is the path of a variant of `RouteSql::ALL`, evaluated in process.
fn route_sql_path(arg: &str) -> bool {
    arg.strip_prefix("RouteSql::").is_some_and(|name| {
        read_sql::RouteSql::ALL
            .iter()
            .any(|v| format!("{v:?}") == name)
    })
}

/// The top-level comma-separated arguments of the call whose `(` ends at `open` in `text`.
fn call_arguments(text: &str, open: usize) -> Vec<String> {
    let mut args = Vec::new();
    let (mut depth, mut start) = (0usize, open);
    for (offset, c) in text[open..].char_indices() {
        let at = open + offset;
        match c {
            '(' | '[' | '{' => depth += 1,
            ')' if depth == 0 => {
                args.push(text[start..at].trim().to_owned());
                break;
            }
            ')' | ']' | '}' => depth -= 1,
            ',' if depth == 0 => {
                args.push(text[start..at].trim().to_owned());
                start = at + 1;
            }
            _ => {}
        }
    }
    args
}

/// ADR-044 D7 item 3 (CR-053 §3.3, S1): what a CR-044 route of getRun's chain may do with the route handle.
/// `x.registered(arg)`: `x` a `&dyn RouteReads` binding and `arg` the path of a variant of `RouteSql::ALL` (the
/// forwarders of `route_forwarders` pass their `sql`); `stats.read_row*(db, arg, ..)`: `arg` such a path; a parameter
/// of type `RouteSql` only in those forwarders; no `ReadSql`, `Reads` or `GetRunTx` identifier and no `.statement(`
/// in the code (whole identifiers, so `RouteReads` is not `Reads`: CR053-R-103). By name: a renamed `Reads` is not in
/// its claim, the handle's type keeps that property (ADR-044 §13 item 6).
fn route_problems(file: &str, source: &str) -> Vec<String> {
    let code = call_chain::code_only(source);
    let compact: String = code.chars().filter(|c| !c.is_whitespace()).collect();
    let forwarders = route_forwarders(file, &compact);
    let forwarded = |at: usize| forwarders.iter().any(|r| r.contains(&at));
    let route_bindings: Vec<String> = bindings(&code)
        .into_iter()
        .filter(|(_, kinds)| kinds.contains(&Binding::RouteReads))
        .map(|(name, _)| name)
        .collect();
    let mut out = Vec::new();
    let tokens = regex::Regex::new(r"\b(ReadSql|Reads|GetRunTx)\b").unwrap();
    for found in tokens.find_iter(&code) {
        out.push(format!("`{}` in a CR-044 route's code", found.as_str()));
    }
    if compact.contains(".statement(") {
        out.push("`.statement(` in a CR-044 route's code".to_owned());
    }
    for (at, _) in compact.match_indices(".registered(") {
        let receiver = compact[..at]
            .rsplit(|c: char| !c.is_ascii_alphanumeric() && c != '_')
            .next()
            .unwrap_or("");
        if !route_bindings.iter().any(|b| b == receiver) {
            out.push(format!("`{receiver}.registered(` on no route handle"));
        }
        let args = call_arguments(&compact, at + ".registered(".len());
        let arg = args.first().map(String::as_str).unwrap_or("");
        if !(route_sql_path(arg) || (arg == "sql" && forwarded(at))) {
            out.push(format!("`.registered({arg})`: not a RouteSql::<variant>"));
        }
    }
    for method in [".read_row(", ".read_row_optional("] {
        for (at, _) in compact.match_indices(method) {
            let args = call_arguments(&compact, at + method.len());
            let arg = args.get(1).map(String::as_str).unwrap_or("");
            if !route_sql_path(arg) {
                out.push(format!(
                    "`{method}`: argument `{arg}` is not a RouteSql::<variant>"
                ));
            }
        }
    }
    let typed =
        regex::Regex::new(r"[A-Za-z_][A-Za-z0-9_]*:(?:[A-Za-z_][A-Za-z0-9_]*::)*RouteSql[,)]")
            .unwrap();
    for found in typed.find_iter(&compact) {
        if !forwarded(found.start()) {
            out.push(format!(
                "a `RouteSql` parameter `{}` outside pages.rs's read_row*",
                found.as_str()
            ));
        }
    }
    out
}

/// A registered statement of the route handle, chained or bound: `b.registered(arg)?` with `b` a route binding and
/// `arg` a `RouteSql::<variant>` path (or, in a forwarder, its `sql`).
fn registered_statement(value: &str, route_bindings: &[String], forwarded: bool) -> bool {
    route_bindings.iter().any(|b| {
        value
            .strip_prefix(&format!("{b}.registered("))
            .and_then(|rest| rest.split_once(")?"))
            .is_some_and(|(arg, _)| route_sql_path(arg) || (forwarded && arg == "sql"))
    })
}

fn unregistered_in(file: &str, source: &str) -> bool {
    legacy_unregistered_in(file, source) || additional_connection_escape(source)
}

/// Pure addition beside main's unmodified `legacy_unregistered_in` (DC-LOW20-GUARD r3,
/// LOW20-R-202, LOW20-R-303, LOW20-R-500). Never narrows or post-processes any finding of main's.
/// Tracks:
/// - `&'a (mut)? (rusqlite::)?Connection`, `&'a dyn RouteReads`, local `type` aliases of them,
///   and raw identifiers (`r#match`),
/// - alias propagation through `let` patterns, declare-then-assign (`c = conn`), `if let` /
///   `while let` (including block RHS `{ (conn, ok) }`), `match` (including block scrutinee
///   `match { conn }`), `for pat in expr`, and closure combinators / immediately-invoked closures,
/// - escapes via forbidden methods, external callees, or local helpers whose parameters are generic
///   (`fn pick<T>(x: T) -> T`) or whose return type can carry a connection/type alias.
fn additional_connection_escape(source: &str) -> bool {
    use std::collections::BTreeSet;

    #[derive(Clone, Debug, PartialEq, Eq)]
    enum T {
        Word(String),
        Lifetime(String),
        Punct(char),
    }

    let is_id = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
    let code = call_chain::code_only(source);
    let bytes = code.as_bytes();
    let mut toks: Vec<T> = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        let c = bytes[i];
        if c.is_ascii_whitespace() {
            i += 1;
        } else if c == b'r'
            && bytes.get(i + 1) == Some(&b'#')
            && bytes.get(i + 2).is_some_and(|b| is_id(*b))
        {
            let mut k = i + 2;
            while k < bytes.len() && is_id(bytes[k]) {
                k += 1;
            }
            toks.push(T::Word(code[i + 2..k].to_owned()));
            i = k;
        } else if c == b'\''
            && bytes.get(i + 1).is_some_and(|b| is_id(*b))
            && bytes.get(i + 2) != Some(&b'\'')
        {
            let mut k = i + 1;
            while k < bytes.len() && is_id(bytes[k]) {
                k += 1;
            }
            if bytes.get(k) != Some(&b'\'') {
                toks.push(T::Lifetime(code[i..k].to_owned()));
                i = k;
            } else {
                i = k + 1;
            }
        } else if is_id(c) {
            let mut k = i;
            while k < bytes.len() && is_id(bytes[k]) {
                k += 1;
            }
            toks.push(T::Word(code[i..k].to_owned()));
            i = k;
        } else {
            toks.push(T::Punct(c as char));
            i += 1;
        }
    }

    let group_end = |open: usize| -> Option<usize> {
        let (o, cl) = match toks.get(open) {
            Some(T::Punct('(')) => ('(', ')'),
            Some(T::Punct('[')) => ('[', ']'),
            Some(T::Punct('{')) => ('{', '}'),
            Some(T::Punct('<')) => ('<', '>'),
            _ => return None,
        };
        let mut depth = 0usize;
        for (j, tok) in toks.iter().enumerate().skip(open) {
            if *tok == T::Punct(o) {
                depth += 1;
            } else if *tok == T::Punct(cl) {
                depth -= 1;
                if depth == 0 {
                    return Some(j);
                }
            }
        }
        None
    };

    // Find local type aliases mentioning Connection or RouteReads (e.g. `type Db<'a> = &'a Connection;`).
    let mut type_aliases: BTreeSet<String> = BTreeSet::new();
    for (idx, tok) in toks.iter().enumerate() {
        if *tok != T::Word("type".into()) {
            continue;
        }
        let Some(T::Word(name)) = toks.get(idx + 1) else {
            continue;
        };
        let semi = (idx + 2..toks.len())
            .find(|&j| toks[j] == T::Punct(';'))
            .unwrap_or(toks.len());
        if toks[idx + 2..semi]
            .iter()
            .any(|t| matches!(t, T::Word(w) if w == "Connection" || w == "RouteReads"))
        {
            type_aliases.insert(name.clone());
        }
    }

    // Check if a type slice starting at `start` is `&'a? (mut)? (rusqlite::)?Connection`,
    // `&'a? dyn RouteReads`, or one of `type_aliases`.
    let is_conn_type = |slice: &[T]| -> bool {
        let mut k = 0;
        if slice.get(k) == Some(&T::Punct('&')) {
            k += 1;
            if matches!(slice.get(k), Some(T::Lifetime(_))) {
                k += 1;
            }
            if slice.get(k) == Some(&T::Word("mut".into())) {
                k += 1;
            }
        }
        if slice.get(k) == Some(&T::Word("dyn".into())) {
            k += 1;
        }
        while slice.get(k + 1) == Some(&T::Punct(':')) && slice.get(k + 2) == Some(&T::Punct(':')) {
            k += 3;
        }
        matches!(
            slice.get(k),
            Some(T::Word(w)) if w == "Connection" || w == "RouteReads" || type_aliases.contains(w)
        )
    };

    // Inspect local `fn` declarations in `source`: record safe local callees (those that do NOT
    // have a generic type parameter in their signature and do NOT return Connection/RouteReads/alias).
    let mut unsafe_local_fns: BTreeSet<String> = BTreeSet::new();
    let mut local_fns: BTreeSet<String> = BTreeSet::new();
    for (idx, tok) in toks.iter().enumerate() {
        if *tok != T::Word("fn".into()) {
            continue;
        }
        let Some(T::Word(name)) = toks.get(idx + 1) else {
            continue;
        };
        local_fns.insert(name.clone());
        let mut cursor = idx + 2;
        let mut type_params: BTreeSet<String> = BTreeSet::new();
        if toks.get(cursor) == Some(&T::Punct('<'))
            && let Some(end) = group_end(cursor)
        {
            let mut j = cursor + 1;
            while j < end {
                if let T::Word(w) = &toks[j]
                    && (j == cursor + 1 || toks[j - 1] == T::Punct(','))
                    && w != "const"
                {
                    type_params.insert(w.clone());
                }
                j += 1;
            }
            cursor = end + 1;
        }
        let Some(params_end) = (toks.get(cursor) == Some(&T::Punct('(')))
            .then(|| group_end(cursor))
            .flatten()
        else {
            continue;
        };
        let body_start = (params_end + 1..toks.len())
            .find(|&j| matches!(toks[j], T::Punct('{') | T::Punct(';')))
            .unwrap_or(toks.len());
        let ret_slice = &toks[params_end + 1..body_start];
        let returns_conn = ret_slice.iter().any(|t| {
            matches!(t, T::Word(w) if w == "Connection"
                || w == "RouteReads"
                || type_aliases.contains(w)
                || type_params.contains(w))
        });
        let param_slice = &toks[cursor + 1..params_end];
        let has_generic_param = !type_params.is_empty()
            && param_slice
                .iter()
                .any(|t| matches!(t, T::Word(w) if type_params.contains(w)));
        if returns_conn || has_generic_param {
            unsafe_local_fns.insert(name.clone());
        }
    }

    // Local functions from the scanned route files (mirrors legacy `connection_escapes`), minus
    // any unsafe generic/connection-returning local functions in `source`.
    let definitions = regex::Regex::new(r"\bfn\s+([A-Za-z_][A-Za-z0-9_]*)\s*[(<]").unwrap();
    let mut safe_local: BTreeSet<String> = [
        include_str!("../input_page.rs"),
        include_str!("../timeline.rs"),
        include_str!("../evidence_page.rs"),
        include_str!("../ui_task.rs"),
        include_str!("../ui_projection.rs"),
        include_str!("../pages.rs"),
        include_str!("../ui/baseline.rs"),
    ]
    .into_iter()
    .flat_map(|s| {
        definitions
            .captures_iter(s.split("#[cfg(test)]").next().unwrap())
            .map(|c| c[1].to_owned())
    })
    .collect();
    for f in &local_fns {
        if !unsafe_local_fns.contains(f) {
            safe_local.insert(f.clone());
        }
    }

    // Helper: extract bound identifiers from a pattern slice.
    let extract_pat_idents = |pat: &[T], out: &mut BTreeSet<String>| {
        for (j, tok) in pat.iter().enumerate() {
            let T::Word(w) = tok else {
                continue;
            };
            if matches!(
                w.as_str(),
                "_" | "mut" | "ref" | "true" | "false" | "Some" | "None" | "Ok" | "Err"
            ) {
                continue;
            }
            if w.chars().next().is_some_and(|c| c.is_ascii_digit()) {
                continue;
            }
            // Skip path segments (`Foo::Bar`) and struct field labels (`field: pat`).
            if matches!(pat.get(j + 1), Some(T::Punct(':'))) {
                continue;
            }
            if j > 0 && pat[j - 1] == T::Punct(':') {
                continue;
            }
            // Skip tuple-struct/variant constructors like `MyStruct(c)`.
            if matches!(pat.get(j + 1), Some(T::Punct('(' | '{'))) {
                continue;
            }
            out.insert(w.clone());
        }
    };

    let mentions_any = |slice: &[T], set: &BTreeSet<String>| -> bool {
        slice
            .iter()
            .any(|t| matches!(t, T::Word(w) if set.contains(w)))
    };

    // Helper: scan an expression after `=` / `match` / `in` up to the `{` opening the body.
    // A `{...}` group immediately at the start of the expression (e.g. `= { (conn, ok) } { ... }`
    // or `match { conn } { ... }`) is consumed as part of the expression.
    let expr_end_before_body = |start: usize| -> usize {
        let mut j = start;
        let mut expect_expr = true;
        while j < toks.len() {
            match &toks[j] {
                T::Punct('{') if expect_expr => {
                    if let Some(end) = group_end(j) {
                        j = end + 1;
                        expect_expr = false;
                        continue;
                    }
                    break;
                }
                T::Punct('{') => break,
                T::Punct('(' | '[') => {
                    if let Some(end) = group_end(j) {
                        j = end + 1;
                        expect_expr = false;
                        continue;
                    }
                    break;
                }
                T::Punct(';') => break,
                T::Punct('=' | '&' | '|' | ',' | '+' | '-' | '*' | '/' | '!' | '<' | '>') => {
                    expect_expr = true;
                    j += 1;
                }
                _ => {
                    expect_expr = false;
                    j += 1;
                }
            }
        }
        j
    };

    // 1. Seed connection bindings from typed parameters / `let x: <conn_type>`.
    let mut conns: BTreeSet<String> = BTreeSet::new();
    for idx in 0..toks.len() {
        if let T::Word(name) = &toks[idx]
            && toks.get(idx + 1) == Some(&T::Punct(':'))
            && toks.get(idx + 2) != Some(&T::Punct(':'))
            && (idx == 0 || toks[idx - 1] != T::Punct(':'))
            && name != "_"
        {
            let ty_end = (idx + 2..toks.len())
                .find(|&j| matches!(toks[j], T::Punct(',' | ')' | '=' | ';')))
                .unwrap_or(toks.len());
            if is_conn_type(&toks[idx + 2..ty_end]) {
                conns.insert(name.clone());
            }
        }
    }
    if conns.is_empty() {
        return false;
    }

    // 2. Fixed-point propagation of connection bindings across all alias forms.
    const CLOSURE_COMBINATORS: &[&str] = &[
        "for_each",
        "try_for_each",
        "map",
        "and_then",
        "inspect",
        "filter",
        "filter_map",
        "flat_map",
        "fold",
        "try_fold",
        "any",
        "all",
    ];
    // Calls that take a connection and give none back: a statement's, a row's or a local helper's result.
    let gives_no_connection = |f: &str| -> bool {
        matches!(
            f,
            "stmt"
                | "registered"
                | "read_row"
                | "read_row_optional"
                | "registered_row"
                | "registered_row_optional"
                | "query_row"
                | "query_map"
                | "query"
                | "query_and_then"
                | "query_row_and_then"
                | "status_counted"
                | "serving_at"
                | "tail_hidden_counted"
                | "ui_task_in"
                | "ui_task_in_counted"
        ) || (safe_local.contains(f) && !unsafe_local_fns.contains(f))
    };
    let is_query_producer = |slice: &[T]| -> bool {
        slice.windows(2).any(|w| {
            matches!(
                (&w[0], &w[1]),
                (T::Word(f), T::Punct('('))
                    if gives_no_connection(f)
            )
        })
    };
    // PK3A-R-101: does `value` name a connection beside those calls? Each call is reduced to its name: it takes its
    // argument group and, as a method, its receiver (`db.registered(..)`), and nothing else, so in
    // `(conn, ready(conn))` the first `conn` stays.
    let beside_those_calls = |value: &[T], conns: &BTreeSet<String>| -> bool {
        let mut rest: Vec<&T> = Vec::new();
        let mut toks = value.iter().peekable();
        while let Some(tok) = toks.next() {
            if matches!(tok, T::Word(f) if gives_no_connection(f))
                && toks.peek() == Some(&&T::Punct('('))
            {
                while let [.., T::Word(_), T::Punct('.')] = rest[..] {
                    rest.truncate(rest.len() - 2);
                }
                let mut depth = 0usize;
                for inner in toks.by_ref() {
                    match inner {
                        T::Punct('(') => depth += 1,
                        T::Punct(')') => depth -= 1,
                        _ => {}
                    }
                    if depth == 0 {
                        break;
                    }
                }
            }
            rest.push(tok);
        }
        rest.iter()
            .any(|t| matches!(t, T::Word(w) if conns.contains(w)))
    };
    // A scanned `slice` carries a connection when it names one and holds none of those calls, or when its `value` (the
    // part of it that is the bound value itself) names one beside them.
    let carries_connection = |slice: &[T], value: &[T], conns: &BTreeSet<String>| -> bool {
        mentions_any(slice, conns)
            && (!is_query_producer(slice) || beside_those_calls(value, conns))
    };

    loop {
        let before = conns.len();
        let mut idx = 0;
        while idx < toks.len() {
            match &toks[idx] {
                // `if let <pat> = <rhs> {` and `while let <pat> = <rhs> {`
                T::Word(w)
                    if (w == "if" || w == "while")
                        && toks.get(idx + 1) == Some(&T::Word("let".into())) =>
                {
                    if let Some(eq) = (idx + 2..toks.len()).find(|&j| toks[j] == T::Punct('=')) {
                        let rhs_end = expr_end_before_body(eq + 1);
                        let rhs = &toks[eq + 1..rhs_end];
                        if carries_connection(rhs, rhs, &conns) {
                            extract_pat_idents(&toks[idx + 2..eq], &mut conns);
                        }
                    }
                    idx += 2;
                    continue;
                }
                // `let <pat> [: <ty>] = <rhs>;`
                T::Word(w) if w == "let" => {
                    let mut depth = 0usize;
                    let mut eq = None;
                    let mut semi = toks.len();
                    for j in idx + 1..toks.len() {
                        match toks[j] {
                            T::Punct('(' | '[' | '{') => depth += 1,
                            T::Punct(')' | ']' | '}') => depth = depth.saturating_sub(1),
                            T::Punct('=')
                                if depth == 0
                                    && eq.is_none()
                                    && toks.get(j + 1) != Some(&T::Punct('=')) =>
                            {
                                eq = Some(j);
                            }
                            T::Punct(';') if depth == 0 => {
                                semi = j;
                                break;
                            }
                            _ => {}
                        }
                    }
                    if let Some(eq) = eq {
                        let rhs = &toks[eq + 1..semi];
                        let pat_end = (idx + 1..eq)
                            .find(|&j| {
                                toks[j] == T::Punct(':') && toks.get(j + 1) != Some(&T::Punct(':'))
                            })
                            .unwrap_or(eq);
                        // In a condition (`.. && let <pat> = <value> {`) the value ends before the body.
                        let value_end = if idx > 0 && toks[idx - 1] == T::Punct('&') {
                            expr_end_before_body(eq + 1)
                        } else {
                            semi
                        };
                        // Not a variable bound to a helper's result (`let active = status_counted(conn, stats)?;`).
                        if carries_connection(rhs, &toks[eq + 1..value_end], &conns) {
                            extract_pat_idents(&toks[idx + 1..pat_end], &mut conns);
                        }
                    }
                }
                // `match <scrutinee> { <pat> => ... }`
                T::Word(w) if w == "match" => {
                    let body_open = expr_end_before_body(idx + 1);
                    let scrutinee = &toks[idx + 1..body_open];
                    if carries_connection(scrutinee, scrutinee, &conns)
                        && toks.get(body_open) == Some(&T::Punct('{'))
                        && let Some(body_close) = group_end(body_open)
                    {
                        let mut arm_start = body_open + 1;
                        let mut j = body_open + 1;
                        while j < body_close {
                            if matches!(toks[j], T::Punct('(' | '[' | '{'))
                                && let Some(end) = group_end(j)
                            {
                                j = end + 1;
                                continue;
                            }
                            if toks[j] == T::Punct('=') && toks.get(j + 1) == Some(&T::Punct('>')) {
                                let pat_end = (arm_start..j)
                                    .find(|&p| toks[p] == T::Word("if".into()))
                                    .unwrap_or(j);
                                extract_pat_idents(&toks[arm_start..pat_end], &mut conns);
                                // Advance past the arm's RHS expression.
                                let mut k = j + 2;
                                while k < body_close {
                                    if matches!(toks[k], T::Punct('(' | '[' | '{'))
                                        && let Some(end) = group_end(k)
                                    {
                                        let is_brace = toks[k] == T::Punct('{');
                                        k = end + 1;
                                        if is_brace {
                                            if toks.get(k) == Some(&T::Punct(',')) {
                                                k += 1;
                                            }
                                            break;
                                        }
                                        continue;
                                    }
                                    if toks[k] == T::Punct(',') {
                                        k += 1;
                                        break;
                                    }
                                    k += 1;
                                }
                                arm_start = k;
                                j = k;
                                continue;
                            }
                            j += 1;
                        }
                    }
                }
                // `for <pat> in <iter> {`
                T::Word(w) if w == "for" => {
                    if let Some(in_at) = (idx + 1..toks.len())
                        .find(|&j| toks[j] == T::Word("in".into()) || toks[j] == T::Punct('{'))
                        && toks[in_at] == T::Word("in".into())
                    {
                        let iter_end = expr_end_before_body(in_at + 1);
                        let iter_expr = &toks[in_at + 1..iter_end];
                        if carries_connection(iter_expr, iter_expr, &conns) {
                            extract_pat_idents(&toks[idx + 1..in_at], &mut conns);
                        }
                    }
                }
                // Declare-then-assign: `<ident> = <rhs>;`
                T::Word(lhs)
                    if toks.get(idx + 1) == Some(&T::Punct('='))
                        && toks.get(idx + 2) != Some(&T::Punct('='))
                        && toks.get(idx + 2) != Some(&T::Punct('>'))
                        && (idx == 0
                            || !matches!(
                                toks[idx - 1],
                                T::Word(ref p) if p == "let" || p == "const" || p == "static" || p == "type"
                            ))
                        && (idx == 0 || !matches!(toks[idx - 1], T::Punct('.' | ':'))) =>
                {
                    let mut depth = 0usize;
                    let mut semi = toks.len();
                    // The value itself ends with the group it stands in (`#[serde(rename = ..)]`, a block's tail).
                    let mut value_end = None;
                    for (j, tok) in toks.iter().enumerate().skip(idx + 2) {
                        match tok {
                            T::Punct('(' | '[' | '{') => depth += 1,
                            T::Punct(')' | ']' | '}') if depth == 0 => {
                                value_end.get_or_insert(j);
                            }
                            T::Punct(')' | ']' | '}') => depth -= 1,
                            T::Punct(';') if depth == 0 => {
                                semi = j;
                                break;
                            }
                            _ => {}
                        }
                    }
                    let rhs = &toks[idx + 2..semi];
                    let value = &toks[idx + 2..value_end.unwrap_or(semi)];
                    if carries_connection(rhs, value, &conns) {
                        conns.insert(lhs.clone());
                    }
                }
                // Closure combinator: `<expr>.for_each(|c| ...)` / `.map(|c| ...)` on a conn receiver.
                T::Punct('.') => {
                    if let Some(T::Word(method)) = toks.get(idx + 1)
                        && CLOSURE_COMBINATORS.contains(&method.as_str())
                        && toks.get(idx + 2) == Some(&T::Punct('('))
                        && let Some(call_end) = group_end(idx + 2)
                    {
                        // Walk backwards to the start of the receiver chain.
                        let mut recv_start = idx;
                        let mut depth = 0usize;
                        while recv_start > 0 {
                            let prev = &toks[recv_start - 1];
                            match prev {
                                T::Punct(')' | ']' | '}') => depth += 1,
                                T::Punct('(' | '[' | '{') => {
                                    if depth == 0 {
                                        break;
                                    }
                                    depth -= 1;
                                }
                                T::Punct(';' | '=' | ',') if depth == 0 => break,
                                T::Word(w)
                                    if depth == 0
                                        && matches!(w.as_str(), "let" | "return" | "in") =>
                                {
                                    break;
                                }
                                _ => {}
                            }
                            recv_start -= 1;
                        }
                        let recv = &toks[recv_start..idx];
                        if carries_connection(recv, recv, &conns) {
                            // Find `|<params>|` inside the combinator's argument list.
                            if let Some(bar1) =
                                (idx + 3..call_end).find(|&j| toks[j] == T::Punct('|'))
                                && let Some(bar2) =
                                    (bar1 + 1..call_end).find(|&j| toks[j] == T::Punct('|'))
                            {
                                extract_pat_idents(&toks[bar1 + 1..bar2], &mut conns);
                            }
                        }
                    }
                }
                _ => {}
            }
            idx += 1;
        }
        if conns.len() == before {
            break;
        }
    }

    // 3. Check for forbidden methods or disallowed callees on every binding in `conns`.
    let allowed_method = |m: &str| {
        matches!(
            m,
            "is_autocommit" | "unchecked_transaction" | "execute_batch" | "registered" | "deref"
        )
    };
    let allowed_callee = |name: &str| -> bool {
        matches!(
            name,
            "stmt"
                | "super::query_sql::stmt"
                | "drop"
                | "stats.registered_row"
                | "stats.registered_row_optional"
                | "stats.read_row"
                | "stats.read_row_optional"
                | "super::ui::status_counted"
                | "super::ui::serving_at"
                | "super::ui::tail_hidden_counted"
                | "super::ui_task::ui_task_in"
                | "super::ui_task::ui_task_in_counted"
                | "status_counted"
        ) || (!name.contains([':', '.']) && safe_local.contains(name))
    };

    for idx in 0..toks.len() {
        // Method call `<conn>.<method>(`
        if let T::Word(recv) = &toks[idx]
            && conns.contains(recv)
            && toks.get(idx + 1) == Some(&T::Punct('.'))
            && let Some(T::Word(method)) = toks.get(idx + 2)
            && toks.get(idx + 3) == Some(&T::Punct('('))
            && !allowed_method(method)
        {
            eprintln!("additional_connection_escape: forbidden method {recv}.{method}");
            return true;
        }
        // Function or path call `<callee>(<args>)`
        if toks[idx] == T::Punct('(')
            && idx > 0
            && matches!(toks[idx - 1], T::Word(_))
            && let Some(close) = group_end(idx)
        {
            // Collect qualified callee path backwards (including `::` and `.`).
            let mut start = idx - 1;
            while start >= 2 {
                if toks[start - 1] == T::Punct('.') && matches!(toks[start - 2], T::Word(_)) {
                    start -= 2;
                } else if start >= 3
                    && toks[start - 1] == T::Punct(':')
                    && toks[start - 2] == T::Punct(':')
                    && matches!(toks[start - 3], T::Word(_))
                {
                    start -= 3;
                } else {
                    break;
                }
            }
            // Skip `fn name(` declarations and struct/method definitions.
            if start > 0 && toks[start - 1] == T::Word("fn".into()) {
                continue;
            }
            let callee: String = toks[start..idx]
                .iter()
                .map(|t| match t {
                    T::Word(w) => w.as_str(),
                    T::Punct(':') => ":",
                    T::Punct('.') => ".",
                    _ => "",
                })
                .collect();
            if callee.is_empty() || matches!(callee.as_str(), "if" | "while" | "match" | "return") {
                continue;
            }
            // Check whether any top-level argument passes a conn binding directly or via an
            // unsafe/generic wrapper call.
            let args = &toks[idx + 1..close];
            if !mentions_any(args, &conns) {
                continue;
            }
            // Split top-level args at depth-0 commas.
            let mut arg_start = 0usize;
            let mut depth = 0usize;
            let mut passes_conn = false;
            for (k, tok) in args.iter().enumerate() {
                match tok {
                    T::Punct('(' | '[' | '{') => depth += 1,
                    T::Punct(')' | ']' | '}') => depth = depth.saturating_sub(1),
                    T::Punct(',') if depth == 0 => {
                        let a = &args[arg_start..k];
                        if carries_connection(a, a, &conns) {
                            passes_conn = true;
                        }
                        arg_start = k + 1;
                    }
                    _ => {}
                }
            }
            if arg_start < args.len() {
                let a = &args[arg_start..];
                if carries_connection(a, a, &conns) {
                    passes_conn = true;
                }
            }
            if passes_conn && !allowed_callee(&callee) {
                // Skip method calls like `conn.is_autocommit()` (their receiver is the conn, not arg)
                // and skip `Some(conn)` / `Ok(conn)` when they are only matched into a binding
                // (Wait: `Some(conn)` IS already flagged by legacy `connection_escapes` too!).
                // Skip `assert!` / `debug_assert!` macros (followed by `!`, which won't reach here
                // because `toks[idx - 1]` would be `Punct('!')`).
                eprintln!("additional_connection_escape: disallowed callee {callee}");
                return true;
            }
        }
    }
    false
}

fn legacy_unregistered_in(file: &str, source: &str) -> bool {
    if forbidden_connection_method(source) || connection_escapes(source) {
        return true;
    }
    let problems = route_problems(file, source);
    if !problems.is_empty() {
        eprintln!("CR-044 route handle: {problems:?}");
        return true;
    }
    let compact: String = source
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect::<String>()
        .replace("r#", "");
    let route_bindings: Vec<String> = bindings(source)
        .into_iter()
        .filter(|(_, kinds)| kinds.contains(&Binding::RouteReads))
        .map(|(name, _)| name)
        .collect();
    let forwarders = route_forwarders(file, &compact);
    for tail in compact.split(".execute_batch(").skip(1) {
        if !["\"BEGIN\")", "\"COMMIT\")", "\"ROLLBACK\")"]
            .iter()
            .any(|allowed| tail.starts_with(allowed))
        {
            return true;
        }
    }
    for method in [
        "execute",
        "query_row",
        "query_map",
        "query",
        "query_and_then",
        "query_row_and_then",
    ] {
        for (at, _) in compact.match_indices(&format!(".{method}(")) {
            let before = &compact[..at];
            let receiver = before
                .rsplit(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                .next()
                .unwrap_or("");
            if !matches!(receiver, "stmt" | "statement") {
                // Direct registered factory chains are also valid (stmt(conn, id)?.query_row).
                let direct = before.rsplit_once("stmt(").is_some_and(|(_, args)| {
                    args.ends_with(")?") && !args.contains([';', '{', '}'])
                });
                if direct {
                    continue;
                }
                // ADR-044 D7 item 3: the route handle's registered statement, chained directly.
                let chained = before.ends_with(")?")
                    && route_bindings.iter().any(|b| {
                        before
                            .rfind(&format!("{b}.registered("))
                            .is_some_and(|from| {
                                let boundary = before[..from]
                                    .chars()
                                    .last()
                                    .is_none_or(|c| !c.is_ascii_alphanumeric() && c != '_');
                                boundary
                                    && registered_statement(
                                        &before[from..],
                                        &route_bindings,
                                        forwarders.iter().any(|r| r.contains(&at)),
                                    )
                                    && before[from..].matches(")?").count() == 1
                            })
                    });
                if chained {
                    continue;
                }
                return true;
            }
            let binding = format!("letmut{receiver}=");
            let Some(value) = before
                .rsplit(&binding)
                .next()
                .filter(|_| before.contains(&binding))
            else {
                return true;
            };
            if !(value.starts_with("stmt(")
                || value.starts_with("super::query_sql::stmt(")
                || registered_statement(
                    value,
                    &route_bindings,
                    forwarders.iter().any(|r| r.contains(&at)),
                ))
            {
                return true;
            }
        }
    }
    [
        "query_one",
        "prepare_with_flags",
        "pragma",
        "pragma_query",
        "pragma_query_value",
        "pragma_update",
    ]
    .iter()
    .any(|method| {
        compact.contains(&format!(".{method}(")) || compact.contains(&format!("::{method}("))
    }) || compact.contains(".prepare(")
        || compact.contains(".prepare_cached(")
        || compact.contains(".query_row(\"")
        || compact.contains(".query_row(r#\"")
        || compact.contains(".query_row(conn,\"")
        || compact.contains(".query_row_optional(conn,")
        || compact.contains(".query_row(conn,")
        || compact.contains("conn.query_row(")
        || compact.contains("tx.query_row(")
        || compact.contains("Connection::query_row(")
        || compact.contains("::prepare(")
        || compact.contains("::prepare_cached(")
}

#[test]
fn timeline_input_and_registered_helpers_have_no_inline_query_preparation() {
    let input = include_str!("../input_page.rs")
        .split("#[cfg(test)]")
        .next()
        .expect("production source");
    assert!(!unregistered(input));
    let timeline = include_str!("../timeline.rs")
        .split("#[cfg(test)]")
        .next()
        .expect("production source");
    assert!(!unregistered(timeline));
    let ui = include_str!("../ui.rs");
    // CR-053 §3.3 item 5: the slices start at their `fn`.
    let status = ui[ui.find("fn status(").expect("status")..]
        .split("pub(super) fn backfill")
        .next()
        .expect("end status");
    let tail = &ui[ui.find("fn tail_hidden_counted").expect("tail")..];
    assert!(!unregistered(status));
    assert!(!unregistered(tail));
    for bypass in [
        "renamed_connection.query_row(dynamic_sql, [], f)",
        "let mut statement = connection; statement.query_row(sql, [], f)",
        "fn bypass(stmt: &Connection) { stmt.query_row(sql, [], f) }",
        "connection.query_row_and_then(sql, [], f)",
        "conn.query_row(dynamic_sql, [], f)",
        "stats.query_row_optional(conn, sql, [], f)",
        "Connection::prepare(conn, sql)",
        "Connection::prepare_cached(conn, sql)",
        "r#conn.query_row(sql, [], f)",
        "conn.prepare (sql)",
        "conn.prepare_cached(\"SELECT 1\")",
        "conn.query_row(\"SELECT 1\", [], f)",
        "stats.query_row(conn, \"SELECT 1\", [], f)",
    ] {
        assert!(unregistered(bypass), "guard missed {bypass}");
    }
}

/// Retain the individually named helper guards as well as the complete transitive guard below.
#[test]
fn registered_reader_helpers_have_no_inline_query_preparation() {
    let functions = [
        (
            include_str!("../evidence_page.rs"),
            "reconstruct_candidate_state_at_h",
        ),
        (include_str!("../input_page.rs"), "query_in_tx"),
        (include_str!("../evidence_page.rs"), "query_in_tx"),
        (include_str!("../evidence_page.rs"), "fetch_acceptance_rows"),
        (
            include_str!("../evidence_page.rs"),
            "evidence_visibility_at_h",
        ),
        (
            include_str!("../evidence_page.rs"),
            "lookup_candidate_frozen_seq",
        ),
        (include_str!("../evidence_page.rs"), "run_spec_at_h"),
        (
            include_str!("../evidence_page.rs"),
            "current_candidate_at_h",
        ),
        (include_str!("../ui_task.rs"), "task_phase"),
        (include_str!("../ui_task.rs"), "task_phase_counted"),
    ];
    for (source, name) in functions {
        let signature = format!("\nfn {name}(");
        // CR-053 §3.3 item 5: the slice starts at its `fn`.
        let body = source[source.find(&signature).expect("named helper") + 1..]
            .split("\nfn ")
            .next()
            .expect("helper end");
        assert!(!unregistered(body), "{name}: use registered stmt()");
    }
}

#[test]
fn registered_statements_cache_compilation_and_count_each_execution() -> R {
    let conn = Connection::open_in_memory()?;
    crate::persistence::migrate(&conn, crate::persistence::MIGRATIONS)?;
    let mut cold = crate::persistence::pages::QueryStats::default();
    let value: i64 = cold.registered_row(&conn, StmtId::Watermark, [], |r| r.get(0))?;
    assert_eq!(value, 0);
    assert_eq!(cold.statements, 1);
    assert_eq!(cold.compiled_statements, 1);
    let mut warm = crate::persistence::pages::QueryStats::default();
    for _ in 0..500 {
        let _: i64 = warm.registered_row(&conn, StmtId::Watermark, [], |r| r.get(0))?;
    }
    assert_eq!(warm.statements, 500);
    assert_eq!(
        warm.compiled_statements, 0,
        "500 executions reuse the cached VM"
    );
    assert!(warm.vm_steps >= 500 * cold.vm_steps);
    Ok(())
}

#[test]
fn s5_fix3_cached_statement_work_excludes_prior_unmeasured_helpers() -> R {
    let mut measurements = Vec::new();
    for unmeasured in [false, true] {
        let conn = Connection::open_in_memory()?;
        crate::persistence::migrate(&conn, crate::persistence::MIGRATIONS)?;
        if unmeasured {
            for _ in 0..20 {
                assert!(!crate::persistence::ui::tail_hidden(&conn, "r", 0)?);
            }
        }
        let mut stats = crate::persistence::pages::QueryStats::default();
        let value: Option<i64> = stats.registered_row_optional(
            &conn,
            StmtId::TailKind,
            params!["r", "run.incomplete", 0, 1],
            |r| r.get(0),
        )?;
        assert_eq!(value, None);
        measurements.push(stats);
    }
    assert_eq!(measurements[1].statements, 1);
    assert_eq!(
        measurements[1].vm_steps, measurements[0].vm_steps,
        "only this execution belongs to the page: {measurements:?}"
    );
    assert!(
        measurements[1].compiled_statements <= measurements[0].compiled_statements,
        "old automatic recompilations do not belong to this page: {measurements:?}"
    );
    Ok(())
}

/// SQL contract components only. The Host/reducer must still check affected rows and own rollback.
#[test]
fn cr044_303_402_generation_cas_preserves_raw_checkpoint_and_atomic_activation() -> R {
    let conn = Connection::open_in_memory()?;
    crate::persistence::migrate(&conn, crate::persistence::MIGRATIONS)?;
    conn.execute_batch("INSERT INTO projects VALUES('p','/repo',0,'now');
        INSERT INTO runs(run_id,project_id,state,mode,created_at) VALUES('r','p','RUNNING','BUILD','now');
        INSERT INTO events(project_id,event_id,run_id,kind,payload_json,created_at) VALUES('p','e','r','plan.imported','{}','now');")?;
    assert_eq!(
        stmt(&conn, StmtId::GenerationCreate)?.execute(params![2, 1, 0])?,
        1
    );
    let raw = r#"{"phase":"tasks","task_id":"a","birth_seq":1}"#;
    assert_eq!(
        stmt(&conn, StmtId::GenerationAdvance)?.execute(params![
            2,
            0,
            1,
            1,
            raw,
            0,
            None::<i64>,
            None::<String>
        ])?,
        1
    );
    for key in ["{}", "null", r#"{"phase":"wrong"}"#, "broken"] {
        assert!(
            conn.execute(
                "UPDATE ui_index_generations SET pending_key=?1 WHERE generation=2",
                [key]
            )
            .is_err(),
            "{key}"
        );
    }
    assert!(
        conn.execute(
            "UPDATE ui_index_generations SET pending_key=NULL WHERE generation=2",
            []
        )
        .is_err()
    );
    assert_eq!(
        stmt(&conn, StmtId::GenerationReady)?.execute(params![2, 1])?,
        0
    );
    let equivalent = r#"{ "birth_seq":1, "task_id":"a", "phase":"tasks" }"#;
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(raw)?,
        serde_json::from_str::<serde_json::Value>(equivalent)?
    );
    assert_eq!(
        stmt(&conn, StmtId::GenerationAdvance)?.execute(params![
            2,
            1,
            1,
            None::<i64>,
            None::<String>,
            0,
            1,
            equivalent
        ])?,
        0
    );
    assert_eq!(
        stmt(&conn, StmtId::GenerationAdvance)?.execute(params![
            2,
            1,
            1,
            None::<i64>,
            None::<String>,
            0,
            1,
            raw
        ])?,
        1
    );
    for (generation, w) in [(2, 0), (999, 1)] {
        conn.execute_batch("BEGIN")?;
        assert_eq!(stmt(&conn, StmtId::GenerationDeactivate)?.execute([])?, 1);
        assert_eq!(
            stmt(&conn, StmtId::GenerationReady)?.execute(params![generation, w])?,
            0
        );
        conn.execute_batch("ROLLBACK")?;
        assert_eq!(
            stmt(&conn, StmtId::ServingGeneration)?.query_row([], |r| r.get::<_, i64>(0))?,
            1
        );
    }
    conn.execute_batch("BEGIN")?;
    assert_eq!(stmt(&conn, StmtId::GenerationDeactivate)?.execute([])?, 1);
    assert_eq!(
        stmt(&conn, StmtId::GenerationReady)?.execute(params![2, 1])?,
        1
    );
    conn.execute_batch("COMMIT")?;
    assert_eq!(
        stmt(&conn, StmtId::GenerationReady)?.execute(params![2, 1])?,
        0,
        "duplicate Ready is refused"
    );
    assert_eq!(
        stmt(&conn, StmtId::LiveGenerationAdvance)?.execute(params![2, 1])?,
        1
    );
    assert_eq!(
        stmt(&conn, StmtId::LiveGenerationAdvance)?.execute(params![2, 0])?,
        1
    );
    let through: i64 = stmt(&conn, StmtId::ServingGeneration)?.query_row([], |r| r.get(1))?;
    assert_eq!(
        through, 1,
        "a nested older live seq cannot lower the frontier"
    );
    Ok(())
}

#[test]
fn cr044_305_duplicate_publication_and_winner_abort_the_component_transaction() -> R {
    let conn = Connection::open_in_memory()?;
    crate::persistence::migrate(&conn, crate::persistence::MIGRATIONS)?;
    conn.execute_batch("INSERT INTO projects VALUES('p','/repo',0,'now');
        INSERT INTO specs VALUES('s','p',printf('%064d',0),1);
        INSERT INTO runs(run_id,project_id,spec_id,state,mode,created_at) VALUES('r','p','s','RUNNING','BUILD','now');
        INSERT INTO tasks(task_id,run_id,spec_id,state,role,writer,created_seq) VALUES('t','r','s','RUNNING','developer',1,0);
        INSERT INTO events(project_id,event_id,run_id,kind,payload_json,created_at) VALUES('p','e','r','plan.imported','{}','now');")?;
    assert_eq!(
        stmt(&conn, StmtId::WinnerInsert)?.execute(params![1, "r", 1, None::<String>])?,
        1
    );
    assert_eq!(
        stmt(&conn, StmtId::PublicationInsert)?.execute(params![1, "evidence", 1])?,
        1
    );
    for winner in [None, Some("t")] {
        conn.execute_batch("BEGIN")?;
        stmt(&conn, StmtId::PendingRunInsert)?.execute(params![1, 1, "r"])?;
        assert!(
            stmt(&conn, StmtId::WinnerInsert)?
                .execute(params![1, "r", 1, winner])
                .is_err()
        );
        conn.execute_batch("ROLLBACK")?;
        assert_eq!(
            conn.query_row("SELECT count(*) FROM ui_pending_runs", [], |r| r
                .get::<_, i64>(0))?,
            0
        );
    }
    conn.execute_batch("BEGIN")?;
    stmt(&conn, StmtId::PendingRunInsert)?.execute(params![1, 1, "r"])?;
    assert!(
        stmt(&conn, StmtId::PublicationInsert)?
            .execute(params![1, "evidence", 1])
            .is_err()
    );
    conn.execute_batch("ROLLBACK")?;
    assert_eq!(
        conn.query_row("SELECT count(*) FROM ui_pending_runs", [], |r| r
            .get::<_, i64>(0))?,
        0
    );
    let winner: Option<String> =
        stmt(&conn, StmtId::TaskWinnerAtH)?.query_row(params![1, "r", 1], |r| r.get(0))?;
    assert_eq!(winner, None, "an explicit NULL winner is a retained fact");
    Ok(())
}

fn ui_projection_tx_violation(
    ui_projection_prod: &str,
    run_projection_source: &str,
    reader_projection_source: &str,
) -> Option<String> {
    let string_lit = regex::Regex::new(r#""(?:[^"\\\n]|\\.)*""#).unwrap();
    let tx_word = regex::Regex::new(r"(?i)\b(BEGIN|COMMIT|ROLLBACK)\b").unwrap();
    let product = |src: &str| {
        src.lines()
            .filter(|l| !l.trim_start().starts_with("//"))
            .collect::<Vec<_>>()
            .join("\n")
    };
    // Keep ui_projection's complete prohibition; the root now has the same one.
    for (name, src) in [
        ("ui_projection.rs", ui_projection_prod),
        ("run_projection", run_projection_source),
    ] {
        let code = product(src);
        for forbidden in [
            "execute_batch",
            "unchecked_transaction",
            ".transaction(",
            "BEGIN",
            "COMMIT",
            "ROLLBACK",
        ] {
            if code.contains(forbidden) {
                return Some(format!(
                    "{name} must stay inside the caller's read transaction; found {forbidden}"
                ));
            }
        }
        for m in string_lit.find_iter(&code) {
            if tx_word.is_match(m.as_str()) {
                return Some(format!(
                    "{name} contains transaction SQL literal: {}",
                    m.as_str()
                ));
            }
        }
    }
    let rp: String = product(run_projection_source)
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();
    let header = rp.split('{').next().unwrap_or("");
    if !header.contains("&GetRunTx<'_>")
        || header.contains("Connection")
        || header.contains("Transaction")
    {
        return Some(
            "run_projection must take &GetRunTx<'_>, never Connection or Transaction".into(),
        );
    }
    let Some(wm) = rp.find("max_seq(tx)") else {
        return Some("run_projection missing max_seq(tx)".into());
    };
    let Some(route) = rp.find("tx.route(") else {
        return Some("run_projection missing tx.route(".into());
    };
    if wm >= route {
        return Some("run_projection must read max_seq(tx) before tx.route(".into());
    }
    // Parentheses in the owned arguments may nest; the route must be the final function-value argument.
    let open = route + "tx.route".len();
    let mut depth = 0;
    let mut close = None;
    for (offset, c) in rp[open..].char_indices() {
        match c {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    close = Some(open + offset);
                    break;
                }
            }
            _ => {}
        }
    }
    let Some(close) = close else {
        return Some("run_projection has an unclosed tx.route call".into());
    };
    let args = rp[open + 1..close].trim_end_matches(',');
    if !args.ends_with(",super::ui_projection::read_in_tx")
        && !args.ends_with(",ui_projection::read_in_tx")
    {
        return Some(
            "run_projection route must receive ui_projection::read_in_tx as a function value"
                .into(),
        );
    }
    let reader: String = product(reader_projection_source)
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();
    let entries = [
        "GetRunTx::begin(",
        "commands::run_projection(&tx",
        "tx.finish()",
    ];
    let mut positions = Vec::new();
    for entry in entries {
        if reader.matches(entry).count() != 1 {
            return Some(format!(
                "Reader::run_projection must contain exactly one {entry}"
            ));
        }
        positions.push(reader.find(entry).unwrap());
    }
    if !(positions[0] < positions[1] && positions[1] < positions[2]) {
        return Some("Reader::run_projection must begin, project, then finish".into());
    }
    if reader.matches("&self.conn").count() != 2
        || !reader.contains("GetRunTx::begin(&self.conn,run_id)")
        || !reader.contains("#[cfg(debug_assertions)]let_traced=self.trace.record(&self.connas*constConnectionasusize,run_id)")
    {
        return Some("Reader::run_projection uses &self.conn only for begin and the debug trace address".into());
    }
    None
}

#[test]
fn cr044_all_four_reader_routes_and_transitive_helpers_are_registered() {
    for (name, source) in [
        ("input_page.rs", include_str!("../input_page.rs")),
        ("timeline.rs", include_str!("../timeline.rs")),
        ("evidence_page.rs", include_str!("../evidence_page.rs")),
        ("ui_task.rs", include_str!("../ui_task.rs")),
        ("ui_projection.rs", include_str!("../ui_projection.rs")),
        ("pages.rs", include_str!("../pages.rs")),
        ("ui/baseline.rs", include_str!("../ui/baseline.rs")),
    ] {
        let production = source
            .split("#[cfg(test)]")
            .next()
            .expect("production source");
        assert!(
            !unregistered_in(name, production),
            "{name}: route and every local helper must use registered SQL"
        );
    }
    // M4T02S3-100: ui_projection.rs must never open, commit, or roll back a transaction;
    // run_projection must call read_in_tx inside its single BEGIN..COMMIT read transaction.
    let ui_projection_prod = include_str!("../ui_projection.rs")
        .split("#[cfg(test)]")
        .next()
        .expect("ui_projection production source");
    let commands_src = include_str!("../commands.rs");
    let run_projection_body = commands_src
        .split("pub(super) fn run_projection(")
        .nth(1)
        .expect("run_projection")
        .split("\n/// A page of runs:")
        .next()
        .expect("run_projection end");
    assert_eq!(
        ui_projection_tx_violation(
            ui_projection_prod,
            run_projection_body,
            reader_projection_source()
        ),
        None,
        "M4T02S3-100: one-H read transaction invariant violated"
    );
    // These are the only SQL-carrying callees outside the six complete modules above.
    let ui = include_str!("../ui.rs");
    // CR-053 §3.3 item 5 (DCT-RR3-501): each slice starts at its `fn`, so the function head is in it.
    for (begin, end) in [
        ("fn status_counted(", "fn exact_one("),
        ("fn tail_hidden_counted", "\n#[cfg(test)]"),
    ] {
        let body = ui[ui.find(begin).expect("transitive helper")..]
            .split(end)
            .next()
            .expect("helper body");
        assert!(!unregistered(body), "{begin}: transitive helper bypass");
    }
    let facade = include_str!("../query_sql.rs");
    assert_eq!(facade.matches(".prepare_cached(").count(), 1);
    assert!(facade.contains("conn.prepare_cached(&path.sql)"));
    assert!(!facade.contains(".prepare("));
    assert!(facade.contains("let path = REGISTER"));
    assert!(include_str!("../pages.rs").contains("id: super::query_sql::StmtId"));
}

#[test]
fn cr044_guard_refuses_external_connection_helpers_and_transaction_sql_bypass() {
    for source in [
        "fn route(conn: &Connection) { external::hidden_query(conn); }",
        "fn route(db: &Connection) { let alias = db; external::hidden_query(alias); }",
        "fn route(conn: &Connection) { let helper = external::hidden_query; helper(conn); }",
        "fn route(conn: &Connection) { conn.execute_batch(\"SELECT * FROM events\"); }",
        "fn route(conn: &Connection) { conn.execute(dynamic_sql, []); }",
    ] {
        assert!(unregistered(source), "transitive escape: {source}");
    }
    // M4T02S3-100 negative canaries: reviewer mutation M1 (COMMIT, read, BEGIN) and moving
    // read_in_tx outside run_projection's read transaction must both be rejected.
    let valid_rp = TYPED_ROOT_EXAMPLE;
    assert_eq!(
        ui_projection_tx_violation("fn ok() {}", valid_rp, reader_projection_source()),
        None
    );
    for bad_ui in [
        "conn.execute_batch(\"COMMIT\")?; let spec = read_spec(conn, run_id, &mut stats)?; conn.execute_batch(\"BEGIN\")?;",
        "conn.execute_batch(\"ROLLBACK\")?;",
        "let _tx = conn.unchecked_transaction()?;",
    ] {
        assert!(
            ui_projection_tx_violation(bad_ui, valid_rp, reader_projection_source()).is_some(),
            "M4T02S3-100 guard missed ui_projection bypass: {bad_ui}"
        );
    }
    let outside_rp = TYPED_ROOT_EXAMPLE;
    let outside_reader = reader_projection_source()
        .replace("tx.finish();", "")
        .replace("let result =", "tx.finish(); let result =");
    assert!(
        ui_projection_tx_violation("fn ok() {}", outside_rp, &outside_reader)
            .is_some_and(|why| why == "Reader::run_projection must begin, project, then finish"),
        "M4T02S3-100 guard missed read_in_tx outside COMMIT"
    );
}

/// ADR-044 D7 item 3 (CR-053 §3.3, S1, CR053-R-103/104): the CR-044 route guard takes a `&dyn RouteReads`
/// parameter, or a `let` alias of one, typed or not, as a binding: on it only `registered` and `is_autocommit`, its
/// statements only of a `RouteSql::<variant>` path, passed only to the allowed callees (now with `stats.read_row*`);
/// no `ReadSql`, `Reads`, `GetRunTx` or `.statement(` in a route's code; a `RouteSql` parameter only in pages.rs's
/// `read_row*`. Each negative is also given without its function head. The positives are routes written the new
/// way, `RouteReads` included, which the whole-identifier token rule leaves alone.
#[test]
fn cr053_s1_item3_route_handle_bindings_fail_closed() {
    let negatives = [
        "fn route(db: &dyn RouteReads) -> R { super::commands::max_seq(db); }",
        "fn route(db: &dyn RouteReads) -> R { external::scan(db); }",
        "fn route(db: &dyn RouteReads) -> R { let f = |d: &dyn RouteReads| d.is_autocommit(); f(db); }",
        "fn route(db: &dyn RouteReads, stats: &mut QueryStats) -> R { stats.read_row(db, ReadSql::H, [], f)?; }",
        "fn route(db: &dyn RouteReads) -> R { db.statement(ReadSql::H)?.query_row([], f)?; }",
        "fn route(conn: &Connection) -> R { let _s = conn.statement(ReadSql::H)?; }",
        "fn route(conn: &Connection) -> R { let _s = conn.registered(RouteSql::Watermark)?; }",
        "fn route(db: &dyn RouteReads, stats: &mut QueryStats) -> R { stats.read_row(db, RouteSql::ALL[0], [], f)?; }",
        "fn route(db: &dyn RouteReads) -> R { db.registered(RouteSql::ALL[0])?.query_row([], f)?; }",
        "fn route(db: &dyn RouteReads) -> R { let v = RouteSql::Watermark; db.registered(v)?.query_row([], f)?; }",
        "fn helper(db: &dyn RouteReads, sql: RouteSql) -> R { db.registered(sql)?.query_row([], f)?; }",
        "fn read_row(db: &dyn RouteReads, sql: RouteSql) -> R { let mut statement = db.registered(sql)?; statement.query_row([], f)?; }",
        "fn route(db: &dyn RouteReads) -> R { let r: &dyn RouteReads = db; super::commands::max_seq(r); }",
        "fn route(db: &dyn RouteReads) -> R { let r: &dyn RouteReads = db; let mut s = r.registered(ReadSql::H)?; s.query_row([], f)?; }",
        "fn route(db: &dyn RouteReads) -> R { let x = other(); let mut statement = x.registered(RouteSql::Watermark)?; statement.query_row([], f)?; }",
        "fn route(db: &dyn RouteReads) -> R { let tx: &GetRunTx = handle(); }",
        "fn route(db: &dyn Reads) -> R { super::commands::max_seq(db); }",
    ];
    let positives = [
        "fn route(db: &dyn RouteReads, stats: &mut QueryStats) -> R { stats.read_row(db, RouteSql::Watermark, [], f)?; }",
        "fn route(db: &dyn RouteReads, stats: &mut QueryStats) -> R { stats.read_row_optional(db, RouteSql::UiRunSpec, params![run_id], f)?; }",
        "fn route(db: &dyn RouteReads) -> R { let mut statement = db.registered(RouteSql::UiRunSpec)?; statement.query_row(params, f)?; }",
        "fn route(db: &dyn RouteReads) -> R { db.registered(RouteSql::Watermark)?.query_row([], f)?; }",
        "fn route(db: &dyn RouteReads, stats: &mut QueryStats) -> R { if db.is_autocommit() { return x; } super::ui::status_counted(db, stats)?; }",
        "use super::read_handle::RouteReads;\nfn route(db: &dyn RouteReads, stats: &mut QueryStats) -> R { local(db, stats) }\nfn local(db: &dyn RouteReads, stats: &mut QueryStats) -> R { stats.read_row(db, RouteSql::TaskRework, [], f) }",
    ];
    let mut wrong = Vec::new();
    for source in negatives {
        let headless = source
            .split_once("fn route")
            .map_or(source.to_owned(), |(_, rest)| rest.to_owned());
        for (form, text) in [("with head", source.to_owned()), ("without head", headless)] {
            let refused = unregistered(&text);
            println!(
                "CR053-S1-ITEM3 negative ({form}) {text:?}: {}",
                if refused { "refused" } else { "ACCEPTED" }
            );
            if !refused {
                wrong.push(format!("accepted ({form}): {text}"));
            }
        }
    }
    for source in positives {
        let refused = unregistered(source);
        println!(
            "CR053-S1-ITEM3 positive {source:?}: {}",
            if refused { "REFUSED" } else { "accepted" }
        );
        if refused {
            wrong.push(format!("refused: {source}"));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// TS1-R-101: qualified parameter types obey the same rule as the bare name, even if unused.
#[test]
fn ts1_r101_route_parameters_include_module_qualified_types() {
    for ty in ["RouteSql", "super::query_sql::read_sql::RouteSql"] {
        let source = format!("fn helper(db: &dyn RouteReads, sql: {ty}) {{}}");
        let problems = route_problems("route.rs", &source);
        println!("TS1-R-101 {ty}: {problems:?}");
        assert_eq!(
            problems.len(),
            1,
            "the parameter must be reported, without an execution masking it"
        );
        assert!(problems[0].contains("outside pages.rs's read_row*"));
        for name in ["read_row", "read_row_optional"] {
            let forwarder = format!(
                "fn {name}<T>(db: &dyn RouteReads, sql: {ty}) {{ db.registered(sql)?.query_row([], f) }}"
            );
            assert!(route_problems("pages.rs", &forwarder).is_empty());
            assert!(!route_problems("route.rs", &forwarder).is_empty());
        }
    }
}

/// TS1-R-200, lead's S2a entry decision: a typed let remains a recognized route handle.
#[test]
fn ts1_r200_typed_let_is_a_recognized_route_handle() {
    let source = "fn route(conn: &Connection) { let r: &dyn RouteReads = conn; let mut statement = r.registered(RouteSql::Watermark)?; statement.query_row([], f)?; }";
    assert!(
        bindings(source)
            .get("r")
            .is_some_and(|k| k.contains(&Binding::RouteReads))
    );
    assert!(route_problems("route.rs", source).is_empty());
    assert!(
        !unregistered(source),
        "a recognized typed route binding can run RouteSql"
    );
    for forbidden in [
        source.replace("RouteSql::Watermark", "ReadSql::H"),
        source.replace(
            "statement.query_row([], f)?;",
            "super::commands::max_seq(r);",
        ),
    ] {
        assert!(
            unregistered(&forbidden),
            "typed aliases keep the route restrictions"
        );
    }
}

mod admission;
mod call_chain;
mod completeness;
mod low20;
mod tests_kind_scans;
mod typed;

// Run cache checks through the real per-connection configuration on a private WAL database.
pub(in crate::persistence) fn configured_copy(
    fixture: &Connection,
) -> R<(tempfile::TempDir, Connection)> {
    let dir = tempfile::Builder::new()
        .prefix("m4t03-s5-cache-")
        .tempdir()?;
    let file = dir.path().join("query.db");
    fixture.execute("VACUUM INTO ?1", [file.to_string_lossy().as_ref()])?;
    let conn = Connection::open(file)?;
    crate::persistence::configure(
        &conn,
        &crate::persistence::Options::new(crate::spawn::Direct::shared()),
        true,
    )?;
    Ok((dir, conn))
}

#[test]
fn s3_m4t02s3_200_guard_rejects_all_transaction_entry_points_and_case() {
    let valid = TYPED_ROOT_EXAMPLE;
    for call in [
        "conn.execute(\"commit\", [])?; conn.execute(\"begin\", [])?;",
        "conn.execute_batch(\"cOmMiT; BeGiN\")?;",
        "conn.prepare(\"commit\")?.execute([])?; conn.prepare(\"begin\")?.execute([])?;",
    ] {
        let bad = valid.replace("let ui =", &format!("{call} let ui ="));
        assert!(
            ui_projection_tx_violation("fn ok() {}", &bad, reader_projection_source()).is_some(),
            "missed caller: {call}"
        );
        assert!(
            ui_projection_tx_violation(call, valid, reader_projection_source()).is_some(),
            "missed callee: {call}"
        );
    }
}

pub(super) fn assert_cr046_maintenance_registered() {
    assert!(
        !unregistered(include_str!("../ui/baseline.rs")),
        "CR046 maintenance must use registered, counted SQL on the writer connection"
    );
    let live = cr046_501_live_path_raw_sql(include_str!("../ui.rs"));
    assert!(
        live.is_empty(),
        "CR046-501: the per-event live path issues unregistered SQL: {live:?}"
    );
    let counted = include_str!("counted.rs");
    for forbidden in [
        ".prepare(",
        ".prepare_cached(",
        ".query_row(",
        ".execute(",
        ".execute_batch(",
    ] {
        assert!(
            !counted.contains(forbidden),
            "observer must not issue SQL: {forbidden}"
        );
    }
}
#[test]
fn cr046_rev2_maintenance_sql_bypass_guard() {
    assert_cr046_maintenance_registered();
    assert!(unregistered(
        "fn publish(conn: &Connection) { conn.prepare(\"SELECT count(*) FROM ui_project_baseline_runs\"); }"
    ));
}

/// The functions every live event runs before and around the reducer (CR046-501).
const CR046_501_LIVE_PATH: [&str; 4] =
    ["inserted", "insert_live", "iteration_bounds", "index_base"];

/// The span of `fn name(..) { .. }`, signature included, in `code` (the output of
/// `call_chain::code_only`, so braces in comments and literals do not count).
fn cr046_501_fn_span(code: &str, name: &str) -> std::ops::Range<usize> {
    let head = format!("fn {name}(");
    let start = code
        .find(&head)
        .unwrap_or_else(|| panic!("CR046-501: missing {head}"));
    let mut depth = 0usize;
    for (at, byte) in code.bytes().enumerate().skip(start) {
        match byte {
            b'{' => depth += 1,
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    return start..at + 1;
                }
            }
            _ => {}
        }
    }
    panic!("CR046-501: unbalanced {head}")
}

/// Raw SQL in the live path: a string literal that starts like a statement, a connection query
/// method called on anything other than a registered `stmt(..)` result, or any Connection
/// method outside `forbidden_connection_method`'s allowlist on a connection or an alias of one
/// (CR046I-201). Comments are stripped first, so a comment can neither end a body early nor
/// report SQL it only mentions.
fn cr046_501_live_path_raw_sql(source: &str) -> Vec<String> {
    let literal = regex::Regex::new(
        r#"(?i)"\s*(SELECT|INSERT|UPDATE|DELETE|REPLACE|WITH|PRAGMA|BEGIN|COMMIT)\b"#,
    )
    .unwrap();
    let direct = regex::Regex::new(r"\b(conn|tx|c)\s*\.\s*(prepare|prepare_cached|execute|execute_batch|query_row|query_map|query)\s*\(").unwrap();
    let code = call_chain::code_only(source);
    // Comments blanked, literal contents kept: code_only fills a comment with spaces and a
    // literal with letters, and leaves every other byte as it is.
    let text = String::from_utf8(
        source
            .bytes()
            .zip(code.bytes())
            .map(|(raw, blank)| if blank == b' ' { b' ' } else { raw })
            .collect(),
    )
    .unwrap();
    let mut found = Vec::new();
    for name in CR046_501_LIVE_PATH {
        let span = cr046_501_fn_span(&code, name);
        for m in literal
            .find_iter(&text[span.clone()])
            .chain(direct.find_iter(&code[span.clone()]))
        {
            found.push(format!("{name}: {}", m.as_str()));
        }
        if forbidden_connection_method(&code[span]) {
            found.push(format!("{name}: a Connection method outside the allowlist"));
        }
    }
    found
}

#[test]
fn cr046_501_live_path_statements_are_registered() {
    assert_eq!(
        cr046_501_live_path_raw_sql(include_str!("../ui.rs")),
        Vec::<String>::new()
    );
    // Negative canaries: each raw shape is reported in each live-path function, including an
    // alias of the connection calling a pragma (agy's OWN5) and a stray brace in a comment that
    // used to end the body before the query (CR046I-201).
    for raw in [
        "conn.query_row(\"SELECT 1\", [], |r| r.get(0))",
        "conn.execute(sql, [])",
        "let s = conn.prepare(q)?;",
        "let q = \" insert into ui_iteration_ranges VALUES(1)\";",
        "let db = conn; let _: i64 = db.pragma_query_value(None, \"user_version\", |r| r.get(0))?;",
        "// a stray } in a comment\n let s = conn.prepare(q)?;",
    ] {
        for name in CR046_501_LIVE_PATH {
            let source =
                format!("fn {name}(conn: &Connection) {{ let k = format!(\"x/{{n}}\"); {raw} }}");
            let others: Vec<String> = CR046_501_LIVE_PATH
                .iter()
                .filter(|n| **n != name)
                .map(|n| format!("fn {n}() {{}}"))
                .collect();
            let found = cr046_501_live_path_raw_sql(&format!("{source}\n{}", others.join("\n")));
            assert!(
                !found.is_empty() && found.iter().all(|f| f.starts_with(name)),
                "{name}: {raw}: {found:?}"
            );
        }
    }
    // A comment that only mentions SQL is not raw SQL.
    let quiet: Vec<String> = CR046_501_LIVE_PATH
        .iter()
        .map(|n| {
            format!("fn {n}(conn: &Connection) {{\n    // \"SELECT 1\" {{ conn.prepare(q) }}\n}}")
        })
        .collect();
    assert_eq!(
        cr046_501_live_path_raw_sql(&quiet.join("\n")),
        Vec::<String>::new()
    );
}

const TYPED_ROOT_EXAMPLE: &str = r#"
pub(super) fn run_projection(tx: &GetRunTx<'_>, run_id: &str, resource_version: &str) {
    let watermark = max_seq(tx)?;
    let ui = tx.route((run_id.to_owned(), run.project_id.clone(), watermark, team.team_revision), super::ui_projection::read_in_tx)?;
}
"#;
const TYPED_READER_EXAMPLE: &str = r#"
pub fn run_projection(&self, run_id: &str) {
    #[cfg(debug_assertions)]
    let _traced = self.trace.record(&self.conn as *const Connection as usize, run_id);
    let tx = read_handle::GetRunTx::begin(&self.conn, run_id)?;
    let result = commands::run_projection(&tx, run_id, &self.resource_version);
    tx.finish();
    result
}
"#;

fn reader_projection_source() -> &'static str {
    let source = include_str!("../mod.rs");
    let start = source
        .find("pub fn run_projection(")
        .expect("Reader::run_projection");
    let end = source[start..]
        .find("\n    /// Debug builds only (DCF35-INT-1)")
        .expect("next method");
    &source[start..start + end]
}

#[test]
fn cr053_s3_transaction_shape_accepts_typed_entry() {
    assert_eq!(
        ui_projection_tx_violation("fn ok() {}", TYPED_ROOT_EXAMPLE, TYPED_READER_EXAMPLE),
        None
    );
}

#[test]
fn cr053_s3_transaction_shape_negatives_each_have_their_own_reason() {
    let root = TYPED_ROOT_EXAMPLE;
    let reader = TYPED_READER_EXAMPLE;
    let mut cases = Vec::new();
    for (name, call, expected) in [
        (
            "execute",
            "tx.execute(\"commit\", [])?; tx.execute(\"begin\", [])?;",
            "run_projection contains transaction SQL literal:",
        ),
        (
            "execute_batch",
            "tx.execute_batch(\"cOmMiT; BeGiN\")?;",
            "run_projection must stay inside the caller's read transaction; found execute_batch",
        ),
        (
            "prepare",
            "tx.prepare(\"commit\")?.execute([])?; tx.prepare(\"begin\")?.execute([])?;",
            "run_projection contains transaction SQL literal:",
        ),
    ] {
        cases.push((
            name,
            root.replace("let ui =", &format!("{call} let ui =")),
            reader.to_owned(),
            expected,
        ));
    }
    let h = "    let watermark = max_seq(tx)?;\n";
    let route = "    let ui = tx.route((run_id.to_owned(), run.project_id.clone(), watermark, team.team_revision), super::ui_projection::read_in_tx)?;\n";
    assert_eq!(root.matches(h).count(), 1);
    assert_eq!(root.matches(route).count(), 1);
    cases.push((
        "route_before_H",
        root.replace(&(h.to_owned() + route), &(route.to_owned() + h)),
        reader.to_owned(),
        "run_projection must read max_seq(tx) before tx.route(",
    ));
    cases.push((
        "second_begin",
        root.to_owned(),
        reader.replace(
            "let tx =",
            "let extra = read_handle::GetRunTx::begin(&self.conn, run_id)?; let tx =",
        ),
        "Reader::run_projection must contain exactly one GetRunTx::begin(",
    ));
    cases.push((
        "early_finish",
        root.to_owned(),
        reader
            .replace("    tx.finish();\n", "")
            .replace("let result =", "tx.finish(); let result ="),
        "Reader::run_projection must begin, project, then finish",
    ));
    cases.push((
        "third_connection",
        root.to_owned(),
        reader.replace("    result\n", "    let _extra = &self.conn;\n    result\n"),
        "Reader::run_projection uses &self.conn only for begin and the debug trace address",
    ));
    cases.push((
        "raw_connection",
        root.replace("&GetRunTx<'_>", "&Connection"),
        reader.to_owned(),
        "run_projection must take &GetRunTx<'_>, never Connection or Transaction",
    ));
    cases.push((
        "variable_route",
        root.replace("super::ui_projection::read_in_tx", "saved_route"),
        reader.to_owned(),
        "run_projection route must receive ui_projection::read_in_tx as a function value",
    ));
    let mut wrong = Vec::new();
    for (case, root, reader, expected) in cases {
        let refusal = ui_projection_tx_violation("fn ok() {}", &root, &reader);
        println!("M4T02S3-100 {case}: {refusal:?}");
        if !refusal.as_deref().is_some_and(|s| s.starts_with(expected)) {
            wrong.push((case, refusal, expected));
        }
    }
    assert!(wrong.is_empty(), "incorrect refusals: {wrong:?}");
}

/// M4-T10 S1 (lead ruling Q8; fix round 1, T10S1-R-205): the golden copy of the registered statements one timeline
/// request runs, which the release probe EXPLAINs on the stopped normal clone,
/// scripts/product/m4measure/timeline-register.json, equals REGISTER: each statement's id, SQL text, named indexes and
/// expected SEARCH lines. The statements: the page itself (fetch_window: TimelineRun, TimelineIteration,
/// TimelineAttempt) and the helpers of the same request (timeline.rs query_in_tx: Watermark, RunExists,
/// ServingGeneration; validate_cross_run: IterationRun, LegacyIterationRun, AttemptRun; fetch_window's iteration
/// interval: IterationRange; ui.rs tail_hidden_counted: TailKind, TailResumed, TailReconcile; for a request of an Attempt
/// also delivered_window, delivered_by and delivered_session: DeliveredInputs, DeliveredPayload, AttemptTurn,
/// AttemptSessionBefore, AttemptSessionAfter, AttemptSessionBound), the same list as scale_judge.EXPLAIN_REQUIRED. A changed statement fails here until the golden file is regenerated on purpose from
/// REGISTER (the JSON this test prints). The path is relative to the package root, cargo test's working directory.
#[test]
fn t10s1_timeline_register_matches_the_golden_file() -> R {
    const GOLDEN: &str = "../../scripts/product/m4measure/timeline-register.json";
    let mut expected = serde_json::Map::new();
    for id in [
        StmtId::TimelineRun,
        StmtId::TimelineIteration,
        StmtId::TimelineAttempt,
        StmtId::Watermark,
        StmtId::RunExists,
        StmtId::ServingGeneration,
        StmtId::IterationRun,
        StmtId::LegacyIterationRun,
        StmtId::AttemptRun,
        StmtId::IterationRange,
        StmtId::TailKind,
        StmtId::TailResumed,
        StmtId::TailReconcile,
        StmtId::DeliveredInputs,
        StmtId::DeliveredPayload,
        StmtId::AttemptTurn,
        StmtId::AttemptSessionBefore,
        StmtId::AttemptSessionAfter,
        StmtId::AttemptSessionBound,
    ] {
        let path = REGISTER
            .iter()
            .find(|p| p.id == id)
            .ok_or_else(|| format!("{id:?} is not registered"))?;
        expected.insert(
            format!("{id:?}"),
            serde_json::json!({"sql": path.sql, "indexes": path.indexes, "searches": path.searches}),
        );
    }
    let expected = serde_json::Value::Object(expected);
    let golden = match std::fs::read(GOLDEN) {
        Ok(bytes) => serde_json::from_slice::<serde_json::Value>(&bytes)?,
        Err(e) => {
            eprintln!(
                "T10S1_REGISTER {}",
                serde_json::to_string_pretty(&expected)?
            );
            return Err(format!("the golden register {GOLDEN}: {e}").into());
        }
    };
    if golden != expected {
        eprintln!(
            "T10S1_REGISTER {}",
            serde_json::to_string_pretty(&expected)?
        );
    }
    assert_eq!(
        golden, expected,
        "the golden register differs from REGISTER"
    );
    Ok(())
}

// CR-062 / AC-064-01. Look up by name so the contract test also runs before the
// variants exist. A reverse seek must have the same index bounds as the forward one.
#[test]
fn t10tx_timeline_desc_plans() -> R {
    let conn = Connection::open_in_memory()?;
    crate::persistence::migrate(&conn, crate::persistence::MIGRATIONS)?;
    let mut checked = 0;
    for path in REGISTER.iter().filter(|path| {
        let name = format!("{:?}", path.id);
        name.starts_with("Timeline") && !name.ends_with("Desc")
    }) {
        let name = format!("{:?}Desc", path.id);
        let reverse = REGISTER
            .iter()
            .find(|p| format!("{:?}", p.id) == name)
            .ok_or_else(|| format!("missing registered {name}"))?;
        assert_eq!(reverse.indexes, path.indexes);
        assert_eq!(reverse.searches, path.searches);
        assert!(
            reverse.sql.ends_with("ORDER BY i.seq DESC LIMIT ?14"),
            "{name}"
        );
        let mut plan = conn.prepare(&format!("EXPLAIN QUERY PLAN {}", reverse.sql))?;
        let args = vec![rusqlite::types::Value::Null; plan.parameter_count()];
        let details = plan
            .query_map(params_from_iter(args), |r| r.get::<_, String>(3))?
            .collect::<Result<Vec<_>, _>>()?;
        eprintln!("{name} {details:?}");
        assert_eq!(details, path.searches, "{name}");
        checked += 1;
    }
    assert_eq!(checked, 12);
    Ok(())
}

// The HTTP reader entries must lead into the modules checked in full by the
// CR-044 guard. Refuse ad hoc statements, including those in local helpers.
#[test]
fn t10tx_registered_page_reads_only() {
    let readers = include_str!("../mod.rs");
    for (entry, call) in [
        ("timeline_page", "timeline::query(&self.conn,"),
        (
            "inputs_page_filtered",
            "input_page::query_filtered(&self.conn,",
        ),
    ] {
        let body = readers
            .split_once(&format!("pub fn {entry}("))
            .unwrap_or_else(|| panic!("missing Reader::{entry}"))
            .1
            .split_once('{')
            .unwrap()
            .1
            .split_once('}')
            .unwrap()
            .0;
        let compact = body.split_whitespace().collect::<String>();
        assert!(
            compact.starts_with(call) && compact.matches("self.conn").count() == 1,
            "{entry}"
        );
    }
    for (file, source) in [
        ("timeline.rs", include_str!("../timeline.rs")),
        ("input_page.rs", include_str!("../input_page.rs")),
    ] {
        let production = source.split("#[cfg(test)]").next().unwrap();
        assert!(!unregistered_in(file, production), "{file}");
        let bypass = format!("{production}\nfn bypass(conn: &Connection) {{ conn.prepare(sql); }}");
        assert!(unregistered_in(file, &bypass), "{file} missed inline SQL");
    }
}

// CR-062 E / AC-064-01. Both IS ? scope probes run with NULL as well as
// a Run id. A kind must constrain the index seek itself, even with an Attempt.
#[test]
fn t10tx_event_page_plans() -> R {
    use rusqlite::types::Value;
    let conn = Connection::open_in_memory()?;
    crate::persistence::migrate(&conn, crate::persistence::MIGRATIONS)?;
    let mut checked = 0;
    for (stem, index, key) in [
        (
            "EventScope",
            "ui4_events_run_seq",
            "generation=? AND run_id=?",
        ),
        (
            "EventAttempt",
            "ui4_events_attempt_seq",
            "generation=? AND attempt_id=?",
        ),
        ("EventKind", "events_run_kind", "run_id=? AND kind=?"),
        ("EventAttemptKind", "events_run_kind", "run_id=? AND kind=?"),
        ("EventBySeq", "INTEGER PRIMARY KEY", "rowid=?"),
    ] {
        for (suffix, order) in [("", "ASC"), ("Desc", "DESC")] {
            if stem == "EventBySeq" && !suffix.is_empty() {
                continue;
            }
            let name = format!("{stem}{suffix}");
            let path = REGISTER
                .iter()
                .find(|p| format!("{:?}", p.id) == name)
                .ok_or_else(|| format!("missing registered {name}"))?;
            if stem != "EventBySeq" {
                assert!(
                    path.sql.contains(&format!(".seq {order} LIMIT ?")),
                    "{name}"
                );
            }
            for project in [false, true] {
                if project && !matches!(stem, "EventScope" | "EventKind") {
                    continue;
                }
                let mut plan = conn.prepare(&format!("EXPLAIN QUERY PLAN {}", path.sql))?;
                let mut args = vec![Value::Integer(1); plan.parameter_count()];
                if matches!(stem, "EventScope" | "EventKind") {
                    assert!(path.sql.contains("run_id IS ?1"), "{name}");
                    args[0] = if project {
                        Value::Null
                    } else {
                        Value::Text("r".into())
                    };
                }
                let details = plan
                    .query_map(params_from_iter(args), |r| r.get::<_, String>(3))?
                    .collect::<Result<Vec<_>, _>>()?;
                eprintln!("{name} project={project} {details:?}");
                assert_eq!(details, path.searches, "{name}");
                assert!(details.iter().all(|s| s.starts_with("SEARCH ")));
                let range = if stem == "EventBySeq" {
                    ""
                } else {
                    " AND seq>? AND seq<?"
                };
                assert!(
                    details[0].contains(&format!("{index} ({key}{range})")),
                    "{name}"
                );
                if stem == "EventAttemptKind" {
                    assert!(details[1].contains(
                        "ui4_events_attempt_seq (generation=? AND attempt_id=? AND seq=?)"
                    ));
                }
                checked += 1;
            }
        }
    }
    assert_eq!(checked, 13);
    Ok(())
}

// Keep these routes outside getRun's closed RouteSql set. Check the HTTP
// handoff, the Reader entry and the full page module with the CR-044 guard.
#[test]
fn t10tx_registered_event_reads_only() -> R {
    let readers = include_str!("../mod.rs");
    let entry = readers
        .split_once("pub fn event_page(")
        .ok_or("missing Reader::event_page")?
        .1
        .split_once('{')
        .unwrap()
        .1
        .split_once('}')
        .unwrap()
        .0;
    assert_eq!(
        entry.split_whitespace().collect::<String>(),
        "event_page::query(&self.conn,filter)"
    );
    let base = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let source = std::fs::read_to_string(base.join("src/persistence/event_page.rs"))?;
    assert!(!unregistered_in("event_page.rs", &source));
    for bypass in [
        "conn.prepare(sql);",
        "conn.query_row(sql, [], f);",
        "unknown(conn);",
    ] {
        let bad = format!("{source}\nfn bypass(conn: &Connection) {{ {bypass} }}");
        assert!(unregistered_in("event_page.rs", &bad), "{bypass}");
    }
    let host = base.join("../hoh-app/src/host");
    let http = std::fs::read_to_string(host.join("http.rs"))?
        .split_whitespace()
        .collect::<String>();
    let handlers = std::fs::read_to_string(host.join("query.rs"))?
        .split_whitespace()
        .collect::<String>();
    for (route, name) in [
        ("/v1/project/events", "list_project_events"),
        ("/v1/runs/{run_id}/events", "list_run_events"),
    ] {
        assert!(http.contains(&format!("route(\"{route}\",get(super::query::{name})")));
        let handler = handlers
            .split_once(&format!("asyncfn{name}("))
            .unwrap()
            .1
            .split("asyncfn")
            .next()
            .unwrap();
        assert!(handler.contains("list_events("));
        assert!(!handler.contains("reader."));
    }
    let common = handlers
        .split_once("asyncfnlist_events(")
        .unwrap()
        .1
        .split("asyncfn")
        .next()
        .unwrap();
    assert!(common.contains("reader.event_page(&filter)"));
    assert_eq!(common.matches("reader.").count(), 1);
    Ok(())
}
