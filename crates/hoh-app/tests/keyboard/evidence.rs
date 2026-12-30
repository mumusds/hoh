//! The records that the cases of TEST-015-01..04 and TEST-016-01..04 leave in `$HOH_EVIDENCE_DIR` (CR-028 section 5,
//! "原始产物写在本检查 $HOH_EVIDENCE_DIR 下"; T07AU-R-015, T08AU-R-005):
//!
//! `<test-015-01 ...>/<path or view>/<case>/record.json` = `{"test", "path", "case", "source", "inputs", "actions",
//! "assertions": [{"what", "expected", "seen", "ok"}], "files": [{"name", "sha256", "bytes"}]}`, the raw files beside it
//! and `record.sha256`, the digest of `record.json` itself. scripts/product/evidence_gate.py judges them.
//!
//! A record is made of the values the test compared: the `assert*` macros of this module compare as std's do and note
//! what they compared, so there is no second copy to keep in step. A module that asserts for such a case imports them
//! (`use evidence::{self, assert, assert_eq}`). A case is written when it reaches its end, its whole directory by one
//! rename; one that does not reach it leaves `failed.json` instead, which the gate refuses. Nothing is kept or written
//! when no evidence directory is given, when this binary is not the TEST's, or when another check runs.
//!
//! No record holds a secret: [`secret`] names the fixture's tokens, and a case with one of them in any file is an error
//! that writes nothing. Of the environment, names only.
//!
//! This file exists twice, byte for byte (the persistence scan refuses `#[path]` and `include!`):
//! crates/hoh-app/tests/keyboard/evidence.rs and crates/hoh-client/src/tui/style_tests/evidence.rs;
//! tests/bundle/test_evidence_gate.py compares them.
#![allow(dead_code, unused_imports)] // each test binary uses a part of it

use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};
use std::cell::RefCell;
use std::collections::{BTreeMap, HashSet};
use std::fmt::Debug;
use std::path::{Path, PathBuf};

/// Each TEST with the check and the test binary that own it: the others compile and run some of the same functions.
const OWNERS: [(&str, &str, &str); 8] = [
    ("TEST-015-01", "tui-pty", "tui_matrix"),
    ("TEST-015-02", "tui-pty", "tui_matrix"),
    ("TEST-015-03", "integration", "m4t07_s5h"),
    ("TEST-015-04", "tui-pty", "tui_pty"),
    ("TEST-016-01", "tui-pty", "tui_pty"),
    ("TEST-016-02", "unit", "hoh_client"),
    ("TEST-016-03", "tui-pty", "tui_pty"),
    ("TEST-016-04", "unit", "hoh_client"),
];
/// A compared value longer than this is noted by its size, digest and beginning.
const WHOLE: usize = 16 << 10;

#[derive(Debug, Default)]
struct Case {
    root: PathBuf,
    test: String,
    path: String,
    case: String,
    source: String,
    inputs: Vec<String>,
    actions: Vec<String>,
    assertions: Vec<Value>,
    noted: HashSet<String>,
    screens: BTreeMap<String, Vec<Value>>,
    http: Vec<Value>,
    rows: Vec<Value>,
    files: BTreeMap<String, Vec<u8>>,
}

thread_local! {
    /// The open cases of this test's thread, the innermost last.
    static OPEN: RefCell<Vec<Case>> = const { RefCell::new(Vec::new()) };
    static SECRETS: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
}

fn hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

fn owned_root(test: &str) -> Option<PathBuf> {
    let (_, check, binary) = OWNERS.iter().find(|(id, ..)| *id == test)?;
    if std::env::var_os("HOH_CHECK_ID").is_some_and(|id| id != *check) {
        return None;
    }
    let exe = std::env::current_exe().ok()?;
    let name = exe.file_name()?.to_str()?;
    if !name.strip_prefix(binary)?.starts_with('-') {
        return None;
    }
    std::env::var_os("HOH_EVIDENCE_DIR")
        .filter(|root| !root.is_empty())
        .map(PathBuf::from)
}

