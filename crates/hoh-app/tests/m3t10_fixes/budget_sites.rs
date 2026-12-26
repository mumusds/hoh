//! DC-T10 call-site inventory, checked against all product persistence sources.
use super::*;
/// The product's sources as a copy of its own for each test, which may change it; the tree itself, which no test changes,
/// is read and its test code told apart once.
fn sources() -> R<Vec<(String, String)>> {
    static READ: std::sync::OnceLock<Result<Vec<(String, String)>, String>> =
        std::sync::OnceLock::new();
    let read = READ.get_or_init(|| {
        sources_in(&Path::new(env!("CARGO_MANIFEST_DIR")).join("../hoh-core/src/persistence"))
            .map_err(|e| e.to_string())
    });
    Ok(read.clone()?)
}

/// [`sources`] of the persistence directory `root` (a fixture tree in the guards' own test).
fn sources_in(root: &Path) -> R<Vec<(String, String)>> {
    let mut sources = Vec::new();
    // Test code is left out by the guards' one classifier (CR-058).
    for path in crate::common::source_tree::product_files(root)? {
        sources.push((
            path.strip_prefix(root)?.to_string_lossy().into_owned(),
            std::fs::read_to_string(path)?,
        ));
    }
    Ok(sources)
}

// Mask comments and literals only for finding item boundaries; SQL literals remain in the audited text.
fn masked(source: &str, literals: bool) -> Vec<u8> {
    let bytes = source.as_bytes();
    let mut out = bytes.to_vec();
    let mut i = 0;
    while i < bytes.len() {
        let start = i;
        let mut comment = false;
        if bytes[i..].starts_with(b"//") {
            comment = true;
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
        } else if bytes[i..].starts_with(b"/*") {
            comment = true;
            i += 2;
            let mut depth = 1;
            while i < bytes.len() && depth > 0 {
                if bytes[i..].starts_with(b"/*") {
                    depth += 1;
                    i += 2;
                } else if bytes[i..].starts_with(b"*/") {
                    depth -= 1;
                    i += 2;
                } else {
                    i += 1;
                }
            }
        } else if bytes[i] == b'r' && {
            let mut quote = i + 1;
            while bytes.get(quote) == Some(&b'#') {
                quote += 1;
            }
            bytes.get(quote) == Some(&b'"')
        } {
            let mut quote = i + 1;
            while bytes.get(quote) == Some(&b'#') {
                quote += 1;
            }
            let hashes = quote - i - 1;
            i = quote + 1;
            while i < bytes.len() {
                if bytes[i] == b'"'
                    && bytes
                        .get(i + 1..i + 1 + hashes)
                        .is_some_and(|s| s.iter().all(|b| *b == b'#'))
                {
                    i += 1 + hashes;
                    break;
                }
                i += 1;
            }
        } else if bytes[i] == b'"' {
            i += 1;
            while i < bytes.len() {
                match bytes[i] {
                    b'\\' => i = (i + 2).min(bytes.len()),
                    b'"' => {
                        i += 1;
                        break;
                    }
                    _ => i += 1,
                }
            }
        } else if bytes[i] == b'\'' && bytes.get(i + 1) == Some(&b'\\') {
            i += 2;
            while i < bytes.len() && bytes[i] != b'\'' {
                i += 1;
            }
            i = (i + 1).min(bytes.len());
        } else if bytes[i] == b'\''
            && source[i + 1..]
                .chars()
                .next()
                .is_some_and(|c| bytes.get(i + 1 + c.len_utf8()) == Some(&b'\''))
        {
            i += 2 + source[i + 1..].chars().next().map_or(0, char::len_utf8);
        } else {
            i += 1;
            continue;
        }
        if comment || literals {
            out[start..i].fill(b' ');
        }
    }
    out
}

/// The first words of items and statements. `#[cfg(test)]` before anything else annotates a list element (a match arm,
/// an enum variant, a field), which also ends at its comma (CR056-R-106).
const ITEM_STARTS: &[&str] = &[
    "pub",
    "fn",
    "mod",
    "impl",
    "const",
    "static",
    "struct",
    "enum",
    "union",
    "type",
    "use",
    "trait",
    "extern",
    "unsafe",
    "async",
    "let",
    "macro_rules",
];

/// The first word of `code` at `at`, after whitespace and any further attributes.
fn first_word(code: &[u8], mut at: usize) -> &[u8] {
    loop {
        while code.get(at).is_some_and(u8::is_ascii_whitespace) {
            at += 1;
        }
        if code.get(at) != Some(&b'#') || code.get(at + 1) != Some(&b'[') {
            break;
        }
        let mut depth = 0;
        while at < code.len() {
            match code[at] {
                b'[' => depth += 1,
                b']' => {
                    depth -= 1;
                    if depth == 0 {
                        at += 1;
                        break;
                    }
                }
                _ => {}
            }
            at += 1;
        }
    }
    let end = code[at..]
        .iter()
        .position(|b| !(b.is_ascii_alphanumeric() || *b == b'_'))
        .map_or(code.len(), |n| at + n);
    &code[at..end]
}

fn product(source: &str) -> R<String> {
    let code = masked(source, true);
    let mut kept = masked(source, false);
    let mut at = 0;
    while at < code.len() {
        if code[at] != b'#' {
            at += 1;
            continue;
        }
        let Some(end) = code[at..]
            .iter()
            .position(|b| *b == b']')
            .map(|n| at + n + 1)
        else {
            break;
        };
        let attr: Vec<u8> = code[at..end]
            .iter()
            .copied()
            .filter(|b| !b.is_ascii_whitespace())
            .collect();
        if attr != b"#[cfg(test)]" {
            at += 1;
            continue;
        }
        let start = at;
        at = end;
        let word = first_word(&code, end);
        let element = !ITEM_STARTS.iter().any(|item| item.as_bytes() == word);
        let mut nesting = Vec::new();
        while at < code.len() {
            let b = code[at];
            at += 1;
            match b {
                b'(' | b'[' | b'{' => nesting.push(b),
                b')' | b']' | b'}' => {
                    let open = nesting.pop().ok_or("unbalanced test item")?;
                    assert!(
                        matches!((open, b), (b'(', b')') | (b'[', b']') | (b'{', b'}')),
                        "balanced test item"
                    );
                    if b == b'}' && nesting.is_empty() {
                        break;
                    }
                }
                b';' if nesting.is_empty() => break,
                b',' if element && nesting.is_empty() => break,
                _ => {}
            }
        }
        assert!(nesting.is_empty(), "unclosed test item");
        kept[start..at].fill(b' ');
    }
    Ok(String::from_utf8(kept)?)
}

/// LOW13-R-100 / LOW13-R-101: decode Rust regular string escapes for SQL auditing (`\n`/`\r` to
/// newline so SQL `--` comments end there and whitespace separates tokens; `\t` and line
/// continuations `\<newline>[ \t]*` to a space; `\"`, `\'`, `\\` unescaped).
fn decode_rust_string(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = String::with_capacity(raw.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != b'\\' {
            let Some(ch) = raw[i..].chars().next() else {
                break;
            };
            out.push(ch);
            i += ch.len_utf8();
            continue;
        }
        i += 1;
        if i >= bytes.len() {
            break;
        }
        match bytes[i] {
            b'n' | b'r' => {
                out.push('\n');
                i += 1;
            }
            b't' => {
                out.push(' ');
                i += 1;
            }
            b'"' => {
                out.push('"');
                i += 1;
            }
            b'\'' => {
                out.push('\'');
                i += 1;
            }
            b'\\' => {
                out.push('\\');
                i += 1;
            }
            b'\n' | b'\r' => {
                out.push(' ');
                while i < bytes.len() && matches!(bytes[i], b' ' | b'\t' | b'\n' | b'\r') {
                    i += 1;
                }
            }
            _ => {
                out.push(' ');
                i += 1;
            }
        }
    }
    out
}

/// Extract the contents of every Rust string literal (regular, raw, byte, c-string) from
/// `product()` output (where Rust comments and `#[cfg(test)]` items are already blanked out).
fn rust_string_literals(product_source: &str) -> Vec<String> {
    let bytes = product_source.as_bytes();
    let mut literals = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        let is_raw_prefix = bytes[i] == b'r'
            && (i == 0
                || !(bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_')
                || (matches!(bytes[i - 1], b'b' | b'c')
                    && (i < 2 || !(bytes[i - 2].is_ascii_alphanumeric() || bytes[i - 2] == b'_'))));
        if is_raw_prefix && {
            let mut quote = i + 1;
            while bytes.get(quote) == Some(&b'#') {
                quote += 1;
            }
            bytes.get(quote) == Some(&b'"')
        } {
            let mut quote = i + 1;
            while bytes.get(quote) == Some(&b'#') {
                quote += 1;
            }
            let hashes = quote - i - 1;
            let content_start = quote + 1;
            i = content_start;
            let mut content_end = bytes.len();
            while i < bytes.len() {
                if bytes[i] == b'"'
                    && bytes
                        .get(i + 1..i + 1 + hashes)
                        .is_some_and(|s| s.iter().all(|b| *b == b'#'))
                {
                    content_end = i;
                    i += 1 + hashes;
                    break;
                }
                i += 1;
            }
            literals.push(product_source[content_start..content_end].to_owned());
        } else if bytes[i] == b'"' {
            let content_start = i + 1;
            i = content_start;
            let mut content_end = bytes.len();
            while i < bytes.len() {
                match bytes[i] {
                    b'\\' => i = (i + 2).min(bytes.len()),
                    b'"' => {
                        content_end = i;
                        i += 1;
                        break;
                    }
                    _ => i += 1,
                }
            }
            literals.push(decode_rust_string(
                &product_source[content_start..content_end],
            ));
        } else if bytes[i] == b'\'' && bytes.get(i + 1) == Some(&b'\\') {
            i = (i + 3).min(bytes.len());
            while i < bytes.len() && bytes[i] != b'\'' {
                i += 1;
            }
            i = (i + 1).min(bytes.len());
        } else if bytes[i] == b'\''
            && product_source[i + 1..]
                .chars()
                .next()
                .is_some_and(|c| bytes.get(i + 1 + c.len_utf8()) == Some(&b'\''))
        {
            i += 2 + product_source[i + 1..]
                .chars()
                .next()
                .map_or(0, char::len_utf8);
        } else {
            i += 1;
        }
    }
    literals
}

#[derive(Debug, PartialEq, Eq)]
enum SqlToken {
    Word(String),
    QuotedIdent(String),
    SingleQuoted(String),
    Star,
    Dot,
    Comma,
    Semi,
    LParen,
    RParen,
    Other,
}

impl SqlToken {
    fn keyword(&self) -> Option<&str> {
        match self {
            Self::Word(s) => Some(s.as_str()),
            _ => None,
        }
    }

    fn table_name(&self) -> Option<&str> {
        match self {
            Self::Word(s) | Self::QuotedIdent(s) | Self::SingleQuoted(s) => Some(s.as_str()),
            _ => None,
        }
    }
}