/// `text` as a part of a file name.
pub(crate) fn plain(text: &str) -> String {
    let one = |c: char| {
        if c.is_ascii_alphanumeric() || "._-".contains(c) {
            c.to_string()
        } else if c == ' ' || c == '/' {
            "-".to_owned()
        } else {
            format!("x{:x}", u32::from(c))
        }
    };
    text.chars().map(one).collect()
}

/// An open case. [`Recording::done`] at the end of the case writes it; dropped before, it failed.
#[derive(Debug)]
#[must_use = "a case is written by done()"]
pub(crate) struct Recording(bool);

/// Opens the case `case` of `test` on `path` (or in that view). `source`: product, fixture, stub or live.
pub(crate) fn case(test: &str, path: &str, case: &str, source: &str) -> Recording {
    open(owned_root(test), test, path, case, source)
}

fn open(root: Option<PathBuf>, test: &str, path: &str, case: &str, source: &str) -> Recording {
    let Some(root) = root else {
        return Recording(false);
    };
    OPEN.with_borrow_mut(|open| {
        open.push(Case {
            root,
            test: test.to_owned(),
            path: path.to_owned(),
            case: plain(case),
            source: source.to_owned(),
            ..Case::default()
        });
    });
    Recording(true)
}

impl Recording {
    /// The case reached its end: write it.
    pub(crate) fn done(mut self) -> Result<(), String> {
        if !std::mem::take(&mut self.0) {
            return Ok(());
        }
        end()
    }

    /// Nothing came of this case (an attempt that missed its timing precondition): no record at all.
    pub(crate) fn discard(mut self) {
        if std::mem::take(&mut self.0) {
            OPEN.with_borrow_mut(Vec::pop);
        }
    }

    /// For a caller that ends the case in another function, by [`end`].
    pub(crate) fn keep_open(mut self) {
        self.0 = false;
    }
}

impl Drop for Recording {
    fn drop(&mut self) {
        if self.0 {
            fail_innermost();
        }
    }
}

/// Ends the innermost open case, if one is open, and writes it.
pub(crate) fn end() -> Result<(), String> {
    match OPEN.with_borrow_mut(Vec::pop) {
        Some(case) => {
            let name = format!("{} {} {}", case.test, case.path, case.case);
            case.write("record.json")
                .map_err(|error| format!("evidence of {name}: {error}"))
        }
        None => Ok(()),
    }
}

fn fail_innermost() {
    if let Some(case) = OPEN.with_borrow_mut(Vec::pop) {
        // The test has failed already; its own message is the one to read.
        let _ = case.write("failed.json");
    }
}

/// Every case still open did not reach its end.
pub(crate) fn abandon() {
    while OPEN.with_borrow(|open| !open.is_empty()) {
        fail_innermost();
    }
}

/// Whether a case of `test` (a prefix) is open: what only a record needs is worked out only then.
pub(crate) fn recording(test: &str) -> bool {
    OPEN.with_borrow(|open| open.last().is_some_and(|case| case.test.starts_with(test)))
}

fn note(change: impl FnOnce(&mut Case)) {
    OPEN.with_borrow_mut(|open| {
        if let Some(case) = open.last_mut() {
            change(case);
        }
    });
}

/// `value` must be in no record.
pub(crate) fn secret(value: &str) {
    if !value.is_empty() {
        SECRETS.with_borrow_mut(|all| all.push(value.to_owned()));
    }
}

/// One thing given to the case: a fixture, a configuration, a size.
pub(crate) fn input(text: impl Into<String>) {
    note(|case| case.inputs.push(text.into()));
}

/// One thing done, in order.
pub(crate) fn action(text: impl Into<String>) {
    note(|case| case.actions.push(text.into()));
}

/// Bytes written to a terminal or a host, whole when they are few.
pub(crate) fn bytes_action(what: &str, bytes: &[u8]) {
    if !recording("") {
        return;
    }
    let text = String::from_utf8_lossy(bytes);
    if text.chars().count() <= 200 {
        action(format!("{what} {text:?}"));
    } else {
        let head: String = text.chars().take(80).collect();
        let (len, sha256) = (bytes.len(), hex(bytes));
        action(format!("{what} {head:?}... ({len} bytes, sha256 {sha256})"));
    }
}