/// Normalize and tokenize SQL for [`star_budget_read`]: ASCII lower-case, SQL `--` line and
/// `/* */` block comments removed, quotes/brackets/parens as separators, and word-boundary tokens.
fn tokenize_sql(sql: &str) -> Vec<SqlToken> {
    let bytes = sql.as_bytes();
    let mut tokens = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if b.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if bytes[i..].starts_with(b"--") {
            i += 2;
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if bytes[i..].starts_with(b"/*") {
            i += 2;
            while i < bytes.len() && !bytes[i..].starts_with(b"*/") {
                i += 1;
            }
            i = (i + 2).min(bytes.len());
            continue;
        }
        if b == b'\'' {
            i += 1;
            let mut value = String::new();
            while i < bytes.len() {
                if bytes[i] == b'\'' {
                    if bytes.get(i + 1) == Some(&b'\'') {
                        value.push('\'');
                        i += 2;
                    } else {
                        i += 1;
                        break;
                    }
                } else {
                    let Some(ch) = sql[i..].chars().next() else {
                        break;
                    };
                    value.push(ch.to_ascii_lowercase());
                    i += ch.len_utf8();
                }
            }
            tokens.push(SqlToken::SingleQuoted(value));
            continue;
        }
        if b == b'"' || b == b'`' {
            let quote = b;
            i += 1;
            let mut value = String::new();
            while i < bytes.len() {
                if bytes[i] == quote {
                    if bytes.get(i + 1) == Some(&quote) {
                        value.push(quote as char);
                        i += 2;
                    } else {
                        i += 1;
                        break;
                    }
                } else {
                    let Some(ch) = sql[i..].chars().next() else {
                        break;
                    };
                    value.push(ch.to_ascii_lowercase());
                    i += ch.len_utf8();
                }
            }
            tokens.push(SqlToken::QuotedIdent(value));
            continue;
        }
        if b == b'[' {
            i += 1;
            let mut value = String::new();
            while i < bytes.len() && bytes[i] != b']' {
                let Some(ch) = sql[i..].chars().next() else {
                    break;
                };
                value.push(ch.to_ascii_lowercase());
                i += ch.len_utf8();
            }
            if i < bytes.len() && bytes[i] == b']' {
                i += 1;
            }
            tokens.push(SqlToken::QuotedIdent(value));
            continue;
        }
        if b.is_ascii_alphanumeric() || b == b'_' {
            let start = i;
            while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            tokens.push(SqlToken::Word(sql[start..i].to_ascii_lowercase()));
            continue;
        }
        match b {
            b'*' => {
                tokens.push(SqlToken::Star);
                i += 1;
            }
            b'.' => {
                tokens.push(SqlToken::Dot);
                i += 1;
            }
            b',' => {
                tokens.push(SqlToken::Comma);
                i += 1;
            }
            b';' => {
                tokens.push(SqlToken::Semi);
                i += 1;
            }
            b'(' => {
                tokens.push(SqlToken::LParen);
                i += 1;
            }
            b')' => {
                tokens.push(SqlToken::RParen);
                i += 1;
            }
            _ => {
                let Some(ch) = sql[i..].chars().next() else {
                    break;
                };
                i += ch.len_utf8();
                tokens.push(SqlToken::Other);
            }
        }
    }
    tokens
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum SqlPhase {
    #[default]
    None,
    SelectList,
    From,
    AfterFrom,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum SelectPrev {
    #[default]
    Expr,
    Start,
    Dot,
}

#[derive(Default)]
struct QueryFrame {
    phase: SqlPhase,
    prev_select: SelectPrev,
    group_depth: usize,
    has_star: bool,
    reads_budgets: bool,
    expect_table: bool,
}

#[derive(Clone, Copy)]
enum ParenKind {
    Subquery,
    Group,
}

fn star_budget_read_sql(sql: &str) -> Option<String> {
    let tokens = tokenize_sql(sql);
    for window in tokens.windows(3) {
        if window[0].table_name() == Some("main")
            && matches!(window[1], SqlToken::Dot)
            && window[2].table_name() == Some("budgets")
        {
            return Some("main.budgets".to_owned());
        }
    }
    let mut frames = vec![QueryFrame::default()];
    let mut parens = Vec::new();
    for (i, tok) in tokens.iter().enumerate() {
        match tok {
            SqlToken::Semi => {
                if frames.iter().any(|f| f.has_star && f.reads_budgets) {
                    return Some("star read of budgets".to_owned());
                }
                frames.clear();
                frames.push(QueryFrame::default());
                parens.clear();
                continue;
            }
            SqlToken::LParen => {
                let next_is_subquery = matches!(
                    tokens.get(i + 1).and_then(SqlToken::keyword),
                    Some("select" | "with")
                );
                if next_is_subquery {
                    if let Some(outer) = frames.last_mut() {
                        outer.expect_table = false;
                        if outer.phase == SqlPhase::SelectList && outer.group_depth == 0 {
                            outer.prev_select = SelectPrev::Expr;
                        }
                    }
                    parens.push(ParenKind::Subquery);
                    frames.push(QueryFrame::default());
                } else {
                    if let Some(frame) = frames.last_mut() {
                        frame.group_depth += 1;
                    }
                    parens.push(ParenKind::Group);
                }
                continue;
            }
            SqlToken::RParen => {
                match parens.pop() {
                    Some(ParenKind::Subquery) => {
                        if let Some(done) = frames.pop()
                            && done.has_star
                            && done.reads_budgets
                        {
                            return Some("star read of budgets".to_owned());
                        }
                        if frames.is_empty() {
                            frames.push(QueryFrame::default());
                        }
                    }
                    Some(ParenKind::Group) => {
                        if let Some(frame) = frames.last_mut() {
                            frame.group_depth = frame.group_depth.saturating_sub(1);
                        }
                    }
                    None => {}
                }
                continue;
            }
            _ => {}
        }

        let Some(frame) = frames.last_mut() else {
            continue;
        };
        if frame.group_depth == 0 && tok.keyword() == Some("select") {
            if frame.has_star && frame.reads_budgets {
                return Some("star read of budgets".to_owned());
            }
            *frame = QueryFrame {
                phase: SqlPhase::SelectList,
                prev_select: SelectPrev::Start,
                ..QueryFrame::default()
            };
        } else if frame.group_depth == 0
            && matches!(tok.keyword(), Some("union" | "intersect" | "except"))
        {
            if frame.has_star && frame.reads_budgets {
                return Some("star read of budgets".to_owned());
            }
            *frame = QueryFrame::default();
        } else if frame.phase == SqlPhase::SelectList && frame.group_depth == 0 {
            match tok {
                SqlToken::Star => {
                    if matches!(frame.prev_select, SelectPrev::Start | SelectPrev::Dot) {
                        frame.has_star = true;
                    }
                    frame.prev_select = SelectPrev::Expr;
                }
                SqlToken::Comma => frame.prev_select = SelectPrev::Start,
                SqlToken::Dot => frame.prev_select = SelectPrev::Dot,
                _ if tok.keyword() == Some("from") => {
                    frame.phase = SqlPhase::From;
                    frame.expect_table = true;
                }
                _ if matches!(tok.keyword(), Some("all" | "distinct"))
                    && frame.prev_select == SelectPrev::Start => {}
                _ => frame.prev_select = SelectPrev::Expr,
            }
        } else if frame.phase == SqlPhase::From {
            if frame.group_depth == 0
                && matches!(
                    tok.keyword(),
                    Some("where" | "group" | "having" | "order" | "limit" | "window")
                )
            {
                frame.phase = SqlPhase::AfterFrom;
                frame.expect_table = false;
            } else if tok.keyword() == Some("join") || matches!(tok, SqlToken::Comma) {
                frame.expect_table = true;
            } else if frame.expect_table {
                if matches!(tok, SqlToken::Dot) {
                    // Schema-qualified table (`main.budgets` / `<schema>.budgets`): keep waiting.
                } else if let Some(name) = tok.table_name() {
                    if name == "budgets" {
                        frame.reads_budgets = true;
                        frame.expect_table = false;
                    } else if !matches!(tokens.get(i + 1), Some(SqlToken::Dot)) {
                        frame.expect_table = false;
                    }
                } else {
                    frame.expect_table = false;
                }
            }
        }

        if frame.has_star && frame.reads_budgets {
            return Some("star read of budgets".to_owned());
        }
    }
    if frames.iter().any(|f| f.has_star && f.reads_budgets) {
        return Some("star read of budgets".to_owned());
    }
    None
}

/// CR056-R-106: a star select list reads every amount without naming one. With the identifier quotes removed, refuse the
/// schema-qualified table, and a `*` in the select list of a statement that reads budgets by FROM, JOIN or a comma.
fn legacy_star_budget_read(text: &str) -> Option<String> {
    let sql: String = text
        .to_ascii_lowercase()
        .chars()
        .filter(|c| !matches!(c, '"' | '`' | '[' | ']'))
        .collect();
    if sql.contains("main.budgets") {
        return Some("main.budgets".to_owned());
    }
    for table in ["frombudgets", "joinbudgets", ",budgets"] {
        for (at, _) in sql.match_indices(table) {
            // The select list of this statement: from its nearest SELECT, never across a statement end.
            let Some(select) = sql[..at].rfind("select") else {
                continue;
            };
            let list = &sql[select..at];
            if list.contains('*') && !list.contains(';') {
                return Some(format!("star read of budgets ({table})"));
            }
        }
    }
    None
}

/// CR056-R-106 / LOW13-R-100 / LOW13-R-101: a star select list reads every amount without naming
/// one. Normalize each SQL string literal in `product_source` (lower-case, Rust `\n`/`\t`/`\r`
/// escapes and line-continuations to whitespace, SQL comments removed, quotes/brackets/parens as
/// separators) and tokenize with word boundaries. Refuse schema-qualified `main.budgets` and any
/// SELECT query scope at any subquery depth where `budgets` is read (after `FROM`, `JOIN`, a
/// comma, or `<schema>.`) and a star projection (`*` or `<alias>.*`) appears in its select list.
///
/// Stated limit: SQL pieces assembled across separate items or at runtime stay outside a text
/// guard; adjacent literal pieces of one call (e.g. `concat!`/`format!`) are refused by
/// [`legacy_star_budget_read`].
fn star_budget_read(product_source: &str) -> Option<String> {
    rust_string_literals(product_source)
        .into_iter()
        .find_map(|sql| star_budget_read_sql(&sql))
}

fn audit(sources: &[(String, String)]) -> R {
    let mut loads = std::collections::BTreeMap::new();
    let mut run_caps = std::collections::BTreeMap::new();
    let mut answers = std::collections::BTreeMap::new();
    let mut task_stops = std::collections::BTreeMap::new();
    let mut consult_stops = std::collections::BTreeMap::new();
    let mut legacy = Vec::new();
    for (name, source) in sources {
        let product_text = product(source)?;
        // CR-056 rule 2: match the complete identifier before removing whitespace.
        // Strings count too; only product()'s exact cfg(test) items and comments are omitted.
        let budget_uses = product_text
            .split(|c: char| !c.is_alphanumeric() && c != '_')
            .filter(|word| *word == "BudgetAmounts")
            .count();
        for old in [
            "load_budget(",
            "task_budget_stop(",
            "budget_and_stop(",
            "exclude_unused_holds(",
            "retry::budget_stop(",
        ] {
            if product_text.contains(old) {
                legacy.push((name.to_owned(), old));
            }
        }
        // Wrapping calls or SQL across lines must not evade this inventory.
        let mut text: String = product_text
            .chars()
            .filter(|c| !c.is_whitespace() && *c != '\\')
            .collect();
        for forbidden in ["budget::stop(", "budget::unenforceable("] {
            assert!(
                !text.contains(forbidden),
                "private budget rule in {name}: {forbidden}"
            );
        }
        // Exact consumption writes are not admission rules. These exceptions permit only the
        // statements, never another read/calculation in either file.
        for (file, statement) in [
            (
                "retry.rs",
                "UPDATE budgets SET used_value = used_value + ?1 WHERE scope_kind = 'run' AND scope_id = ?2 AND kind = 'wall_seconds'",
            ),
            (
                "closing.rs",
                "UPDATE budgets SET used_value = used_value + 1 WHERE scope_kind = 'run' AND scope_id = ?1 AND kind = 'iterations'",
            ),
        ] {
            if name == file {
                let statement: String = statement.chars().filter(|c| !c.is_whitespace()).collect();
                assert_eq!(
                    text.matches(&statement).count(),
                    1,
                    "consumption writer changed: {name}"
                );
                text = text.replacen(&statement, "", 1);
            }
        }
        // CR-056 rule 1: an exact read arm, separate from the unchanged consumption writes.
        // Quotes delimit the SQL; both rustfmt arm spellings are accepted, exactly once in total.
        const EXACT_READS: &[(&str, &str)] = &[(
            "query_sql/read_sql.rs",
            r#"ReadSql::BudgetAmounts=>{"SELECT kind,limit_value,used_value,reserved_value,price_known FROM budgets WHERE scope_kind=?1 AND scope_id=?2 ORDER BY kind"}"#,
        )];
        for &(file, statement) in EXACT_READS {
            if name == file {
                let braced: String = statement.chars().filter(|c| !c.is_whitespace()).collect();
                let unbraced = braced.replace(['{', '}'], "");
                assert!(
                    text.matches(&braced).count() + text.matches(&unbraced).count() == 1,
                    "budget view statement changed: {name}"
                );
                text = text.replacen(&braced, "", 1).replacen(&unbraced, "", 1);
            }
        }
        match name.as_str() {
            "budget_view.rs" => assert!(
                budget_uses == 1,
                "budget view statement count changed: {name}"
            ),
            "query_sql/read_sql.rs" => assert!(
                budget_uses == 3,
                "budget view statement count changed: {name}"
            ),
            _ => assert!(
                budget_uses == 0,
                "budget view statement used outside budget_view.rs: {name}"
            ),
        }
        if ![
            "budget_view.rs",
            "consult/children.rs",
            "consult/bounds/mod.rs",
            "consult/listing.rs",
            "team.rs",
        ]
        .contains(&name.as_str())
        {
            for forbidden in [
                "limit_value",
                "used_value",
                "reserved_value",
                "select*frombudgets",
            ] {
                assert!(
                    !text.to_ascii_lowercase().contains(forbidden),
                    "private budget access in {name}: {forbidden}"
                );
            }
            if let Some(form) =
                star_budget_read(&product_text).or_else(|| legacy_star_budget_read(&text))
            {
                panic!("private budget access in {name}: {form}");
            }
        }
        let n = text.matches(".task_stop(").count();
        if n > 0 {
            task_stops.insert(name.to_owned(), n);
        }
        let n = text.matches(".consult_stop(").count();
        if n > 0 {
            consult_stops.insert(name.to_owned(), n);
        }
        let n = text.matches("budget_view::run_caps(").count();
        if n > 0 {
            run_caps.insert(name.to_owned(), n);
        }
        let n = text.matches("budget_view::load(").count();
        if n > 0 {
            loads.insert(name.to_owned(), n);
        }
        let n = text.matches(".any_stop(").count();
        if n > 0 {
            answers.insert(name.to_owned(), n);
        }
    }
    assert!(
        legacy.is_empty(),
        "per-site budget calculations remain: {legacy:?}"
    );
    let expected = |rows: &[(&str, usize)]| {
        rows.iter()
            .map(|(p, n)| ((*p).to_owned(), *n))
            .collect::<std::collections::BTreeMap<_, _>>()
    };
    assert_eq!(
        loads,
        expected(&[
            ("commands.rs", 1),
            ("consult/returned.rs", 1),
            ("decide.rs", 1),
            ("drafting.rs", 1), // Draft dispatch reads the same transactional view (M3-T04).
            ("retry.rs", 1),
            ("rounds.rs", 1),
            ("stall.rs", 1),
            ("wakes.rs", 2)
        ])
    );
    assert_eq!(
        answers,
        expected(&[
            ("commands.rs", 1),
            ("retry.rs", 1),
            ("stall.rs", 1),
            ("wakes.rs", 2)
        ])
    );
    assert_eq!(
        task_stops,
        expected(&[
            ("admission.rs", 1), // The draft verdict consumes that view without a private rule.
            ("budget_view.rs", 1),
            ("consult/returned.rs", 1),
            ("decide.rs", 1),
            ("rounds.rs", 1)
        ])
    );
    assert_eq!(consult_stops, expected(&[("budget_view.rs", 1)]));
    // CR-056 rule 3: only status_projection obtains the raw Run caps from the shared view.
    assert_eq!(
        run_caps,
        expected(&[("status_projection.rs", 1)]),
        "budget_view::run_caps call sites changed"
    );
    Ok(())
}

#[test]
fn test_023_01_dc_budget_call_sites_use_one_view() -> R {
    audit(&sources()?)
}

fn injected_after_first_test(file: &str, end: &str) -> R {
    let mut sources = sources()?;
    let (_, source) = sources
        .iter_mut()
        .find(|(name, _)| name == file)
        .ok_or("source")?;
    let marker = source.find("#[cfg(test)]").ok_or("test marker")?;
    let at = marker + source[marker..].find(end).ok_or("test item end")? + end.len();
    source.insert_str(at, "\nfn private_budget_rule() { let sql = \"SELECT used_value + reserved_value >= limit_value FROM budgets\"; }\n");
    let refusal = std::panic::catch_unwind(|| audit(&sources));
    let error = refusal
        .err()
        .ok_or("the budget pin must reject product code after the first test item")?;
    let diagnostic = error
        .downcast_ref::<String>()
        .map(String::as_str)
        .or_else(|| error.downcast_ref::<&str>().copied())
        .ok_or("panic message")?;
    assert!(
        diagnostic.contains(&format!("private budget access in {file}")),
        "{diagnostic}"
    );
    Ok(())
}

#[test]
fn test_023_01_dc3_pin_checks_writer_after_first_test_item() -> R {
    injected_after_first_test("writer.rs", "fn nothing() {}")
}

#[test]
fn test_023_01_dc3_pin_checks_inputs_after_first_test_item() -> R {
    injected_after_first_test("inputs.rs", "mod tests;")
}

#[test]
fn test_023_01_dc3_pin_removes_only_annotated_items() -> R {
    let source = r####"fn before() {}
#[cfg(test)]
mod inline { fn test() { let text = r###"} #[cfg(test)] {"###; /* } */ } }
fn after_module() {}
#[cfg(test)]
mod external;
fn after_external() {}
impl Example {
    #[cfg(test)]
    fn helper<'a>(&'a self) { let text = "\"}"; let ch = '}'; }
    fn after_helper() {}
}
#[cfg(test)]
const HELPER: &str = "}";
fn after_const() {}
"####;
    let kept = product(source)?;
    for name in [
        "before",
        "after_module",
        "after_external",
        "after_helper",
        "after_const",
    ] {
        assert!(kept.contains(name), "product item {name} missing: {kept}");
    }
    for name in ["mod inline", "mod external", "fn helper", "const HELPER"] {
        assert!(!kept.contains(name), "test item {name} retained: {kept}");
    }
    Ok(())
}

// Every task state SQL writer is enumerated as a statement, not as a file-wide exemption.
fn consult_writers(sources: &[(String, String)]) -> R {
    let mut writes = Vec::new();
    let mut gateway = false;
    let mut commit_audit = false;
    for (name, source) in sources {
        let text = product(source)?;
        let compact: String = text
            .chars()
            .filter(|c| !c.is_whitespace() && *c != '\\')
            .collect();
        for part in compact.split('"') {
            let sql = part.to_ascii_lowercase();
            if sql.contains("update")
                && (sql.contains("tasksset") || sql.contains("{table}set"))
                && sql.contains("state=")
            {
                writes.push((name.clone(), part.to_owned()));
            }
        }
        if name == "writer.rs" {
            gateway = compact.contains("super::consult::move_task(tx,cas,to,ctx)?");
            commit_audit = source.contains("super::questions::check_invariants(tx)?")
                && source.matches("check_test_invariants(&tx)?").count() == 2;
        }
    }
    writes.sort();
    let mut expected = vec![
        ("consult/returned.rs".to_owned(), "UPDATEtasksSETstate=?1,revision=revision+1,blocked_reason=NULL,next_retry_at=NULLWHEREtask_id=?2ANDrevision=?3".to_owned()),
        ("consult/state.rs".to_owned(), "UPDATEtasksSETstate=?1,revision=revision+1WHEREtask_id=?2ANDrevision=?3AND?1IN('PENDING','READY','LEASED','RUNNING','BLOCKED')".to_owned()),
        ("writer.rs".to_owned(), "UPDATEtasksSETstate=?1,revision=revision+1WHEREtask_id=?2ANDrevision=?3ANDstate=?4".to_owned()),
        ("writer.rs".to_owned(), "UPDATErunsSETstate=?1,revision=revision+1,resume_state=?2WHERErun_id=?3ANDrevision=?4ANDstate=?5".to_owned()),
        ("writer.rs".to_owned(), "UPDATErunsSETstate=?1,revision=revision+1,resume_state=?2,blocked_reason=NULL,blocked_reasons_json='[]'WHERErun_id=?3ANDrevision=?4ANDstate=?5".to_owned()),
    ];
    // The dynamic table Touch statement changes only revision; Run writes cannot address a child.
    expected.retain(|(_, sql)| sql.starts_with("UPDATEtasks"));
    expected.sort();
    assert_eq!(writes, expected, "consult child state writers changed");
    assert!(
        gateway,
        "task CAS must delegate every consult move to its lifecycle"
    );
    assert!(
        commit_audit,
        "all persistence test commits must check the invariants"
    );
    Ok(())
}
#[test]
fn test_023_01_dc4_consult_state_writer_pin() -> R {
    consult_writers(&sources()?)
}
#[test]
fn test_023_01_dc4_injected_state_writer_is_refused() -> R {
    for file in ["writer.rs", "inputs.rs", "consult/returned.rs"] {
        let mut all = sources()?;
        let (_, source) = all
            .iter_mut()
            .find(|(name, _)| name == file)
            .ok_or("source")?;
        source.push_str("\nfn bypass() { tx.execute(\"UPDATE tasks SET title='bypass',state='READY' WHERE task_id=?1\", params![task]); }\n");
        let failure = std::panic::catch_unwind(|| consult_writers(&all));
        assert!(
            failure.is_err(),
            "unowned child state write in {file} escaped"
        );
    }
    Ok(())
}

// CR-056 section 4: mutate a copy of the actual sources, never the checkout under test.
fn cr056_source<'a>(all: &'a mut [(String, String)], file: &str) -> R<&'a mut String> {
    all.iter_mut()
        .find(|(name, _)| name == file)
        .map(|(_, source)| source)
        .ok_or_else(|| format!("missing source: {file}").into())
}

fn cr056_refusal(case: &str, all: &[(String, String)], expected: &str) -> R {
    let refusal = std::panic::catch_unwind(|| audit(all));
    let Some(error) = refusal.err() else {
        println!("CR056 {case}: escaped audit");
        return Err(format!("{case}: budget mutant escaped audit").into());
    };
    let message = error
        .downcast_ref::<String>()
        .map(String::as_str)
        .or_else(|| error.downcast_ref::<&str>().copied())
        .ok_or("panic message")?;
    println!("CR056 {case}: {message}");
    if message.contains(expected) {
        Ok(())
    } else {
        Err(format!("{case}: expected {expected}, got {message}").into())
    }
}

fn cr056_arm(source: &str) -> R<&str> {
    let start = source
        .find("ReadSql::BudgetAmounts =>")
        .ok_or("budget arm")?;
    let end = start + source[start..].find('}').ok_or("budget arm end")? + 1;
    Ok(&source[start..end])
}

#[test]
fn test_023_01_cr056_n1_other_budget_text() -> R {
    let mut all = sources()?;
    cr056_source(&mut all, "query_sql/read_sql.rs")?
        .push_str("\nconst OTHER: &str = \"SELECT limit_value FROM budgets\";\n");
    cr056_refusal(
        "N1",
        &all,
        "private budget access in query_sql/read_sql.rs: limit_value",
    )
}

#[test]
fn test_023_01_cr056_n2_duplicate_arm() -> R {
    let mut unexpected = Vec::new();
    for spaced in [false, true] {
        let mut all = sources()?;
        let source = cr056_source(&mut all, "query_sql/read_sql.rs")?;
        let arm = cr056_arm(source)?.to_owned();
        source.push_str(&if spaced {
            arm.replace(" =>", "  \n =>")
        } else {
            arm
        });
        if let Err(error) = cr056_refusal(
            if spaced { "N2-space" } else { "N2" },
            &all,
            "budget view statement changed: query_sql/read_sql.rs",
        ) {
            unexpected.push(error.to_string());
        }
    }
    if unexpected.is_empty() {
        Ok(())
    } else {
        Err(unexpected.join("; ").into())
    }
}

#[test]
fn test_023_01_cr056_n3_changed_or_extended_text() -> R {
    let mut unexpected = Vec::new();
    for (case, from, to) in [
        ("N3-changed", "ORDER BY kind", "ORDER BY scope_id"),
        ("N3-suffix", "ORDER BY kind", "ORDER BY kind DESC"),
        (
            "N3-prefix",
            "SELECT kind,limit_value",
            "WITH budgets AS (SELECT 1) SELECT kind,limit_value",
        ),
    ] {
        let mut all = sources()?;
        let source = cr056_source(&mut all, "query_sql/read_sql.rs")?;
        let arm = cr056_arm(source)?.to_owned();
        assert_eq!(arm.matches(from).count(), 1);
        *source = source.replacen(&arm, &arm.replace(from, to), 1);
        if let Err(error) = cr056_refusal(
            case,
            &all,
            "budget view statement changed: query_sql/read_sql.rs",
        ) {
            unexpected.push(error.to_string());
        }
    }
    if unexpected.is_empty() {
        Ok(())
    } else {
        Err(unexpected.join("; ").into())
    }
}

#[test]
fn test_023_01_cr056_n4_other_variant_carries_text() -> R {
    let mut all = sources()?;
    let source = cr056_source(&mut all, "query_sql/read_sql.rs")?;
    let arm = cr056_arm(source)?.to_owned();
    *source = source.replacen(
        &arm,
        &format!(
            "ReadSql::BudgetAmounts => {{ \"SELECT 1\" }}\n{}",
            arm.replace("ReadSql::BudgetAmounts", "ReadSql::Other")
        ),
        1,
    );
    cr056_refusal(
        "N4",
        &all,
        "budget view statement changed: query_sql/read_sql.rs",
    )
}

#[test]
fn test_023_01_cr056_n5_status_executes_variant() -> R {
    let mut all = sources()?;
    cr056_source(&mut all, "status_projection.rs")?
        .push_str("\nfn bypass(db: &dyn Reads) { db.statement(ReadSql::BudgetAmounts); }\n");
    cr056_refusal(
        "N5",
        &all,
        "budget view statement used outside budget_view.rs: status_projection.rs",
    )
}

#[test]
fn test_023_01_cr056_n6_alias() -> R {
    let mut all = sources()?;
    cr056_source(&mut all, "inputs.rs")?.push_str(
        "\nuse super::query_sql::read_sql::ReadSql::BudgetAmounts as X;\nfn bypass(db: &dyn Reads) { db.statement(X); }\n");
    cr056_refusal(
        "N6",
        &all,
        "budget view statement used outside budget_view.rs: inputs.rs",
    )
}

#[test]
fn test_023_01_cr056_n7_glob() -> R {
    let mut all = sources()?;
    cr056_source(&mut all, "inputs.rs")?.push_str(
        "\nuse super::query_sql::read_sql::ReadSql::*;\nfn bypass(db: &dyn Reads) { db.statement(BudgetAmounts); }\n");
    cr056_refusal(
        "N7",
        &all,
        "budget view statement used outside budget_view.rs: inputs.rs",
    )
}

#[test]
fn test_023_01_cr056_n8_product_after_test_item() -> R {
    let mut all = sources()?;
    let source = cr056_source(&mut all, "inputs.rs")?;
    let marker = source.find("#[cfg(test)]").ok_or("test marker")?;
    let end = marker + source[marker..].find("mod tests;").ok_or("test item")? + "mod tests;".len();
    source.insert_str(
        end,
        "\nfn bypass(db: &dyn Reads) { db.statement(ReadSql::BudgetAmounts); }\n",
    );
    cr056_refusal(
        "N8",
        &all,
        "budget view statement used outside budget_view.rs: inputs.rs",
    )
}

#[test]
fn test_023_01_cr056_n9_second_view_use() -> R {
    let mut all = sources()?;
    cr056_source(&mut all, "budget_view.rs")?
        .push_str("\nfn bypass(db: &dyn Reads) { db.statement(ReadSql::BudgetAmounts); }\n");
    cr056_refusal(
        "N9",
        &all,
        "budget view statement count changed: budget_view.rs",
    )
}

#[test]
fn test_023_01_cr056_n10_second_run_caps_caller() -> R {
    let mut all = sources()?;
    cr056_source(&mut all, "inputs.rs")?
        .push_str("\nfn bypass(db: &dyn Reads) { super::budget_view::run_caps(db, \"r\"); }\n");
    cr056_refusal("N10", &all, "budget_view::run_caps call sites changed")
}

#[test]
fn test_023_01_cr056_p1_only_complete_identifiers_count() -> R {
    let mut all = sources()?;
    cr056_source(&mut all, "inputs.rs")?
        .push_str("\nstruct TaskBudgetAmounts;\nstruct BudgetAmountsX;\n");
    audit(&all)?;
    println!("CR056 P1: accepted");
    Ok(())
}

#[test]
fn test_023_01_cr056_p2_test_item_is_omitted() -> R {
    let mut all = sources()?;
    cr056_source(&mut all, "inputs.rs")?
        .push_str("\n#[cfg(test)]\nfn only_a_test() { let _ = ReadSql::BudgetAmounts; }\n");
    audit(&all)?;
    println!("CR056 P2: accepted");
    Ok(())
}

#[test]
fn test_023_01_cr056_accepts_unbraced_arm() -> R {
    let mut all = sources()?;
    let source = cr056_source(&mut all, "query_sql/read_sql.rs")?;
    let arm = cr056_arm(source)?.to_owned();
    *source = source.replacen(&arm, &arm.replace(['{', '}'], ""), 1);
    audit(&all)
}

#[test]
fn test_023_01_cr056_pins_registry_count() -> R {
    let mut all = sources()?;
    source_extra_registry_use(&mut all)?;
    cr056_refusal(
        "registry-count",
        &all,
        "budget view statement count changed: query_sql/read_sql.rs",
    )
}

/// CR056-R-106: `sql` as a product constant in `inputs.rs`, a file with no budget exemption.
fn cr056_r106_refused(case: &str, sql: &str) -> R {
    let mut all = sources()?;
    cr056_source(&mut all, "inputs.rs")?
        .push_str(&format!("\nconst CR056_R106: &str = {sql:?};\n"));
    cr056_refusal(case, &all, "private budget access in inputs.rs")
}

/// LOW13-R-101: raw Rust source appended to `inputs.rs` to test literal newlines and Rust string escapes.
fn cr056_r106_raw_refused(case: &str, rust_source: &str) -> R {
    let mut all = sources()?;
    cr056_source(&mut all, "inputs.rs")?.push_str(rust_source);
    cr056_refusal(case, &all, "private budget access in inputs.rs")
}

#[test]
fn test_023_01_cr056_r106_n11_qualified_star() -> R {
    cr056_r106_refused("N11", "SELECT b.* FROM budgets b WHERE b.scope_id = ?1")
}

#[test]
fn test_023_01_cr056_r106_n12_star_and_column() -> R {
    cr056_r106_refused("N12", "SELECT *, kind FROM budgets WHERE scope_id = ?1")
}

#[test]
fn test_023_01_cr056_r106_n13_schema_qualified_table() -> R {
    cr056_r106_refused("N13", "SELECT * FROM main.budgets WHERE scope_id = ?1")
}

#[test]
fn test_023_01_cr056_r106_n14_quoted_table() -> R {
    cr056_r106_refused("N14", "SELECT * FROM \"budgets\" WHERE scope_id = ?1")
}

#[test]
fn test_023_01_cr056_r106_n15_joined_table() -> R {
    cr056_r106_refused(
        "N15",
        "SELECT * FROM runs r JOIN budgets b ON b.scope_id = r.run_id",
    )
}

#[test]
fn test_023_01_cr056_r106_n17_comma_joined_table() -> R {
    cr056_r106_refused(
        "N17",
        "SELECT * FROM runs r, budgets b WHERE b.scope_id = r.run_id",
    )
}

#[test]
fn test_023_01_low13_r100_derived_join() -> R {
    cr056_r106_refused(
        "LOW13-R-100-derived-join",
        "SELECT b.* FROM (SELECT run_id FROM runs WHERE state = 'RUNNING') r JOIN budgets b ON b.scope_id = r.run_id",
    )
}

#[test]
fn test_023_01_low13_r100_derived_comma() -> R {
    cr056_r106_refused(
        "LOW13-R-100-derived-comma",
        "SELECT b.* FROM (SELECT run_id FROM runs WHERE state = 'RUNNING') r, budgets b WHERE b.scope_id = r.run_id",
    )
}

#[test]
fn test_023_01_low13_r100_scalar_subquery() -> R {
    cr056_r106_refused(
        "LOW13-R-100-scalar-subquery",
        "SELECT b.*, (SELECT state FROM runs WHERE run_id = b.scope_id) FROM budgets b",
    )
}

#[test]
fn test_023_01_low13_r100_ident_selected_join() -> R {
    cr056_r106_refused(
        "LOW13-R-100-ident-selected-join",
        "SELECT b.* FROM runs r JOIN tasks t ON t.run_id = r.run_id AND t.selected = 1 JOIN budgets b ON b.scope_id = r.run_id",
    )
}

#[test]
fn test_023_01_low13_r100_alias_selected() -> R {
    cr056_r106_refused(
        "LOW13-R-100-alias-selected",
        "SELECT *, kind AS selected FROM budgets",
    )
}

#[test]
fn test_023_01_low13_r100_cte_derived_join() -> R {
    cr056_r106_refused(
        "LOW13-R-100-cte-derived-join",
        "WITH b AS (SELECT b.* FROM (SELECT run_id FROM runs) r JOIN budgets b ON b.scope_id = r.run_id) SELECT * FROM b",
    )
}

#[test]
fn test_023_01_low13_r101_sql_block_comment() -> R {
    cr056_r106_refused(
        "LOW13-R-101-sql-block-comment",
        "SELECT * FROM /* keep */ budgets",
    )
}

#[test]
fn test_023_01_low13_r101_sql_block_comment_main() -> R {
    cr056_r106_refused(
        "LOW13-R-101-sql-block-comment-main",
        "SELECT * FROM main./* keep */budgets",
    )
}

#[test]
fn test_023_01_low13_r101_sql_line_comment() -> R {
    cr056_r106_refused(
        "LOW13-R-101-sql-line-comment",
        "SELECT * FROM -- note\n budgets",
    )
}

#[test]
fn test_023_01_low13_r101_sql_line_comment_literal_newline() -> R {
    cr056_r106_raw_refused(
        "LOW13-R-101-sql-line-comment-literal-newline",
        "\nconst CR056_R106: &str = \"SELECT * FROM -- note\n budgets\";\n",
    )
}

#[test]
fn test_023_01_low13_r101_paren_from() -> R {
    cr056_r106_refused("LOW13-R-101-paren-from", "SELECT * FROM (budgets)")
}

#[test]
fn test_023_01_low13_r101_paren_from_join() -> R {
    cr056_r106_refused(
        "LOW13-R-101-paren-from-join",
        "SELECT b.* FROM (budgets b JOIN runs r ON b.scope_id = r.run_id)",
    )
}

#[test]
fn test_023_01_low13_r101_semi_in_literal() -> R {
    cr056_r106_refused("LOW13-R-101-semi-in-literal", "SELECT *, ';' FROM budgets")
}

#[test]
fn test_023_01_low13_r101_single_quoted_table() -> R {
    cr056_r106_refused("LOW13-R-101-single-quoted-table", "SELECT * FROM 'budgets'")
}

#[test]
fn test_023_01_low13_r101_rust_escaped_newlines() -> R {
    cr056_r106_raw_refused(
        "LOW13-R-101-rust-escaped-newlines",
        "\nconst CR056_R106: &str = \"select\\n  b.*\\nfrom\\n  budgets\\n  b\";\n",
    )
}

#[test]
fn test_023_01_low13_r101_rust_escaped_tabs_and_cr() -> R {
    cr056_r106_raw_refused(
        "LOW13-R-101-rust-escaped-tabs-and-cr",
        "\nconst CR056_R106: &str = \"select\\tb.*\\rfrom\\tbudgets\";\n",
    )
}

#[test]
fn test_023_01_low13_r101_rust_line_continuation() -> R {
    cr056_r106_raw_refused(
        "LOW13-R-101-rust-line-continuation",
        "\nconst CR056_R106: &str = \"SELECT b.* \\\n FROM\\\n  budgets b\";\n",
    )
}

#[test]
fn test_023_01_low13_lc1_concat_star_from_budgets() -> R {
    cr056_r106_raw_refused(
        "LOW13-LC-1-concat-star-from-budgets",
        "\nconst LOW13_LC1: &str = concat!(\"SELECT * \", \"FROM budgets\");\n",
    )
}

#[test]
fn test_023_01_low13_lc1_concat_qualified_star_from_budgets() -> R {
    cr056_r106_raw_refused(
        "LOW13-LC-1-concat-qualified-star-from-budgets",
        "\nconst LOW13_LC1: &str = concat!(\"SELECT b.* \", \"FROM budgets b\");\n",
    )
}

#[test]
fn test_023_01_low13_lc1_concat_qualified_star_main_budgets() -> R {
    cr056_r106_raw_refused(
        "LOW13-LC-1-concat-qualified-star-main-budgets",
        "\nconst LOW13_LC1: &str = concat!(\"SELECT b.* \", \"FROM main.\", \"budgets b\");\n",
    )
}

#[test]
fn test_023_01_low13_lc1_format_star_from_budgets() -> R {
    cr056_r106_raw_refused(
        "LOW13-LC-1-format-star-from-budgets",
        "\nfn low13_lc1() -> String { format!(\"SELECT * {}\", \"FROM budgets\") }\n",
    )
}

#[test]
fn test_023_01_low13_lc1_format_qualified_star_join_budgets() -> R {
    cr056_r106_raw_refused(
        "LOW13-LC-1-format-qualified-star-join-budgets",
        "\nfn low13_lc1() -> String { format!(\"SELECT b.* FROM runs r {}\", \"JOIN budgets b ON b.scope_id = r.run_id\") }\n",
    )
}

/// LOW13-R-102: `#[cfg(test)] fn helper<A, B>()` has a depth-0 comma in its generic parameter list
/// and must not end prematurely before its body; the following product item must stay in product
/// text. Kills `R4_miss_fn` and `R7_drop_element_flag`.
#[test]
fn test_023_01_low13_r102_cfg_test_generic_fn_with_comma() -> R {
    let snippet = r#"
#[cfg(test)]
fn helper<A, B>(_a: A, _b: B) {
    let _ = "SELECT limit_value FROM budgets";
}
fn after_generic_fn() -> &'static str {
    "product_after_generic_fn"
}
"#;
    let kept = product(snippet)?;
    assert!(
        !kept.contains("limit_value") && !kept.contains("fn helper"),
        "#[cfg(test)] generic fn leaked into product text: {kept}"
    );
    assert!(
        kept.contains("fn after_generic_fn") && kept.contains("product_after_generic_fn"),
        "product item after #[cfg(test)] generic fn was swallowed: {kept}"
    );

    let mut all = sources()?;
    cr056_source(&mut all, "inputs.rs")?.push_str(snippet);
    audit(&all)?;

    let mut with_product_leak = sources()?;
    cr056_source(&mut with_product_leak, "inputs.rs")?.push_str(
        r#"
#[cfg(test)]
fn helper<A, B>(_a: A, _b: B) {
    let _ = "SELECT limit_value FROM budgets";
}
fn after_generic_fn() {
    let _ = "SELECT reserved_value FROM budgets";
}
"#,
    );
    cr056_refusal(
        "LOW13-R-102-generic-fn-after",
        &with_product_leak,
        "private budget access in inputs.rs: reserved_value",
    )
}

/// LOW13-R-102: a `#[cfg(test)]` item with a two-bound `where` clause has a depth-0 comma before
/// its body and must be omitted completely while keeping the following product item. Kills
/// `R7_drop_element_flag`.
#[test]
fn test_023_01_low13_r102_cfg_test_item_with_two_bound_where_clause() -> R {
    let snippet = r#"
#[cfg(test)]
impl<T> Helper<T>
where
    T: Copy,
    T: Clone,
{
    fn sql() -> &'static str {
        "SELECT used_value FROM budgets"
    }
}
fn after_where_item() -> &'static str {
    "product_after_where_item"
}
"#;
    let kept = product(snippet)?;
    assert!(
        !kept.contains("used_value") && !kept.contains("Helper<T>"),
        "#[cfg(test)] where-clause item leaked into product text: {kept}"
    );
    assert!(
        kept.contains("fn after_where_item") && kept.contains("product_after_where_item"),
        "product item after #[cfg(test)] where-clause item was swallowed: {kept}"
    );

    let mut all = sources()?;
    cr056_source(&mut all, "inputs.rs")?.push_str(snippet);
    audit(&all)?;

    let mut with_product_leak = sources()?;
    cr056_source(&mut with_product_leak, "inputs.rs")?.push_str(
        r#"
#[cfg(test)]
impl<T> Helper<T>
where
    T: Copy,
    T: Clone,
{
    fn sql() -> &'static str {
        "SELECT used_value FROM budgets"
    }
}
fn after_where_item() {
    let _ = "SELECT limit_value FROM budgets";
}
"#,
    );
    cr056_refusal(
        "LOW13-R-102-where-after",
        &with_product_leak,
        "private budget access in inputs.rs: limit_value",
    )
}