/// A raw file beside the record. A second one of the same name gets a number.
pub(crate) fn file(name: &str, bytes: impl Into<Vec<u8>>) {
    note(|case| {
        let name = plain(name);
        let mut free = name.clone();
        let mut n = 1;
        while case.files.contains_key(&free) {
            n += 1;
            free = match name.split_once('.') {
                Some((stem, rest)) => format!("{stem}-{n}.{rest}"),
                None => format!("{name}-{n}"),
            };
        }
        case.files.insert(free, bytes.into());
    });
}

/// What `label`'s terminal showed after the last action, into `<label>.screens.json`; `more` is what else is known of
/// that moment (the cursor, the offset in the raw bytes). The same screen again is not a second one.
pub(crate) fn screen(label: &str, text: &str, more: Value) {
    note(|case| {
        let after = case.actions.len();
        let rows: Vec<&str> = text.lines().collect();
        let all = case.screens.entry(plain(label)).or_default();
        if all.last().is_none_or(|last| last["rows"] != json!(rows)) {
            all.push(json!({"after_action": after, "at": more, "rows": rows}));
        }
    });
}

/// One HTTP exchange, into `http.json`. `request` is the method, the path and what matters of the body; never a header.
/// A POST is an action of the case too.
pub(crate) fn http(request: impl Into<String>, status: u16, body: &Value) {
    note(|case| {
        let request = request.into();
        if request.starts_with("POST") {
            case.actions.push(request.clone());
        }
        let after = case.actions.len();
        case.http.push(
            json!({"after_action": after, "request": request, "status": status, "body": body}),
        );
    });
}

/// The rows a read-only query of the host's database gave, into `db.json`; the same answer again is not told twice.
pub(crate) fn rows(query: &str, rows: &[Value]) {
    note(|case| {
        let after = case.actions.len();
        let query = query.split_whitespace().collect::<Vec<_>>().join(" ");
        let last = case.rows.iter().rfind(|one| one["query"] == query);
        if last.is_none_or(|last| last["rows"] != json!(rows)) {
            case.rows
                .push(json!({"after_action": after, "query": query, "rows": rows}));
        }
    });
}

fn shown(value: &(impl Debug + ?Sized)) -> Value {
    let text = format!("{value:?}");
    if text.len() <= WHOLE {
        return json!(text);
    }
    let head: String = text.chars().take(200).collect();
    json!({"bytes": text.len(), "sha256": hex(text.as_bytes()), "starts": head})
}

/// One comparison the test made: what it looked at, what it wanted, what it saw and whether that was right. Told once
/// for each action, however often a loop repeats it.
pub(crate) fn compared<S, W>(what: &str, seen: &S, wanted: &W, ok: bool)
where
    S: Debug + ?Sized,
    W: Debug + ?Sized,
{
    note(|case| {
        let what = format!("#{} {what}", case.actions.len());
        let entry = json!({"what": what, "expected": shown(wanted), "seen": shown(seen), "ok": ok});
        if case.noted.insert(entry.to_string()) {
            case.assertions.push(entry);
        }
    });
}

/// std's `assert_eq!`, noted.
macro_rules! same {
    ($seen:expr, $wanted:expr $(,)?) => {
        match (&$seen, &$wanted) {
            (seen, wanted) => {
                let ok = *seen == *wanted;
                evidence::compared(stringify!($seen), seen, wanted, ok);
                if !ok {
                    ::std::assert_eq!(*seen, *wanted);
                }
            }
        }
    };
    ($seen:expr, $wanted:expr, $($say:tt)+) => {
        match (&$seen, &$wanted) {
            (seen, wanted) => {
                let ok = *seen == *wanted;
                let what = concat!(stringify!($seen), " -- ", stringify!($($say)+));
                evidence::compared(what, seen, wanted, ok);
                if !ok {
                    ::std::assert_eq!(*seen, *wanted, $($say)+);
                }
            }
        }
    };
}