/// CR056-R-106 positive control: a star over another table whose budgets subquery names no amount stays accepted.
#[test]
fn test_023_01_cr056_r106_p3_star_of_another_table() -> R {
    let mut all = sources()?;
    cr056_source(&mut all, "inputs.rs")?.push_str(
        "\nconst CR056_R106: &str = \"SELECT * FROM runs WHERE run_id IN (SELECT scope_id FROM budgets)\";\n",
    );
    audit(&all)?;
    println!("CR056 P3: accepted");
    Ok(())
}

/// CR056-R-106: `#[cfg(test)]` on a brace-less match arm or enum variant removes that element only, never the next
/// braced product element.
#[test]
fn test_023_01_cr056_r106_cfg_test_list_element_ends_at_its_comma() -> R {
    let source = r#"fn arm(x: u8) -> &'static str {
    match x {
        #[cfg(test)]
        0 => "test arm",
        1 => { "SELECT limit_value FROM budgets" }
        _ => "after arm",
    }
}
enum Example {
    #[cfg(test)]
    OnlyInTests,
    Product { reserved_value: f64 },
    #[cfg(test)]
    #[allow(dead_code)]
    AlsoInTests(u8, u8),
    Last { after: u8 },
}
"#;
    let kept = product(source)?;
    for text in [
        "SELECT limit_value FROM budgets",
        "after arm",
        "Product { reserved_value",
        "Last { after",
    ] {
        assert!(kept.contains(text), "product text {text:?} missing: {kept}");
    }
    for text in ["test arm", "OnlyInTests", "AlsoInTests"] {
        assert!(
            !kept.contains(text),
            "test element {text:?} retained: {kept}"
        );
    }
    Ok(())
}

#[test]
fn test_023_01_cr056_r106_n16_product_arm_after_cfg_test_arm() -> R {
    let mut all = sources()?;
    cr056_source(&mut all, "inputs.rs")?.push_str(
        "\nfn bypass(x: u8) -> &'static str {\n    match x {\n        #[cfg(test)]\n        0 => \"test arm\",\n        1 => { \"SELECT limit_value FROM budgets\" }\n        _ => \"\",\n    }\n}\n",
    );
    cr056_refusal(
        "N16",
        &all,
        "private budget access in inputs.rs: limit_value",
    )
}

fn source_extra_registry_use(all: &mut [(String, String)]) -> R {
    cr056_source(all, "query_sql/read_sql.rs")?
        .push_str("\nconst EXTRA: ReadSql = ReadSql::BudgetAmounts;\n");
    Ok(())
}

/// The panic message of `guard` over `sources`, if it panics.
fn refusal(guard: fn(&[(String, String)]) -> R, sources: &[(String, String)]) -> Option<String> {
    let error = std::panic::catch_unwind(|| guard(sources)).err()?;
    error
        .downcast_ref::<String>()
        .cloned()
        .or_else(|| error.downcast_ref::<&str>().map(|s| (*s).to_owned()))
}

/// GUARD-TESTMOD (docs/cr/CR-058-source-guards-test-modules.md): both guards that read [`sources`] judge a file by how
/// its parent declares it. The same file reading a budget or writing a Task's state is refused as a product module
/// (`pub mod x;`) and not as a test module (`#[cfg(test)] mod x;`), whose file is compiled only into test builds (the
/// fixture lacks the real files, so a guard may still refuse it for them, never naming x.rs).
#[test]
fn guard_testmod_budget_guards_leave_a_test_module_file_out() -> R {
    let text = "pub fn f(tx: &Tx) {\n    let _ = \"SELECT used_value FROM budgets\";\n    tx.execute(\"UPDATE tasks SET state=?1 WHERE task_id=?2\", []);\n}\n";
    for (declared, product) in [("pub mod", true), ("#[cfg(test)]\nmod", false)] {
        let dir = tempfile::tempdir()?;
        let crates = crate::common::source_tree::declared_tree(
            dir.path(),
            "hoh-core/src/persistence/x.rs",
            declared,
            text,
        )?;
        let sources = sources_in(&crates.join("hoh-core/src/persistence"))?;
        let audit = refusal(audit, &sources).unwrap_or_default();
        assert_eq!(
            audit.contains("private budget access in x.rs"),
            product,
            "declared `{declared}`: {audit}"
        );
        let writers = refusal(consult_writers, &sources).unwrap_or_default();
        assert_eq!(
            writers.contains("(\"x.rs\""),
            product,
            "declared `{declared}`: {writers}"
        );
    }
    Ok(())
}