/// std's `assert_ne!`, noted.
macro_rules! differs {
    ($seen:expr, $other:expr $(, $($say:tt)*)?) => {
        match (&$seen, &$other) {
            (seen, other) => {
                let ok = *seen != *other;
                let what = concat!(stringify!($seen), " differs from ", stringify!($other));
                evidence::compared(what, seen, &evidence::Not(other), ok);
                if !ok {
                    ::std::assert_ne!(*seen, *other $(, $($say)*)?);
                }
            }
        }
    };
}

/// std's `assert!`, noted: the condition, and what it gave.
macro_rules! holds {
    ($held:expr $(,)?) => {{
        let ok: bool = $held;
        evidence::compared(stringify!($held), &ok, &true, ok);
        if !ok {
            ::std::panic!("assertion failed: {}", stringify!($held));
        }
    }};
    ($held:expr, $($say:tt)+) => {{
        let ok: bool = $held;
        let what = concat!(stringify!($held), " -- ", stringify!($($say)+));
        evidence::compared(what, &ok, &true, ok);
        if !ok {
            ::std::panic!($($say)+);
        }
    }};
}

/// Pushes `say` onto the problems of a test that collects them, unless `seen` is `wanted`; noted.
macro_rules! claim_eq {
    ($problems:expr, $seen:expr, $wanted:expr, $say:expr) => {
        match (&$seen, &$wanted) {
            (seen, wanted) => {
                let ok = *seen == *wanted;
                evidence::compared(stringify!($seen), seen, wanted, ok);
                if !ok {
                    $problems.push($say);
                }
            }
        }
    };
}

/// Pushes `say` onto the problems of a test that collects them if `wrong` holds; noted.
macro_rules! wrong_if {
    ($problems:expr, $wrong:expr, $say:expr) => {{
        let wrong: bool = $wrong;
        evidence::compared(stringify!($wrong), &wrong, &false, !wrong);
        if wrong {
            $problems.push($say);
        }
    }};
}

/// Returns the error `say` unless `seen` is `wanted`; noted.
macro_rules! fail_ne {
    ($seen:expr, $wanted:expr, $say:expr) => {
        match (&$seen, &$wanted) {
            (seen, wanted) => {
                let ok = *seen == *wanted;
                evidence::compared(stringify!($seen), seen, wanted, ok);
                if !ok {
                    return Err($say.into());
                }
            }
        }
    };
}

/// Returns the error `say` if `wrong` holds; noted.
macro_rules! fail_if {
    ($wrong:expr, $say:expr) => {{
        let wrong: bool = $wrong;
        evidence::compared(stringify!($wrong), &wrong, &false, !wrong);
        if wrong {
            return Err($say.into());
        }
    }};
}
pub(crate) use {claim_eq, fail_if, fail_ne, wrong_if};
pub(crate) use {differs as assert_ne, holds as assert, same as assert_eq};

/// How the value that must not be seen is written.
pub(crate) struct Not<'a, T: ?Sized>(pub(crate) &'a T);

impl<T: Debug + ?Sized> Debug for Not<'_, T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "not {:?}", self.0)
    }
}

impl Case {
    /// The case's directory, whole or not at all: made beside its place and renamed there. A second record of the same
    /// case finds the place taken.
    fn write(mut self, name: &str) -> Result<(), String> {
        for (label, screens) in std::mem::take(&mut self.screens) {
            self.files.insert(
                format!("{label}.screens.json"),
                json!(screens).to_string().into(),
            );
        }
        if !self.http.is_empty() {
            let http = json!(self.http).to_string();
            self.files.insert("http.json".to_owned(), http.into());
        }
        if !self.rows.is_empty() {
            let rows = json!(self.rows).to_string();
            self.files.insert("db.json".to_owned(), rows.into());
        }
        let files: Vec<Value> = self
            .files
            .iter()
            .map(|(name, bytes)| json!({"name": name, "sha256": hex(bytes), "bytes": bytes.len()}))
            .collect();
        let record = json!({
            "test": self.test, "path": self.path, "case": self.case, "source": self.source,
            "inputs": self.inputs, "actions": self.actions, "assertions": self.assertions,
            "files": files,
        });
        let record = serde_json::to_vec_pretty(&record).map_err(|e| e.to_string())?;
        let digest = format!("{}\n", hex(&record));
        self.files.insert(name.to_owned(), record);
        self.files
            .insert("record.sha256".to_owned(), digest.into_bytes());
        self.refuse_secrets()?;
        let parent = self.root.join(self.test.to_lowercase()).join(&self.path);
        let at = parent.join(&self.case);
        let new = parent.join(format!(".{}.{}.new", self.case, std::process::id()));
        self.place(&parent, &new, &at).map_err(|error| {
            let _ = std::fs::remove_dir_all(&new);
            format!("{}: {error}", at.display())
        })
    }

    fn place(&self, parent: &Path, new: &Path, at: &Path) -> std::io::Result<()> {
        std::fs::create_dir_all(parent)?;
        std::fs::create_dir(new)?;
        for (name, bytes) in &self.files {
            std::fs::write(new.join(name), bytes)?;
        }
        std::fs::rename(new, at)
    }

    /// The error names the file, never the value.
    fn refuse_secrets(&self) -> Result<(), String> {
        SECRETS.with_borrow(|secrets| {
            for (name, bytes) in &self.files {
                let text = String::from_utf8_lossy(bytes);
                if secrets.iter().any(|secret| text.contains(secret.as_str())) {
                    return Err(format!("{name} holds a token of the fixture"));
                }
            }
            Ok(())
        })
    }
}

/// The recorder itself. Its cases have their own root; no TEST-015 or TEST-016 name.
mod recorder_tests {
    use super::super::evidence::{self, assert, assert_eq, assert_ne};
    use serde_json::{Value, json};
    use std::path::Path;

    type R = Result<(), Box<dyn std::error::Error>>;

    fn read(at: &Path) -> Result<Value, Box<dyn std::error::Error>> {
        Ok(serde_json::from_slice(&std::fs::read(at)?)?)
    }

    fn open(root: &Path, case: &str) -> evidence::Recording {
        evidence::open(
            Some(root.to_owned()),
            "TEST-000-01",
            "view",
            case,
            "fixture",
        )
    }

    #[test]
    fn t07au_r015_a_record_holds_the_values_that_were_compared() -> R {
        let root = tempfile::tempdir()?;
        let case = open(root.path(), "compared");
        evidence::input("a fixture");
        let draft = "seen-draft".to_owned();
        evidence::bytes_action("keys", b"\x10");
        for _ in 0..3 {
            assert_eq!(draft, "seen-draft", "told {} times", 3);
        }
        assert!(draft.starts_with("seen"));
        assert_ne!(draft, "other");
        let mut problems: Vec<&str> = Vec::new();
        claim_eq!(problems, 2, 1 + 1, "two");
        wrong_if!(problems, draft.is_empty(), "empty");
        let returned = |n: u32| -> Result<(), String> {
            fail_ne!(n, 3, "not three");
            fail_if!(n > 4, "over 4");
            Ok(())
        };
        returned(3)?;
        ::std::assert_eq!(problems, [""; 0]);
        evidence::screen("pane", "one\ntwo", json!({"cursor": [0, 1]}));
        evidence::http("GET /v1/runs", 200, &json!({"items": []}));
        evidence::file("pane.pty.bin", b"raw".to_vec());
        evidence::file("pane.pty.bin", b"raw again".to_vec());
        case.done()?;
        let at = root.path().join("test-000-01/view/compared");
        let record = read(&at.join("record.json"))?;
        ::std::assert_eq!(record["inputs"], json!(["a fixture"]));
        ::std::assert_eq!(record["actions"], json!(["keys \"\\u{10}\""]));
        let said: Vec<(&str, &str)> = record["assertions"]
            .as_array()
            .ok_or("assertions")?
            .iter()
            .map(|a| {
                (
                    a["expected"].as_str().unwrap_or(""),
                    a["seen"].as_str().unwrap_or(""),
                )
            })
            .collect();
        ::std::assert_eq!(
            said,
            [
                ("\"seen-draft\"", "\"seen-draft\""),
                ("true", "true"),
                ("not \"other\"", "\"seen-draft\""),
                ("2", "2"),
                ("false", "false"),
                ("3", "3"),
                ("false", "false"),
            ]
        );
        let mut names = Vec::new();
        for file in record["files"].as_array().ok_or("files")? {
            let name = file["name"].as_str().ok_or("name")?;
            let bytes = std::fs::read(at.join(name))?;
            ::std::assert_eq!(file["bytes"], bytes.len());
            ::std::assert_eq!(file["sha256"], evidence::hex(&bytes));
            names.push(name);
        }
        let all = [
            "http.json",
            "pane-2.pty.bin",
            "pane.pty.bin",
            "pane.screens.json",
        ];
        ::std::assert_eq!(names, all);
        ::std::assert_eq!(
            std::fs::read_to_string(at.join("record.sha256"))?.trim(),
            evidence::hex(&std::fs::read(at.join("record.json"))?)
        );
        // A second record of the same case is refused, and the first stays.
        let again = open(root.path(), "compared");
        ::std::assert!(again.done().is_err());
        ::std::assert_eq!(read(&at.join("record.json"))?, record);
        ::std::assert_eq!(std::fs::read_dir(at.parent().ok_or("parent")?)?.count(), 1);
        Ok(())
    }