/// GUARD-TESTMOD fix 1 (CR-058, GTM-R-102): [`sources_in`] returns the classifier's error, naming the file, when a
/// module declaration carries a `path` attribute, and on the real tree its file set is the classifier's product files
/// of `src/persistence`.
#[test]
fn guard_testmod_budget_walker_returns_the_classifier_error_and_reads_its_product_files() -> R {
    let dir = tempfile::tempdir()?;
    let crates = crate::common::source_tree::write_tree(
        dir.path(),
        &[
            (
                "hoh-core/src/lib.rs",
                "#[cfg(test)]\n#[path = \"w.rs\"]\nmod w;\n",
            ),
            ("hoh-core/src/w.rs", "pub fn f() {}\n"),
            ("hoh-core/src/persistence/mod.rs", ""),
        ],
    )?;
    let err = sources_in(&crates.join("hoh-core/src/persistence"))
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("hoh-core/src/lib.rs:3:")
            && err.contains("path attribute")
            && err.contains("mod w"),
        "{err}"
    );
    let persistence = Path::new(env!("CARGO_MANIFEST_DIR")).join("../hoh-core/src/persistence");
    let got: Vec<_> = sources_in(&persistence)?
        .into_iter()
        .map(|(p, _)| p)
        .collect();
    let expect: Vec<_> = crate::common::source_tree::product_files(&persistence)?
        .into_iter()
        .map(|p| {
            p.strip_prefix(&persistence)
                .unwrap()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    assert_eq!(
        got, expect,
        "the budget walker reads a different set than the classifier"
    );
    Ok(())
}