    #[test]
    fn t07au_r015_a_failed_comparison_fails_the_test_and_leaves_no_record() -> R {
        let root = tempfile::tempdir()?;
        let failed = std::panic::catch_unwind(|| {
            let _case = open(root.path(), "failed");
            assert_eq!(1 + 1, 3, "the sum");
        });
        ::std::assert!(failed.is_err());
        let failed = std::panic::catch_unwind(|| {
            assert!(1 > 2, "the order");
        });
        ::std::assert!(failed.is_err());
        let mut problems = Vec::new();
        claim_eq!(problems, 4, 5, "four");
        wrong_if!(problems, 4 < 5, "less");
        ::std::assert_eq!(problems, ["four", "less"]);
        let returned = |n: u32| -> Result<(), String> {
            fail_ne!(n, 4, "not four");
            fail_if!(n < 5, "less");
            Ok(())
        };
        ::std::assert_eq!(returned(5), Err("not four".to_owned()));
        ::std::assert_eq!(returned(4), Err("less".to_owned()));
        let at = root.path().join("test-000-01/view/failed");
        ::std::assert!(!at.join("record.json").exists());
        let kept = read(&at.join("failed.json"))?;
        ::std::assert_eq!(kept["assertions"][0]["ok"], false);
        ::std::assert_eq!(kept["assertions"][0]["seen"], "2");
        Ok(())
    }

    #[test]
    fn t07au_r015_a_case_with_a_token_in_any_file_is_not_written() -> R {
        let root = tempfile::tempdir()?;
        evidence::secret("tok-7f3a");
        for (n, plant) in [
            (|| evidence::action("GET with tok-7f3a")) as fn(),
            || evidence::file("raw.bin", b"\xffpty tok-7f3a".to_vec()),
            || evidence::http("GET /", 200, &json!({"token": "tok-7f3a"})),
            || evidence::compared("seen", "tok-7f3a", "", true),
        ]
        .into_iter()
        .enumerate()
        {
            let case = open(root.path(), &format!("planted-{n}"));
            plant();
            let refused = case.done().expect_err("a planted token is refused");
            ::std::assert!(refused.contains("holds a token"), "{refused}");
            ::std::assert!(!refused.contains("tok-7f3a"));
        }
        ::std::assert!(!root.path().join("test-000-01").exists());
        Ok(())
    }

    #[test]
    fn t07au_r015_nothing_is_kept_or_written_without_an_evidence_directory() -> R {
        let case = evidence::open(None, "TEST-000-01", "view", "none", "fixture");
        evidence::action("one");
        assert_eq!(1, 1);
        ::std::assert!(!evidence::recording(""));
        Ok(case.done()?)
    }
}
