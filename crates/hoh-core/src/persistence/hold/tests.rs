//! docs/adr/ADR-031.md correction D against a real store: the only events insert and its write intents (test plan
//! "停住之后的写入口" (1)), Held in the writer's answer (2), the backstop trigger and the scans that keep every events
//! insert in the insert function and every by-run read of a Record kind on `hold::of_run`.

use crate::kinds::{EventKind, ProducedEventKind};
use crate::persistence::writer::{self, Ctx};
use crate::persistence::{
    Change, Commit, Intent, NewEvent, NewOutbox, Options, PersistError, RunTarget, StateCas, Store,
    SubmitCommand, selftest,
};
use crate::protocol::RunState;
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn open(dir: &tempfile::TempDir) -> R<(Store, PathBuf)> {
    let path = dir.path().join(".hoh/state.db");
    let options = Options {
        wal_probe: Some(selftest::test_probe(None)),
        ..Options::new(crate::spawn::Direct::shared())
    };
    Ok((Store::open(&path, options)?, path))
}

/// Run R of project p1 in `state`, revision 1, with no event yet.
fn world(path: &Path, state: &str) -> R {
    Connection::open(path)?.execute_batch(&format!(
        "INSERT INTO projects(project_id, repo_path, created_at) VALUES ('p1', '/repo', '2026-11-15T00:00:00Z');
         INSERT INTO runs(run_id, project_id, state, mode, revision, created_at, blocked_reason) VALUES
           ('R', 'p1', '{state}', 'AUTO', 1, '2026-11-15T00:00:00Z',
            CASE WHEN '{state}' = 'BLOCKED' THEN 'BLOCKED_AUTH' END);"
    ))?;
    Ok(())
}

fn event(id: &str, run: Option<&str>, kind: ProducedEventKind, intent: Intent) -> NewEvent {
    NewEvent {
        project_id: "p1".to_owned(),
        event_id: id.to_owned(),
        run_id: run.map(str::to_owned),
        kind,
        payload: json!({"n": id}),
        intent,
    }
}

/// R's revision now.
fn revision(path: &Path) -> R<i64> {
    Ok(Connection::open(path)?.query_row(
        "SELECT revision FROM runs WHERE run_id = 'R'",
        [],
        |r| r.get(0),
    )?)
}

/// R moved to `to` by a commit with one event of its own: its stop, published by its run.result.
async fn enter(store: &Store, path: &Path, to: RunState, id: &str) -> R {
    store
        .commit(Commit {
            cas: vec![StateCas {
                id: "R".to_owned(),
                expected_revision: revision(path)?,
                change: Change::Run(to),
            }],
            events: vec![event(
                id,
                Some("R"),
                ProducedEventKind::RunStarted,
                Intent::Progress,
            )],
            ..Commit::default()
        })
        .await?;
    Ok(())
}

/// An event as stored: (seq, event_id, run_id, kind, payload).
type Row = (i64, String, Option<String>, String, Value);

/// Every event.
fn events(path: &Path) -> R<Vec<Row>> {
    let conn = Connection::open(path)?;
    let mut statement =
        conn.prepare("SELECT seq, event_id, run_id, kind, payload_json FROM events ORDER BY seq")?;
    let rows = statement.query_map([], |r| {
        Ok((
            r.get(0)?,
            r.get(1)?,
            r.get(2)?,
            r.get(3)?,
            serde_json::from_str(&r.get::<_, String>(4)?).unwrap_or(Value::Null),
        ))
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// R's latest event's kind and payload state.
fn latest(path: &Path) -> R<(String, Option<String>)> {
    Ok(Connection::open(path)?.query_row(
        "SELECT kind, json_extract(payload_json, '$.state') FROM events WHERE run_id = 'R' ORDER BY seq DESC LIMIT 1",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?)
}

fn stopped(path: &Path) -> R<Option<RunState>> {
    Ok(super::stopped(&Connection::open(path)?, "R")?)
}

/// The legal way into each state of G (and the stay states): from where, through where.
fn path_to(state: RunState) -> (&'static str, Vec<RunState>) {
    match state {
        RunState::Cancelled => ("RUNNING", vec![RunState::CancelRequested, state]),
        RunState::Paused => ("RUNNING", vec![RunState::PauseRequested, state]),
        _ => ("VERIFYING", vec![state]),
    }
}

/// R stopped in `state` (published), in a fresh store.
async fn stopped_world(dir: &tempfile::TempDir, state: RunState) -> R<(Store, PathBuf)> {
    let (store, path) = open(dir)?;
    let (from, through) = path_to(state);
    world(&path, from)?;
    if state == RunState::Blocked {
        // A BLOCKED run has its reason recorded before it moves (blockers.rs).
        Connection::open(&path)?
            .execute_batch("UPDATE runs SET blocked_reason = 'BLOCKED_AUTH' WHERE run_id = 'R'")?;
    }
    for (n, to) in through.into_iter().enumerate() {
        enter(&store, &path, to, &format!("move-{n}")).await?;
    }
    use crate::lifecycle::Lifecycle as _;
    assert_eq!(
        latest(&path)?,
        ("run.result".to_owned(), Some(state.as_str().to_owned()))
    );
    Ok((store, path))
}

const G: [RunState; 4] = [
    RunState::Completed,
    RunState::Failed,
    RunState::Cancelled,
    RunState::Incomplete,
];

#[tokio::test]
async fn a_stopped_runs_progress_is_held_with_nothing_of_its_transaction_written() -> R {
    // (1) and (2): Progress of a run stopped in G — an event and an outbox row in one commit — is refused by the insert
    // function; the transaction rolls back and the caller gets Held, the run and its state named.
    for state in G {
        let dir = tempfile::tempdir()?;
        let (store, path) = stopped_world(&dir, state).await?;
        assert_eq!(stopped(&path)?, Some(state));
        let before = events(&path)?;
        let refused = store
            .commit(Commit {
                events: vec![event(
                    "progress",
                    Some("R"),
                    ProducedEventKind::AttemptCreated,
                    Intent::Progress,
                )],
                outbox: vec![NewOutbox {
                    message_id: "m1".to_owned(),
                    event: 0,
                    run_id: Some("R".to_owned()),
                    recipient_role: "commander".to_owned(),
                    role_epoch: 1,
                    payload: json!({}),
                }],
                ..Commit::default()
            })
            .await;
        match refused {
            Err(PersistError::Held { run, state: held }) => {
                assert_eq!((run.as_str(), held), ("R", state));
            }
            other => panic!("{state:?}: {other:?}"),
        }
        assert_eq!(events(&path)?, before, "{state:?}");
        let outbox: i64 =
            Connection::open(&path)?.query_row("SELECT count(*) FROM outbox", [], |r| r.get(0))?;
        assert_eq!(outbox, 0, "{state:?}");
        // The project's events are not the run's: written as they are.
        store
            .commit(Commit {
                events: vec![event(
                    "project",
                    None,
                    ProducedEventKind::TeamConfigured,
                    Intent::Progress,
                )],
                ..Commit::default()
            })
            .await?;
        assert_eq!(stopped(&path)?, Some(state));
    }
    Ok(())
}

#[tokio::test]
async fn a_stopped_runs_records_are_written_project_scoped_and_it_stays_stopped() -> R {
    // (1): every kind of RECORD_KINDS as a Record of a stopped run: run_id null, the run in the payload, the id kept;
    // the run's latest event is still its run.result. A Record of another kind, or naming another run, is refused.
    for state in G {
        let dir = tempfile::tempdir()?;
        let (store, path) = stopped_world(&dir, state).await?;
        for kind in super::RECORD_KINDS {
            let id = format!("record/{kind}");
            store
                .commit(Commit {
                    events: vec![event(&id, Some("R"), kind, Intent::Record)],
                    ..Commit::default()
                })
                .await?;
            let written = events(&path)?
                .into_iter()
                .find(|(_, event_id, ..)| *event_id == id)
                .ok_or("not written")?;
            assert_eq!(written.2, None, "{kind}");
            assert_eq!(written.3, kind.as_str());
            assert_eq!(written.4, json!({"n": id, "run_id": "R"}), "{kind}");
            assert_eq!(stopped(&path)?, Some(state), "{kind}");
        }
        let before = events(&path)?;
        let other_kind = store
            .commit(Commit {
                events: vec![event(
                    "x",
                    Some("R"),
                    ProducedEventKind::AttemptCreated,
                    Intent::Record,
                )],
                ..Commit::default()
            })
            .await;
        assert!(
            matches!(other_kind, Err(PersistError::IntegrityViolation(_))),
            "{other_kind:?}"
        );
        let mut naming = event(
            "y",
            Some("R"),
            ProducedEventKind::RunnerDiagnostic,
            Intent::Record,
        );
        naming.payload = json!({"run_id": "OTHER"});
        let other_run = store
            .commit(Commit {
                events: vec![naming],
                ..Commit::default()
            })
            .await;
        assert!(
            matches!(other_run, Err(PersistError::IntegrityViolation(_))),
            "{other_run:?}"
        );
        assert_eq!(events(&path)?, before);
    }
    Ok(())
}

#[tokio::test]
async fn records_of_a_run_not_stopped_stay_its_own() -> R {
    // A Record is a run's event like any other while the run has not stopped.
    let dir = tempfile::tempdir()?;
    let (store, path) = open(&dir)?;
    world(&path, "RUNNING")?;
    store
        .commit(Commit {
            events: vec![event(
                "d",
                Some("R"),
                ProducedEventKind::RunnerDiagnostic,
                Intent::Record,
            )],
            ..Commit::default()
        })
        .await?;
    let written = events(&path)?;
    assert_eq!(written[0].2.as_deref(), Some("R"));
    assert_eq!(written[0].4, json!({"n": "d"}));
    Ok(())
}

/// A CancelRun of R at `revision`.
fn cancel(revision: i64) -> SubmitCommand {
    SubmitCommand {
        command_id: "c-cancel".to_owned(),
        idempotency_key: "k-cancel".to_owned(),
        kind: "CancelRun".to_owned(),
        run_id: "R".to_owned(),
        expected_revision: revision,
        payload: json!({}),
        payload_sha256: format!("{:064}", 9),
        target: RunTarget::To(RunState::CancelRequested),
        event: event(
            "e-cancel",
            Some("R"),
            ProducedEventKind::RunCancelRequested,
            Intent::Progress,
        ),
        outbox: None,
    }
}

#[tokio::test]
async fn a_command_of_a_stopped_incomplete_run_is_written_and_none_is_accepted_for_an_ended_one()
-> R {
    // (1): a command accepted for a stopped INCOMPLETE run writes the run's events as they are (CancelRun leaves G by
    // its compare-and-set; a command that keeps the run in G is the command's too, `temp.command_run`).
    let dir = tempfile::tempdir()?;
    let (store, path) = stopped_world(&dir, RunState::Incomplete).await?;
    store.submit_command(cancel(revision(&path)?)).await?;
    let last = events(&path)?.pop().ok_or("no event")?;
    assert_eq!(
        (last.1.as_str(), last.2.as_deref()),
        ("e-cancel", Some("R"))
    );
    // In the command's own transaction, its run is the command's even while stopped: an event of it in G is written,
    // and the run, moved by the command (E3, M2T13R-02), ends it with its result.
    let dir = tempfile::tempdir()?;
    let (store, path) = stopped_world(&dir, RunState::Incomplete).await?;
    drop(store);
    let mut conn = Connection::open(&path)?;
    let ctx = Ctx::quiet();
    let tx = writer::begin(&mut conn, &ctx)?;
    super::command(&tx, "R")?;
    let current = revision(&path)?;
    writer::write(
        &tx,
        &Commit {
            cas: vec![StateCas {
                id: "R".to_owned(),
                expected_revision: current,
                change: Change::Touch(writer::Entity::Run),
            }],
            events: vec![event(
                "commanded",
                Some("R"),
                ProducedEventKind::InputAccepted,
                Intent::Progress,
            )],
            ..Commit::default()
        },
        &ctx,
    )?;
    writer::commit(tx, &ctx)?;
    let all = events(&path)?;
    assert_eq!(
        all.iter()
            .rev()
            .take(2)
            .map(|e| e.3.as_str())
            .collect::<Vec<_>>(),
        ["run.result", "input.accepted"]
    );
    // A command's run that has ended is an IntegrityViolation at the commit, and nothing of it is written.
    for state in [RunState::Completed, RunState::Failed, RunState::Cancelled] {
        let dir = tempfile::tempdir()?;
        let (store, path) = stopped_world(&dir, state).await?;
        drop(store);
        let before = events(&path)?;
        let mut conn = Connection::open(&path)?;
        let tx = writer::begin(&mut conn, &ctx)?;
        super::command(&tx, "R")?;
        writer::insert_event(
            &tx,
            &event(
                "commanded",
                Some("R"),
                ProducedEventKind::InputAccepted,
                Intent::Progress,
            ),
        )?;
        let refused = writer::commit(tx, &ctx);
        assert!(
            matches!(refused, Err(PersistError::IntegrityViolation(_))),
            "{state:?}: {refused:?}"
        );
        assert_eq!(events(&path)?, before);
    }
    Ok(())
}

#[tokio::test]
async fn the_commit_that_stops_and_a_direct_move_from_a_stay_state_are_not_held() -> R {
    // (1): the commit entering G writes its own events (its compare-and-set comes first, and the run's latest event is
    // not yet its result); a stay state with its result published moves straight to FAILED with an event, its
    // result then FAILED's; after it the run is stopped and its progress Held. A stopped INCOMPLETE run is in G: a
    // writer that is not its command does not move it (M2T13R-100, ADR-031's record, review round 2).
    let dir = tempfile::tempdir()?;
    let (store, path) = stopped_world(&dir, RunState::Incomplete).await?;
    let before = events(&path)?;
    let refused = store
        .commit(Commit {
            cas: vec![StateCas {
                id: "R".to_owned(),
                expected_revision: revision(&path)?,
                change: Change::Run(RunState::Failed),
            }],
            events: vec![event(
                "to-failed",
                Some("R"),
                ProducedEventKind::RunStarted,
                Intent::Progress,
            )],
            ..Commit::default()
        })
        .await;
    assert!(
        matches!(refused, Err(PersistError::Held { .. })),
        "INCOMPLETE: {refused:?}"
    );
    assert_eq!(events(&path)?, before);
    assert_eq!(stopped(&path)?, Some(RunState::Incomplete));
    for state in [RunState::Blocked, RunState::Paused] {
        let dir = tempfile::tempdir()?;
        let (store, path) = stopped_world(&dir, state).await?;
        enter(&store, &path, RunState::Failed, "to-failed").await?;
        let all = events(&path)?;
        let n = all.len();
        assert_eq!(all[n - 2].1, "to-failed", "{state:?}");
        assert_eq!(
            (all[n - 1].3.as_str(), all[n - 1].4["state"].as_str()),
            ("run.result", Some("FAILED")),
            "{state:?}"
        );
        let refused = store
            .commit(Commit {
                events: vec![event(
                    "late",
                    Some("R"),
                    ProducedEventKind::AttemptCreated,
                    Intent::Progress,
                )],
                ..Commit::default()
            })
            .await;
        assert!(
            matches!(refused, Err(PersistError::Held { .. })),
            "{state:?}: {refused:?}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn paused_blocked_and_runs_with_no_result_are_not_stopped() -> R {
    // G has no PAUSED or BLOCKED: their published results hold nothing back (the ninth draft's scope). A run that
    // stopped before run.result existed, or one SQL put into G, has no result: not stopped either.
    for state in [RunState::Paused, RunState::Blocked] {
        let dir = tempfile::tempdir()?;
        let (store, path) = stopped_world(&dir, state).await?;
        assert_eq!(stopped(&path)?, None);
        store
            .commit(Commit {
                events: vec![event(
                    "after",
                    Some("R"),
                    ProducedEventKind::AttemptCreated,
                    Intent::Progress,
                )],
                ..Commit::default()
            })
            .await?;
        assert_eq!(latest(&path)?.0, ProducedEventKind::AttemptCreated.as_str());
    }
    for state in ["COMPLETED", "FAILED", "CANCELLED", "INCOMPLETE"] {
        let dir = tempfile::tempdir()?;
        let (store, path) = open(&dir)?;
        world(&path, state)?;
        assert_eq!(stopped(&path)?, None);
        store
            .commit(Commit {
                events: vec![event(
                    "after",
                    Some("R"),
                    ProducedEventKind::AttemptCreated,
                    Intent::Progress,
                )],
                ..Commit::default()
            })
            .await?;
    }
    Ok(())
}

#[tokio::test]
async fn raw_sql_around_the_insert_function_meets_the_backstop_trigger() -> R {
    // The writer connection's TEMP trigger refuses an event of a stopped run that is not its result nor a command's:
    // SQL that bypasses the insert function (which the scan below also forbids).
    let dir = tempfile::tempdir()?;
    let (store, path) = stopped_world(&dir, RunState::Completed).await?;
    drop(store);
    let conn = Connection::open(&path)?;
    super::install(&conn)?;
    let insert = |id: &str, kind: &str| {
        conn.execute(
            "INSERT INTO events(project_id, event_id, run_id, kind, payload_json, created_at) \
             VALUES ('p1', ?1, 'R', ?2, '{}', '2026-11-15T00:00:00Z')",
            params![id, kind],
        )
    };
    let refused = insert("raw", ProducedEventKind::AttemptCreated.as_str());
    assert!(
        refused
            .as_ref()
            .is_err_and(|e| e.to_string().contains(super::RUN_STOPPED)),
        "{refused:?}"
    );
    // A command's run is let through.
    conn.execute("INSERT INTO temp.command_run(run_id) VALUES ('R')", [])?;
    insert("commanded", "input.accepted")?;
    Ok(())
}

/// The workspace's product sources (hoh-core, hoh-app, hoh-agents and hoh-client), test files and inline test modules
/// left out: (path, text). Fails when a source holds a character no Rust token holds ([`unknown_characters`]).
fn product_sources() -> R<Vec<(PathBuf, String)>> {
    product_sources_in(&Path::new(env!("CARGO_MANIFEST_DIR")).join(".."))
}

/// [`product_sources`] of the workspace whose `crates/` directory is `crates` (a fixture tree in the guards' own tests).
fn product_sources_in(crates: &Path) -> R<Vec<(PathBuf, String)>> {
    let mut found = Vec::new();
    for krate in ["hoh-core", "hoh-app", "hoh-agents", "hoh-client"] {
        // Test code is left out by the guards' one classifier (CR-058): `tests.rs`, the files of the modules declared
        // under `#[cfg(test)]` and everything under their directories.
        for path in crate::source_tree::product_files(&crates.join(krate).join("src"))? {
            let text = std::fs::read_to_string(&path)?;
            // The guards read no source with a character no Rust token holds (M4T06S2-500): they refuse it.
            let unknown =
                unknown_characters(&path.display().to_string(), &text, &rust_tokens(&text));
            if !unknown.is_empty() {
                return Err(unknown.join("\n").into());
            }
            found.push((path, product_view(&text)));
        }
    }
    found.sort();
    Ok(found)
}

/// Skip a Rust comment or literal starting at `i`, or `None` when `i` is ordinary code.
/// A fault (reserved prefix, guarded string, unterminated literal or block comment) is not a skip:
/// the classifier reports that fault on its token stream, and this scanner only asks whether the
/// bytes at `i` hide text. It is not part of the classifier. The classifier reads one token stream
/// and must not re-scan raw text through this function (DC-GTM-3).
fn skip_rust_literal_or_comment(text: &str, i: usize) -> Option<usize> {
    // A fault is not a skip. `Option`'s default is `None`, so the error is not turned into "read to the end".
    crate::source_tree::lex_skip(text, i).unwrap_or_default()
}

/// The product part of one source file as the source guards read it: from its inline test module on, the
/// `#[cfg(test)]` items are left out and any product item after them stays (M4T06S1-106: the view used to end at the
/// test module); and the lines that start with a comment are left out. Both read the code through
/// [`skip_rust_literal_or_comment`] in this module: a test-module header or a `//` inside a string literal is text,
/// not code.
fn product_view(text: &str) -> String {
    let product = match code_find(text, "#[cfg(test)]\nmod tests {") {
        Some(at) => format!(
            "{}{}",
            &text[..at],
            strip_cfg_items(&text[at..], &["cfg(test)"])
        ),
        None => text.to_owned(),
    };
    // Code only: comments that name the SQL are not SQL.
    let mut line_comments = std::collections::BTreeSet::new();
    let mut i = 0;
    while i < product.len() {
        match skip_rust_literal_or_comment(&product, i) {
            Some(next) => {
                if product[i..].starts_with("//") {
                    line_comments.insert(i);
                }
                i = next;
            }
            None => i += product[i..].chars().next().map_or(1, char::len_utf8),
        }
    }
    let mut start = 0;
    let mut kept = Vec::new();
    for raw in product.split_inclusive('\n') {
        let line = raw.strip_suffix('\n').unwrap_or(raw);
        let line = line.strip_suffix('\r').unwrap_or(line);
        if !line_comments.contains(&(start + (line.len() - line.trim_start().len()))) {
            kept.push(line);
        }
        start += raw.len();
    }
    kept.join("\n")
}

/// The byte offset of the first `needle` in `text` that starts in code: never inside a literal or a comment.
fn code_find(text: &str, needle: &str) -> Option<usize> {
    let mut i = 0;
    while i < text.len() {
        if let Some(next) = skip_rust_literal_or_comment(text, i) {
            i = next;
            continue;
        }
        if text[i..].starts_with(needle) {
            return Some(i);
        }
        i += text[i..].chars().next().map_or(1, char::len_utf8);
    }
    None
}

/// Find the matching closing brace index for the `{` at `open`, skipping literals and comments.
fn matching_brace(text: &str, open: usize) -> Option<usize> {
    let b = text.as_bytes();
    let n = b.len();
    let mut i = open;
    let mut depth = 0usize;
    while i < n {
        if let Some(next) = skip_rust_literal_or_comment(text, i) {
            i = next;
            continue;
        }
        match b[i] {
            b'{' => depth += 1,
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
        i += 1;
    }
    None
}

/// Replace all items, enum variants, match arms, and statements annotated directly with
/// `#[cfg(debug_assertions)]` or `#[cfg(test)]` with spaces (preserving newlines).
/// This produces the exact release-compiled view of a Rust source file.
fn strip_cfg_debug_items(text: &str) -> String {
    strip_cfg_items(text, &["cfg(debug_assertions)", "cfg(test)"])
}

/// Replace all items, enum variants, match arms, and statements annotated directly with one of `cfgs` (each written
/// without whitespace, e.g. `cfg(test)`) with spaces (preserving newlines).
fn strip_cfg_items(text: &str, cfgs: &[&str]) -> String {
    let b = text.as_bytes();
    let n = b.len();
    let mut out = Vec::with_capacity(n);
    let mut i = 0usize;

    let parse_attr = |pos: usize| -> Option<(usize, String)> {
        if pos + 1 >= n || b[pos] != b'#' || b[pos + 1] != b'[' {
            return None;
        }
        let mut j = pos + 2;
        let mut depth = 1usize;
        while j < n && depth > 0 {
            if let Some(next) = skip_rust_literal_or_comment(text, j) {
                j = next;
                continue;
            }
            match b[j] {
                b'[' => depth += 1,
                b']' => depth -= 1,
                _ => {}
            }
            j += 1;
        }
        if depth != 0 {
            return None;
        }
        let compact: String = text[pos + 2..j - 1]
            .chars()
            .filter(|c| !c.is_whitespace())
            .collect();
        Some((j, compact))
    };

    while i < n {
        if let Some(next) = skip_rust_literal_or_comment(text, i) {
            out.extend_from_slice(&b[i..next]);
            i = next;
            continue;
        }
        if let Some((after_attr, compact)) = parse_attr(i)
            && cfgs.contains(&compact.as_str())
        {
            let start = i;
            let mut j = after_attr;
            // Skip whitespace, comments, and any stacked attributes (`#[derive(...)]`, etc.).
            loop {
                while j < n && b[j].is_ascii_whitespace() {
                    j += 1;
                }
                if let Some(next) = skip_rust_literal_or_comment(text, j)
                    && (b[j] == b'/')
                {
                    j = next;
                    continue;
                }
                if let Some((next, _)) = parse_attr(j) {
                    j = next;
                    continue;
                }
                break;
            }
            // Detect whether this is a block-owning item (`fn`, `struct`, `enum`, `impl`, `mod`, `trait`).
            let item_head = text[j..].trim_start();
            let is_named_item = [
                "pub ", "pub(", "async ", "unsafe ", "const ", "fn ", "struct ", "enum ", "impl",
                "mod ", "trait ",
            ]
            .iter()
            .any(|kw| item_head.starts_with(kw))
                && !item_head.starts_with("pub use ");

            let mut paren = 0usize;
            let mut bracket = 0usize;
            let mut brace = 0usize;
            while j < n {
                if let Some(next) = skip_rust_literal_or_comment(text, j) {
                    j = next;
                    continue;
                }
                match b[j] {
                    b'(' => paren += 1,
                    b')' => paren = paren.saturating_sub(1),
                    b'[' => bracket += 1,
                    b']' => bracket = bracket.saturating_sub(1),
                    b'{' => brace += 1,
                    b'}' => {
                        if paren == 0 && bracket == 0 && brace == 0 {
                            // End of enclosing block (match arm / variant without trailing comma).
                            break;
                        }
                        brace -= 1;
                        if paren == 0 && bracket == 0 && brace == 0 {
                            j += 1;
                            // Optional trailing comma after a `{ ... }` match arm.
                            let mut k = j;
                            while k < n && b[k].is_ascii_whitespace() {
                                k += 1;
                            }
                            if k < n && b[k] == b',' {
                                j = k + 1;
                            }
                            break;
                        }
                    }
                    b';' if paren == 0 && bracket == 0 && brace == 0 => {
                        j += 1;
                        break;
                    }
                    b',' if !is_named_item && paren == 0 && bracket == 0 && brace == 0 => {
                        j += 1;
                        break;
                    }
                    _ => {}
                }
                j += 1;
            }
            for &ch in &b[start..j] {
                out.push(if ch == b'\n' { b'\n' } else { b' ' });
            }
            i = j;
            continue;
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8(out).expect("valid utf-8 preserved")
}

/// Extract a named item's full text (`struct Name { ... }`, `enum Name { ... }`, `impl... Name... { ... }`), found in
/// code: never in a literal or comment.
fn legacy_braced_item<'a>(text: &'a str, needle: &str) -> Option<&'a str> {
    let start = code_find(text, needle)?;
    let open = start + text[start..].find('{')?;
    let close = matching_brace(text, open)?;
    Some(&text[start..=close])
}

/// The body of function `name` in `text` (from its `fn` to the matching close brace), found in code: never in a
/// literal or comment.
fn legacy_body<'a>(text: &'a str, name: &str) -> Option<&'a str> {
    let start = code_find(text, &format!("fn {name}("))?;
    let open = start + text[start..].find('{')?;
    let close = matching_brace(text, open)?;
    Some(&text[start..=close])
}

/// Whether `text` contains a struct-literal construction `ident { ... }` (ignoring `struct ident`).
fn legacy_has_struct_literal(text: &str, ident: &str) -> bool {
    let mut cursor = 0;
    while let Some(rel) = text[cursor..].find(ident) {
        let at = cursor + rel;
        cursor = at + ident.len();
        if at > 0
            && (text.as_bytes()[at - 1].is_ascii_alphanumeric() || text.as_bytes()[at - 1] == b'_')
        {
            continue;
        }
        let before = text[..at].trim_end();
        if before.ends_with("struct") || before.ends_with("->") || before.ends_with("impl") {
            continue;
        }
        if text[cursor..].trim_start().starts_with('{') {
            return true;
        }
    }
    false
}

// low12 keeps the original text checks as a conservative backstop: even their comment/literal refusals must
// remain refusals. The token pass below adds coverage; it does not replace a legacy refusal with an acceptance.

/// An item starting with `needle` tokens, through its body. Delimiters in comments/literals or in an argument group
/// cannot open its body (M4T06S1-200). Return the original byte slice, for the existing SQL and field checks.
fn braced_item<'a>(text: &'a str, needle: &str) -> Option<&'a str> {
    let tokens = rust_tokens(text);
    let head = rust_tokens(needle);
    if head.is_empty() {
        return None;
    }
    let start = tokens
        .windows(head.len())
        .position(|window| window.iter().map(|t| t.tok).eq(head.iter().map(|t| t.tok)))?;
    let mut open = start + head.len();
    while let Some(token) = tokens.get(open) {
        match token.tok {
            Tok::Punct('{') => {
                let close = group_end(&tokens, open)?;
                return Some(&text[tokens[start].at..=tokens[close].at]);
            }
            Tok::Punct('(' | '[') => open = group_end(&tokens, open)? + 1,
            Tok::Punct(';') => return None,
            _ => open += 1,
        }
    }
    None
}

fn body<'a>(text: &'a str, name: &str) -> Option<&'a str> {
    braced_item(text, &format!("fn {name}"))
}

/// Struct construction in code, including comments between the name and brace, raw identifiers, and
/// turbofish generic arguments (`InsertRow::<'static> { ... }`, LOW12-R-100). The old text scan is
/// still run separately, so ignoring comments/literals here never relaxes the event-write guard.
fn has_struct_literal(text: &str, ident: &str) -> bool {
    let tokens = rust_tokens(text);
    tokens.iter().enumerate().any(|(k, token)| {
        if token.tok != Tok::Ident(ident) {
            return false;
        }
        let mut next = k + 1;
        // LOW12-R-100: skip optional turbofish `::<...>` between the struct name and `{`.
        if tokens.get(next).map(|t| t.tok) == Some(Tok::Punct(':'))
            && tokens.get(next + 1).map(|t| t.tok) == Some(Tok::Punct(':'))
            && tokens.get(next + 2).map(|t| t.tok) == Some(Tok::Punct('<'))
        {
            let mut depth = 0usize;
            let mut j = next + 2;
            while let Some(tok) = tokens.get(j) {
                match tok.tok {
                    Tok::Punct('<') => depth += 1,
                    Tok::Punct('>') => {
                        depth -= 1;
                        if depth == 0 {
                            next = j + 1;
                            break;
                        }
                    }
                    _ => {}
                }
                j += 1;
            }
            if depth != 0 {
                return false;
            }
        }
        if tokens.get(next).map(|t| t.tok) != Some(Tok::Punct('{')) {
            return false;
        }
        let mut start = k;
        while start >= 3
            && tokens[start - 1].tok == Tok::Punct(':')
            && tokens[start - 2].tok == Tok::Punct(':')
            && matches!(tokens[start - 3].tok, Tok::Ident(_))
        {
            start -= 3;
        }
        !(start > 0
            && (matches!(tokens[start - 1].tok, Tok::Ident("struct" | "impl"))
                || (start > 1
                    && tokens[start - 1].tok == Tok::Punct('>')
                    && tokens[start - 2].tok == Tok::Punct('-'))))
    })
}

/// T06S1-F1-RESID: pin the release row's whole field list and sole constructor, and refuse renaming either row or
/// kind through a type alias or a use. A changed row shape must be reviewed here, not hidden in an extra field/impl.
fn insert_row_shape_problems(path: &Path, release: &str) -> Vec<String> {
    let mut wrong = Vec::new();
    let tokens = rust_tokens(release);
    for (i, token) in tokens.iter().enumerate() {
        if !matches!(token.tok, Tok::Ident("type" | "use")) {
            continue;
        }
        let tail = &tokens[i + 1..];
        let end = tail
            .iter()
            .position(|t| t.tok == Tok::Punct(';'))
            .unwrap_or(tail.len());
        if tail[..end]
            .iter()
            .any(|t| matches!(t.tok, Tok::Ident("InsertRow" | "InsertKind")))
        {
            wrong.push(format!(
                "{}: InsertRow/InsertKind alias or import",
                path.display()
            ));
        }
    }
    if !path.ends_with("persistence/writer.rs") {
        return wrong;
    }
    let expected_row = shape_of(
        "struct InsertRow<'a> {
        project_id: &'a str, event_id: &'a str, run_id: Option<&'a str>,
        kind: InsertKind, payload: &'a serde_json::Value, intent: Intent,
    }",
    );
    if braced_item(release, "struct InsertRow")
        .map(shape_of)
        .as_deref()
        != Some(&expected_row)
    {
        wrong.push(format!(
            "{}: release InsertRow fields differ from the reviewed row",
            path.display()
        ));
    }
    let expected_impl = shape_of(
        "impl<'a> InsertRow<'a> {
        fn produced(event: &'a NewEvent) -> Self {
            Self {
                project_id: &event.project_id, event_id: &event.event_id,
                run_id: event.run_id.as_deref(), kind: InsertKind::Produced(event.kind),
                payload: &event.payload, intent: event.intent,
            }
        }
    }",
    );
    let mut implementations = Vec::new();
    for (i, token) in tokens.iter().enumerate() {
        if token.tok != Tok::Ident("impl") {
            continue;
        }
        let Some(open) = (i + 1..tokens.len()).find(|&j| tokens[j].tok == Tok::Punct('{')) else {
            continue;
        };
        if tokens[i + 1..open]
            .iter()
            .any(|t| t.tok == Tok::Ident("InsertRow"))
        {
            implementations.push(group_end(&tokens, open).map(|end| token_shape(&tokens[i..=end])));
        }
    }
    if implementations != [Some(expected_impl)] {
        wrong.push(format!(
            "{}: release InsertRow must have exactly its reviewed produced impl",
            path.display()
        ));
    }
    wrong
}

/// M4T06S1-200: comments and argument literals cannot supply an item's opening brace.
#[test]
fn test_013_04_low12_item_boundaries_are_rust_tokens() {
    let item = "struct Row /* { */ { field: u8 }";
    assert_eq!(braced_item(item, "struct Row"), Some(item));
}

#[test]
fn test_013_04_low12_function_body_ignores_comment_braces() {
    let function = "fn build(/* { */ input: u8) -> Self { Self {} }";
    assert_eq!(body(function, "build"), Some(function));
}

#[test]
fn test_013_04_low12_struct_literal_recognises_comment_separators() {
    assert!(has_struct_literal(
        "InsertRow /* gap */ { kind: value }",
        "InsertRow"
    ));
    assert!(has_struct_literal(
        "r#InsertRow\n/* gap */ { kind: value }",
        "InsertRow"
    ));
}

fn low12_writer_edit(base: &[(PathBuf, String)], from: &str, to: &str) -> Vec<(PathBuf, String)> {
    let mut sources = base.to_vec();
    let (_, writer) = sources
        .iter_mut()
        .find(|(path, _)| path.ends_with("persistence/writer.rs"))
        .expect("writer.rs");
    assert_eq!(writer.matches(from).count(), 1, "unique writer anchor");
    *writer = writer.replacen(from, to, 1);
    sources
}

/// The new negative forms and the old text guard's refusals share one fixture set (low12's superset check).
fn low12_event_negatives(
    base: &[(PathBuf, String)],
) -> Vec<(&'static str, Vec<(PathBuf, String)>)> {
    let mut out = Vec::new();
    for (name, text) in [
        (
            "commented_literal",
            "fn bypass() { InsertRow /* gap */ { kind: value }; }",
        ),
        (
            "raw_ident_literal",
            "fn bypass() { r#InsertRow /* gap */ { kind: value }; }",
        ),
        ("literal", "fn bypass() { InsertRow { kind: value }; }"),
        ("literal_in_comment", "/* InsertRow { kind: value } */"),
        (
            "literal_in_string",
            "const TEXT: &str = \"InsertRow { kind: value }\";",
        ),
        (
            "raw_kind",
            "fn bypass() { NewEvent { kind: \"unregistered\" }; }",
        ),
        (
            "sql",
            "const SQL: &str = \"INSERT INTO events(project_id) VALUES (?1)\";",
        ),
        ("alias", "type Renamed<'a> = InsertRow<'a>;"),
        ("use_as", "use self::InsertRow as Renamed;"),
        (
            "second_impl",
            "impl<'a> InsertRow<'a> { fn another() -> Self { Self { kind: value } } }",
        ),
    ] {
        let mut sources = base.to_vec();
        sources
            .iter_mut()
            .find(|(p, _)| p.ends_with("persistence/writer.rs"))
            .expect("writer.rs")
            .1
            .push_str(&format!("\n{text}\n"));
        out.push((name, sources));
    }
    out.push((
        "extra_field",
        low12_writer_edit(
            base,
            "    kind: InsertKind,",
            "    kind: InsertKind,\n    alternate: &'a str,",
        ),
    ));
    out
}

#[test]
fn test_013_04_low12_event_guard_refuses_commented_constructions() -> R {
    let base = product_sources()?;
    assert!(scan_event_write_guard(&base).is_empty());
    for (name, sources) in low12_event_negatives(&base).into_iter().take(2) {
        assert!(
            !scan_event_write_guard(&sources).is_empty(),
            "missed {name}"
        );
    }
    Ok(())
}

/// T06S1-F1-RESID: each independent bypass gets its own failure, not a combined mutant.
#[test]
fn test_013_04_low12_insert_row_has_only_reviewed_fields() -> R {
    let base = product_sources()?;
    let (_, sources) = low12_event_negatives(&base).pop().expect("extra_field");
    assert!(
        !scan_event_write_guard(&sources).is_empty(),
        "extra field accepted"
    );
    Ok(())
}

#[test]
fn test_013_04_low12_insert_row_has_only_one_impl() -> R {
    let base = product_sources()?;
    let (_, sources) = low12_event_negatives(&base)
        .into_iter()
        .find(|(name, _)| *name == "second_impl")
        .expect("second_impl");
    assert!(
        !scan_event_write_guard(&sources).is_empty(),
        "second impl accepted"
    );
    Ok(())
}

#[test]
fn test_013_04_low12_insert_row_cannot_be_renamed() -> R {
    let base = product_sources()?;
    let mut missed = Vec::new();
    for (name, sources) in low12_event_negatives(&base)
        .into_iter()
        .filter(|(name, _)| ["alias", "use_as"].contains(name))
    {
        if scan_event_write_guard(&sources).is_empty() {
            missed.push(name);
        }
    }
    assert!(missed.is_empty(), "renames accepted: {missed:?}");
    Ok(())
}

/// LOW12-R-100: turbofish construction `InsertRow::<'static> { ... }` (and `InsertRow::<_> { ... }`)
/// must be recognised by `has_struct_literal` and refused by `scan_event_write_guard`.
#[test]
fn test_013_04_low12_r100_turbofish_struct_literal_refused() -> R {
    for sample in [
        "InsertRow::<'static> { kind: value }",
        "InsertRow::<_> { kind: value }",
        "self::InsertRow::<'static> { kind: value }",
    ] {
        assert!(
            has_struct_literal(sample, "InsertRow"),
            "LOW12-R-100: has_struct_literal missed turbofish form: {sample}"
        );
    }
    assert!(
        !has_struct_literal("struct InsertRow<'a> { kind: u8 }", "InsertRow"),
        "struct declaration must not be mistaken for a literal"
    );
    assert!(
        !has_struct_literal("impl<'a> InsertRow<'a> {}", "InsertRow"),
        "impl header must not be mistaken for a literal"
    );
    let base = product_sources()?;
    assert!(scan_event_write_guard(&base).is_empty());
    let mut sources = base;
    sources
        .iter_mut()
        .find(|(p, _)| p.ends_with("persistence/writer.rs"))
        .ok_or("writer.rs")?
        .1
        .push_str("\nfn bypass() { InsertRow::<'static> { kind: value }; }\n");
    assert!(
        !scan_event_write_guard(&sources).is_empty(),
        "LOW12-R-100: scan_event_write_guard accepted turbofish InsertRow::<'static> construction"
    );
    Ok(())
}

/// LOW12-R-101: the SQL text check in `scan_event_write_guard` must refuse backslash-escaped
/// quoted table names (`"INSERT INTO \"events\"..."`, `main.\"events\"`) and `concat!`-split SQL.
#[test]
fn test_013_04_low12_r101_escaped_quotes_and_concat_insert_refused() -> R {
    let base = product_sources()?;
    assert!(scan_event_write_guard(&base).is_empty());
    let mut missed = Vec::new();
    for (name, snippet) in [
        (
            "escaped_quoted_events",
            "const SQL: &str = \"INSERT INTO \\\"events\\\"(project_id) VALUES (?1)\";",
        ),
        (
            "escaped_qualified_events",
            "const SQL: &str = \"INSERT INTO main.\\\"events\\\"(project_id) VALUES (?1)\";",
        ),
        (
            "escaped_both_quoted",
            "const SQL: &str = \"INSERT INTO \\\"main\\\".\\\"events\\\"(project_id) VALUES (?1)\";",
        ),
        (
            "concat_split_plain",
            "const SQL: &str = concat!(\"INSERT INTO \", \"events(project_id) VALUES (?1)\");",
        ),
        (
            "concat_split_escaped_qualified",
            "const SQL: &str = concat!(\"INSERT \", \"INTO \", \"main.\\\"events\\\"(project_id) VALUES (?1)\");",
        ),
    ] {
        let mut sources = base.clone();
        sources
            .iter_mut()
            .find(|(p, _)| p.ends_with("persistence/writer.rs"))
            .ok_or("writer.rs")?
            .1
            .push_str(&format!("\n{snippet}\n"));
        if scan_event_write_guard(&sources).is_empty() {
            missed.push(name);
        }
    }
    assert!(
        missed.is_empty(),
        "LOW12-R-101: scan_event_write_guard accepted escaped/concat INSERT forms: {missed:?}"
    );
    Ok(())
}

fn low12_registry_edit(base: &[(PathBuf, String)], from: &str, to: &str) -> Vec<(PathBuf, String)> {
    let mut sources = base.to_vec();
    let (_, kinds) = sources
        .iter_mut()
        .find(|(path, _)| path.ends_with("src/kinds.rs"))
        .expect("kinds.rs");
    assert_eq!(kinds.matches(from).count(), 1, "unique registry anchor");
    *kinds = kinds.replacen(from, to, 1);
    sources
}

#[test]
fn test_013_04_low12_all_count_check_is_one_unconditional_item() -> R {
    let base = product_sources()?;
    assert!(scan_registry_guard(&base).is_empty());
    let text = &base
        .iter()
        .find(|(p, _)| p.ends_with("src/kinds.rs"))
        .expect("kinds.rs")
        .1;
    let start = text
        .find("        const _: () = assert!(")
        .expect("ALL check");
    let end = start + text[start..].find("        );").expect("ALL check end") + "        );".len();
    let count = &text[start..end];
    let mut missed = Vec::new();
    for (name, replacement) in [
        ("nested", format!("fn unused() {{ {count} }}")),
        ("disabled", format!("#[cfg(any())]\n{count}")),
        ("duplicate", format!("{count}\n{count}")),
    ] {
        let sources = low12_registry_edit(&base, count, &replacement);
        if scan_registry_guard(&sources).is_empty() {
            missed.push(name);
        }
    }
    assert!(missed.is_empty(), "ALL checks accepted: {missed:?}");
    Ok(())
}

#[test]
fn test_013_04_low12_public_registry_rule_matches_every_token() -> R {
    let base = product_sources()?;
    let anchor = "SpecChanged => (\"spec.changed\", &[Layer::Project]),";
    let mut missed = Vec::new();
    for (name, replacement) in [
        (
            "wire",
            "SpecChanged => (\"unregistered.wire\", &[Layer::Project]),",
        ),
        (
            "layer",
            "SpecChanged => (\"spec.changed\", &[Layer::Agent]),",
        ),
        (
            "duplicate",
            "SpecChanged => (\"spec.changed\", &[Layer::Project]), SpecChanged => (\"spec.changed\", &[Layer::Project]),",
        ),
        (
            "middle_tokens",
            "SpecChanged => (\"spec.changed\", &[Layer::Project]), unexpected_tokens",
        ),
    ] {
        let sources = low12_registry_edit(&base, anchor, replacement);
        if scan_registry_guard(&sources).is_empty() {
            missed.push(name);
        }
    }
    assert!(missed.is_empty(), "public rules accepted: {missed:?}");
    Ok(())
}

/// Scan `sources` for event-write bypasses:
/// 1. Any `INSERT [OR ...] INTO events` or `REPLACE INTO events` outside `persistence/writer.rs::insert`.
/// 2. `struct NewEvent`'s `kind` field not typed `ProducedEventKind`.
/// 3. Any `NewEvent { ... }` construction whose `kind:` field uses a string literal, `format!`, `.replace(`,
///    or `.to_owned()`/`.to_string()` rather than `ProducedEventKind`.
/// 4. `InsertRow` / `InsertKind` in release view: `InsertKind` must only carry `Produced(ProducedEventKind)`,
///    `InsertRow.kind` must be `InsertKind`, and `InsertRow` may only be constructed in `InsertRow::produced`
///    (and in `#[cfg(debug_assertions)] fn debug_insert_unknown_event`).
/// 5. Any reference to the debug-only unknown-kind helper or the S2 fixture seams outside
///    `#[cfg(debug_assertions)]`/`#[cfg(test)]` items (including inside `persistence/writer.rs` and
///    `persistence/mod.rs`), or anywhere in other production files.
fn scan_event_write_guard(sources: &[(PathBuf, String)]) -> Vec<String> {
    let mut wrong = scan_event_write_guard_with(sources, false);
    wrong.extend(scan_event_write_guard_with(sources, true));
    wrong.sort();
    wrong.dedup();
    wrong
}

fn scan_event_write_guard_with(sources: &[(PathBuf, String)], tokens: bool) -> Vec<String> {
    let braced_item = if tokens {
        braced_item
    } else {
        legacy_braced_item
    };
    let body = if tokens { body } else { legacy_body };
    let has_struct_literal = if tokens {
        has_struct_literal
    } else {
        legacy_has_struct_literal
    };
    let mut violations = Vec::new();
    let insert_sql_re = regex::Regex::new(
        r#"(?i)\b(?:INSERT(?:\s+OR\s+(?:IGNORE|REPLACE|ABORT|FAIL|ROLLBACK))?|REPLACE)\s+INTO\s+(?:["`\[]?[A-Za-z_][A-Za-z0-9_]*["`\]]?\s*\.\s*)?["`\[]?EVENTS\b"#,
    )
    .expect("valid INSERT INTO events guard regex");
    let decode_str_literal = |raw: &str| -> Option<String> {
        let s = raw.strip_prefix('b').unwrap_or(raw);
        if let Some(rest) = s.strip_prefix('r') {
            let hashes = rest.bytes().take_while(|&b| b == b'#').count();
            let after = &rest[hashes..];
            let body = after.strip_prefix('"')?;
            let close = format!("\"{}", "#".repeat(hashes));
            return body.strip_suffix(&close).map(str::to_owned);
        }
        let body = s.strip_prefix('"')?.strip_suffix('"')?;
        let mut out = String::with_capacity(body.len());
        let bytes = body.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i] != b'\\' {
                let ch = body[i..].chars().next()?;
                out.push(ch);
                i += ch.len_utf8();
                continue;
            }
            i += 1;
            if i >= bytes.len() {
                break;
            }
            match bytes[i] {
                b'"' => {
                    out.push('"');
                    i += 1;
                }
                b'\\' => {
                    out.push('\\');
                    i += 1;
                }
                b'n' | b'r' | b't' => {
                    out.push(' ');
                    i += 1;
                }
                b'\n' => {
                    i += 1;
                    while i < bytes.len() && matches!(bytes[i], b' ' | b'\t') {
                        i += 1;
                    }
                }
                b'\r' if bytes.get(i + 1) == Some(&b'\n') => {
                    i += 2;
                    while i < bytes.len() && matches!(bytes[i], b' ' | b'\t') {
                        i += 1;
                    }
                }
                _ => {
                    let ch = body[i..].chars().next()?;
                    out.push(ch);
                    i += ch.len_utf8();
                }
            }
        }
        Some(out)
    };
    let insert_sql_hit = |text: &str| -> usize {
        let unescaped = text
            .replace("\\\r\n", " ")
            .replace("\\\n", " ")
            .replace("\\n", " ")
            .replace("\\r", " ")
            .replace("\\t", " ");
        let collapsed = unescaped.split_whitespace().collect::<Vec<_>>().join(" ");
        let legacy = insert_sql_re.find_iter(&collapsed).count();
        if !tokens {
            return legacy;
        }
        // LOW12-R-101: also check quote-unescaped text (`"INSERT INTO \"events\""`, `main.\"events\"`)
        // and string-literal `concat!(...)` joins; union with legacy so no old refusal is lost.
        let unquoted = unescaped
            .replace("\\\"", "\"")
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        let unquoted_hits = insert_sql_re.find_iter(&unquoted).count();
        let toks = rust_tokens(text);
        let mut concat_hits = 0usize;
        for i in 0..toks.len() {
            if toks[i].tok != Tok::Ident("concat")
                || toks.get(i + 1).map(|t| t.tok) != Some(Tok::Punct('!'))
            {
                continue;
            }
            let open = i + 2;
            let Some(close) = group_end(&toks, open) else {
                continue;
            };
            let mut joined = String::new();
            for tok in &toks[open + 1..close] {
                if let Tok::Literal(lit) = tok.tok
                    && let Some(decoded) = decode_str_literal(lit)
                {
                    joined.push_str(&decoded);
                }
            }
            let norm = joined.split_whitespace().collect::<Vec<_>>().join(" ");
            concat_hits += insert_sql_re.find_iter(&norm).count();
        }
        legacy.max(unquoted_hits).max(concat_hits)
    };

    // The unknown-kind helper, and the S2 fixture seams on its compile boundary (their writer functions are named
    // `<seam>_in`/`<seam>_tx`, so each seam's name covers them).
    let debug_symbols = [
        "debug_insert_unknown_event",
        "debug_commit_unknown_event",
        "DebugUnknownEvent",
        "DebugUnknown",
        "debug_insert_unplanned_task",
        "DebugUnplannedTask",
        "debug_restamp_event",
        "DebugRestampEvent",
        "debug_drop_evidence_artifact",
        "DebugDropEvidenceArtifact",
    ];

    let mut saw_new_event_struct = false;
    let mut saw_insert_kind = false;
    let mut saw_insert_row = false;
    for (path, text) in sources {
        let release = strip_cfg_debug_items(text);
        if tokens {
            violations.extend(insert_row_shape_problems(path, &release));
        }
        let allowed = (path.ends_with("persistence/writer.rs"))
            .then(|| body(text, "insert"))
            .flatten();
        let outside = match allowed {
            Some(inside) => text.replacen(inside, "", 1),
            None => text.clone(),
        };
        let n = insert_sql_hit(&outside);
        if n > 0 {
            violations.push(format!("{}: {n} bypass INSERT INTO events", path.display()));
        }

        // Check `pub struct NewEvent`, `enum InsertKind`, `struct InsertRow`, and `impl InsertRow` in writer.rs.
        if path.ends_with("persistence/writer.rs") {
            if let Some(block) = braced_item(&release, "pub struct NewEvent") {
                saw_new_event_struct = true;
                // The field's type, read from tokens: exactly `ProducedEventKind` (a comment or a longer name is not).
                let fields = rust_tokens(block);
                let typed = fields.windows(5).any(|w| {
                    token_shape(&w[..4]) == "pub kind : ProducedEventKind"
                        && matches!(w[4].tok, Tok::Punct(',' | '}'))
                });
                if !typed {
                    violations.push(format!(
                        "{}: NewEvent.kind is not typed ProducedEventKind",
                        path.display()
                    ));
                }
            }
            if let Some(block) = braced_item(&release, "enum InsertKind") {
                saw_insert_kind = true;
                let inner = block
                    .split_once('{')
                    .and_then(|(_, rest)| rest.rsplit_once('}'))
                    .map(|(mid, _)| {
                        mid.chars()
                            .filter(|c| !c.is_whitespace())
                            .collect::<String>()
                    })
                    .unwrap_or_default();
                let inner = inner.trim_end_matches(',');
                if inner != "Produced(ProducedEventKind)" {
                    violations.push(format!(
                        "{}: release InsertKind must only contain Produced(ProducedEventKind), found `{inner}`",
                        path.display()
                    ));
                }
            }
            if let Some(block) = braced_item(&release, "struct InsertRow") {
                saw_insert_row = true;
                let has_typed_kind = block
                    .lines()
                    .map(str::trim)
                    .any(|line| line.trim_end_matches(',') == "kind: InsertKind");
                let has_bypass_field = block.lines().map(str::trim).any(|line| {
                    line.starts_with("produced:")
                        || (line.starts_with("kind:")
                            && (line.contains("str") || line.contains("String")))
                });
                if !has_typed_kind || has_bypass_field {
                    violations.push(format!(
                        "{}: release InsertRow must carry only typed kind: InsertKind",
                        path.display()
                    ));
                }
            }
            if let Some(impl_block) = braced_item(&release, "impl<'a> InsertRow<'a>") {
                let Some(produced_fn) = body(impl_block, "produced") else {
                    violations.push(format!(
                        "{}: InsertRow::produced missing in release view",
                        path.display()
                    ));
                    continue;
                };
                if !produced_fn.contains("event: &'a NewEvent")
                    || !produced_fn.contains("InsertKind::Produced(event.kind)")
                {
                    violations.push(format!(
                        "{}: InsertRow::produced must construct InsertKind::Produced(event.kind) from NewEvent",
                        path.display()
                    ));
                }
                let rest = impl_block.replacen(produced_fn, "", 1);
                if has_struct_literal(&rest, "Self")
                    || has_struct_literal(&rest, "InsertRow")
                    || rest.contains("fn ")
                {
                    violations.push(format!(
                        "{}: impl InsertRow has extra release constructor outside InsertRow::produced",
                        path.display()
                    ));
                }
            } else {
                violations.push(format!(
                    "{}: impl<'a> InsertRow<'a> not found in release view",
                    path.display()
                ));
            }
        }

        // Forbid any InsertRow { ... } construction outside InsertRow::produced and cfg(debug) debug_insert_unknown_event.
        let mut insert_row_scan = text.clone();
        if path.ends_with("persistence/writer.rs") {
            if let Some(produced_fn) = body(text, "produced") {
                insert_row_scan = insert_row_scan.replacen(produced_fn, "", 1);
            }
            if !release.contains("debug_insert_unknown_event")
                && let Some(debug_fn) = body(text, "debug_insert_unknown_event")
            {
                insert_row_scan = insert_row_scan.replacen(debug_fn, "", 1);
            }
        }
        if has_struct_literal(&insert_row_scan, "InsertRow") {
            violations.push(format!(
                "{}: unauthorised InsertRow construction outside InsertRow::produced / cfg(debug) debug_insert_unknown_event",
                path.display()
            ));
        }

        // Check every `NewEvent { ... }` construction's top-level `kind` field, read from tokens (M4T06S1-106): its
        // expression has no literal of any kind (a string, raw string, byte string or char; so no `concat!` or
        // `String::from` of one either) and none of the string builders; a shorthand `kind` is typed by the compiler.
        let tokens = rust_tokens(text);
        for (k, token) in tokens.iter().enumerate() {
            if token.tok != Tok::Ident("NewEvent")
                || tokens.get(k + 1).map(|t| t.tok) != Some(Tok::Punct('{'))
            {
                continue;
            }
            // Skip `struct NewEvent {` and the `-> NewEvent {` of a function's body, its type named by any path
            // (`-> writer::NewEvent {`): the path's first token is the one after `struct` or `->`.
            let mut start = k;
            while start >= 3
                && tokens[start - 1].tok == Tok::Punct(':')
                && tokens[start - 2].tok == Tok::Punct(':')
                && matches!(tokens[start - 3].tok, Tok::Ident(_))
            {
                start -= 3;
            }
            if start > 0
                && (tokens[start - 1].tok == Tok::Ident("struct")
                    || (start > 1
                        && tokens[start - 1].tok == Tok::Punct('>')
                        && tokens[start - 2].tok == Tok::Punct('-')))
            {
                continue;
            }
            let line_no = line_of(text, token.at);
            let Some(close) = group_end(&tokens, k + 1) else {
                violations.push(format!("{}: unclosed NewEvent literal", path.display()));
                continue;
            };
            let fields = &tokens[k + 2..close];
            let mut depth = 0usize;
            let mut kind_expr: Option<&[Token<'_>]> = None;
            let mut shorthand = false;
            for (j, field) in fields.iter().enumerate() {
                match field.tok {
                    Tok::Punct('(' | '[' | '{') => depth += 1,
                    Tok::Punct(')' | ']' | '}') => depth = depth.saturating_sub(1),
                    Tok::Ident("kind")
                        if depth == 0 && (j == 0 || fields[j - 1].tok == Tok::Punct(',')) =>
                    {
                        let next = fields.get(j + 1).map(|t| t.tok);
                        if next == Some(Tok::Punct(':'))
                            && fields.get(j + 2).map(|t| t.tok) != Some(Tok::Punct(':'))
                        {
                            let mut d = 0usize;
                            let end = fields[j + 2..]
                                .iter()
                                .position(|t| {
                                    match t.tok {
                                        Tok::Punct('(' | '[' | '{') => d += 1,
                                        Tok::Punct(')' | ']' | '}') => d = d.saturating_sub(1),
                                        _ => {}
                                    }
                                    d == 0 && t.tok == Tok::Punct(',')
                                })
                                .map_or(fields.len(), |p| j + 2 + p);
                            kind_expr = Some(&fields[j + 2..end]);
                        } else if matches!(next, None | Some(Tok::Punct(','))) {
                            shorthand = true;
                        }
                    }
                    _ => {}
                }
            }
            if let Some(expr) = kind_expr {
                let bad = expr.iter().any(|t| {
                    matches!(
                        t.tok,
                        Tok::Literal(_)
                            | Tok::Ident(
                                "format"
                                    | "replace"
                                    | "to_owned"
                                    | "to_string"
                                    | "String"
                                    | "concat"
                            )
                    )
                });
                if bad {
                    violations.push(format!(
                        "{}:{line_no}: non-ProducedEventKind kind expression `{}`",
                        path.display(),
                        token_shape(expr)
                    ));
                }
            } else if !shorthand {
                violations.push(format!(
                    "{}:{line_no}: NewEvent literal with unanalysable kind field",
                    path.display()
                ));
            }
        }

        // Forbid any release-compiled reference to the debug-only unknown-kind helper in EVERY file
        // (including persistence/writer.rs and persistence/mod.rs), and forbid any reference at all
        // outside persistence/writer.rs and persistence/mod.rs.
        let is_helper_home =
            path.ends_with("persistence/writer.rs") || path.ends_with("persistence/mod.rs");
        for symbol in debug_symbols {
            if release.contains(symbol) {
                violations.push(format!(
                    "{}: non-cfg(debug) production code references debug-only helper `{symbol}`",
                    path.display()
                ));
            } else if !is_helper_home && text.contains(symbol) {
                violations.push(format!(
                    "{}: production code references debug-only helper `{symbol}`",
                    path.display()
                ));
            }
        }
    }
    if !saw_new_event_struct {
        violations.push("persistence/writer.rs: pub struct NewEvent not found".to_owned());
    }
    if !saw_insert_kind {
        violations.push("persistence/writer.rs: enum InsertKind not found".to_owned());
    }
    if !saw_insert_row {
        violations.push("persistence/writer.rs: struct InsertRow not found".to_owned());
    }
    violations
}

#[test]
fn kind_registry_source_guard_rejects_bypasses() -> R {
    let base = product_sources()?;
    assert_eq!(scan_event_write_guard(&base), Vec::<String>::new());

    // 1. Non-ProducedEventKind struct field on NewEvent.
    let mut non_typed = base.clone();
    let writer_entry = non_typed
        .iter_mut()
        .find(|(p, _)| p.ends_with("persistence/writer.rs"))
        .ok_or("writer.rs missing")?;
    writer_entry.1 = writer_entry
        .1
        .replacen("pub kind: ProducedEventKind", "pub kind: String", 1);
    assert!(
        scan_event_write_guard(&non_typed)
            .iter()
            .any(|v| v.contains("NewEvent.kind is not typed ProducedEventKind"))
    );

    // 2. format! / string literal kind on NewEvent.
    let mut format_kind = base.clone();
    format_kind.push((
        PathBuf::from("crates/hoh-core/src/persistence/fake.rs"),
        "fn f() -> NewEvent { NewEvent { kind: format!(\"x.{}\", 1) } }".to_owned(),
    ));
    assert!(
        scan_event_write_guard(&format_kind)
            .iter()
            .any(|v| v.contains("non-ProducedEventKind kind expression"))
    );

    // 3. Second INSERT INTO events outside writer::insert (including multi-line and schema-qualified forms).
    for (label, sql_src) in [
        (
            "plain",
            "const SQL: &str = \"INSERT INTO events(project_id) VALUES (?1)\";",
        ),
        (
            "multiline_escaped",
            "const SQL: &str = \"INSERT INTO\\n events(project_id) VALUES (?1)\";",
        ),
        (
            "multiline_raw",
            "const SQL: &str = \"INSERT INTO\n    events(project_id) VALUES (?1)\";",
        ),
        (
            "schema_qualified",
            "const SQL: &str = \"INSERT INTO main.events(project_id) VALUES (?1)\";",
        ),
        (
            "schema_qualified_or_ignore",
            "const SQL: &str = \"INSERT OR IGNORE INTO temp.events(project_id) VALUES (?1)\";",
        ),
    ] {
        let mut second_insert = base.clone();
        second_insert.push((
            PathBuf::from("crates/hoh-core/src/persistence/bypass.rs"),
            sql_src.to_owned(),
        ));
        assert!(
            scan_event_write_guard(&second_insert)
                .iter()
                .any(|v| v.contains("bypass INSERT INTO events")),
            "guard must reject {label} bypass INSERT INTO events"
        );
    }

    // 4. Production reference to the debug-only unknown-kind helper.
    let mut debug_ref = base.clone();
    debug_ref.push((
        PathBuf::from("crates/hoh-app/src/host/sneaky.rs"),
        "fn f(s: &Store) { let _ = s.debug_commit_unknown_event; }".to_owned(),
    ));
    assert!(
        scan_event_write_guard(&debug_ref)
            .iter()
            .any(|v| v.contains("debug-only helper"))
    );

    // 5. Mutation A: direct InsertRow bypass construction in writer.rs.
    let mut insert_row_bypass = base.clone();
    let writer_entry = insert_row_bypass
        .iter_mut()
        .find(|(p, _)| p.ends_with("persistence/writer.rs"))
        .ok_or("writer.rs missing")?;
    writer_entry.1.push_str(
        "\nfn sneaky_insert(tx: &Connection, e: &NewEvent) -> Result<i64, PersistError> {\n    insert(tx, InsertRow { project_id: &e.project_id, event_id: &e.event_id, run_id: None, kind: InsertKind::Produced(e.kind), payload: &e.payload, intent: e.intent })\n}\n",
    );
    assert!(
        !scan_event_write_guard(&insert_row_bypass).is_empty(),
        "guard must reject direct InsertRow construction in writer.rs (Mutation A)"
    );

    // 6. Mutation B: calling debug helper from production code inside writer.rs.
    let mut writer_debug_call = base.clone();
    let writer_entry = writer_debug_call
        .iter_mut()
        .find(|(p, _)| p.ends_with("persistence/writer.rs"))
        .ok_or("writer.rs missing")?;
    writer_entry.1.push_str(
        "\nfn prod_caller(conn: &mut Connection, e: &DebugUnknownEvent, ctx: &Ctx<'_>) -> Result<i64, PersistError> { debug_insert_unknown_event(conn, e, ctx) }\n",
    );
    assert!(
        !scan_event_write_guard(&writer_debug_call).is_empty(),
        "guard must reject non-cfg(debug) debug helper call in writer.rs (Mutation B)"
    );

    // 7. Mutation H: calling debug helper from production code inside persistence/mod.rs.
    let mut mod_debug_call = base.clone();
    let mod_entry = mod_debug_call
        .iter_mut()
        .find(|(p, _)| p.ends_with("persistence/mod.rs"))
        .ok_or("mod.rs missing")?;
    mod_entry.1.push_str(
        "\nasync fn prod_mod_caller(s: &Store, e: DebugUnknownEvent) -> Result<i64, PersistError> { s.debug_commit_unknown_event(e).await }\n",
    );
    assert!(
        !scan_event_write_guard(&mod_debug_call).is_empty(),
        "guard must reject non-cfg(debug) debug helper call in persistence/mod.rs (Mutation H)"
    );

    // 8. Release-path string kind added to InsertKind (Raw(String)) or unguarded DebugUnknown.
    let mut release_string_kind = base.clone();
    let writer_entry = release_string_kind
        .iter_mut()
        .find(|(p, _)| p.ends_with("persistence/writer.rs"))
        .ok_or("writer.rs missing")?;
    writer_entry.1 = writer_entry.1.replacen(
        "Produced(ProducedEventKind),",
        "Produced(ProducedEventKind), Raw(String),",
        1,
    );
    assert!(
        scan_event_write_guard(&release_string_kind)
            .iter()
            .any(|v| v.contains("release InsertKind")),
        "guard must reject a release-compiled string kind arm on InsertKind"
    );

    let mut unguarded_debug_arm = base.clone();
    let writer_entry = unguarded_debug_arm
        .iter_mut()
        .find(|(p, _)| p.ends_with("persistence/writer.rs"))
        .ok_or("writer.rs missing")?;
    writer_entry.1 = writer_entry.1.replacen(
        "#[cfg(debug_assertions)]\n    DebugUnknown(String),",
        "DebugUnknown(String),",
        1,
    );
    assert!(
        scan_event_write_guard(&unguarded_debug_arm)
            .iter()
            .any(|v| v.contains("release InsertKind") || v.contains("DebugUnknown")),
        "guard must reject unguarded DebugUnknown variant on InsertKind"
    );

    // 9. Extra constructor inside impl InsertRow.
    let mut extra_ctor = base.clone();
    let writer_entry = extra_ctor
        .iter_mut()
        .find(|(p, _)| p.ends_with("persistence/writer.rs"))
        .ok_or("writer.rs missing")?;
    writer_entry.1 = writer_entry.1.replacen(
        "impl<'a> InsertRow<'a> {",
        "impl<'a> InsertRow<'a> {\n    fn raw(e: &'a NewEvent) -> Self { Self::produced(e) }\n",
        1,
    );
    assert!(
        scan_event_write_guard(&extra_ctor)
            .iter()
            .any(|v| v.contains("extra release constructor")),
        "guard must reject extra constructors on impl InsertRow"
    );

    // 10. Removing #[cfg(debug_assertions)] from debug_insert_unknown_event.
    let mut unguarded_debug_fn = base.clone();
    let writer_entry = unguarded_debug_fn
        .iter_mut()
        .find(|(p, _)| p.ends_with("persistence/writer.rs"))
        .ok_or("writer.rs missing")?;
    writer_entry.1 = writer_entry.1.replacen(
        "#[cfg(debug_assertions)]\nfn debug_insert_unknown_event(",
        "fn debug_insert_unknown_event(",
        1,
    );
    assert!(
        scan_event_write_guard(&unguarded_debug_fn)
            .iter()
            .any(|v| v.contains("debug_insert_unknown_event")),
        "guard must reject unguarded debug_insert_unknown_event"
    );
    Ok(())
}

/// The debug-only fixture seams the M4-T06 S2 fixtures need where no producer writes the fact (a task outside a plan, an
/// event's timestamp, an evidence's lost artifact row) sit on debug_commit_unknown_event's compile boundary (CR-028
/// REQ-013 and §5.1): a production caller of any of them, in another file or in a release-compiled item of their home,
/// fails the guard, and so does a seam left without its `#[cfg(debug_assertions)]`.
#[test]
fn debug_fixture_seams_stay_out_of_the_production_call_graph() -> R {
    let base = product_sources()?;
    assert_eq!(scan_event_write_guard(&base), Vec::<String>::new());
    for (symbol, call) in [
        (
            "debug_insert_unplanned_task",
            "s.debug_insert_unplanned_task(\"r\", \"t\", \"qa\").await",
        ),
        (
            "debug_restamp_event",
            "s.debug_restamp_event(1, \"2026-01-01T00:00:00Z\").await",
        ),
        (
            "debug_drop_evidence_artifact",
            "s.debug_drop_evidence_artifact(\"e\").await",
        ),
    ] {
        // A production file elsewhere calls it.
        let mut elsewhere = base.clone();
        elsewhere.push((
            PathBuf::from("crates/hoh-app/src/host/sneaky.rs"),
            format!("async fn f(s: &Store) {{ let _ = {call}; }}"),
        ));
        assert!(
            scan_event_write_guard(&elsewhere)
                .iter()
                .any(|v| v.contains("sneaky.rs") && v.contains(symbol)),
            "guard must reject a production call of {symbol} from another file"
        );
        // A release-compiled item of its home calls it.
        let mut home = base.clone();
        let mod_entry = home
            .iter_mut()
            .find(|(p, _)| p.ends_with("persistence/mod.rs"))
            .ok_or("mod.rs missing")?;
        mod_entry.1.push_str(&format!(
            "\nasync fn prod_caller(s: &Store) {{ let _ = {call}; }}\n"
        ));
        assert!(
            scan_event_write_guard(&home)
                .iter()
                .any(|v| v.contains("non-cfg(debug)") && v.contains(symbol)),
            "guard must reject a release-compiled call of {symbol} in persistence/mod.rs"
        );
        // The seam itself without its cfg: its release view names it.
        let mut unguarded = base.clone();
        let mod_entry = unguarded
            .iter_mut()
            .find(|(p, _)| p.ends_with("persistence/mod.rs"))
            .ok_or("mod.rs missing")?;
        let guarded = format!("#[cfg(debug_assertions)]\n    pub async fn {symbol}(");
        assert_eq!(
            mod_entry.1.matches(&guarded).count(),
            1,
            "{symbol}'s Store entry"
        );
        mod_entry.1 = mod_entry
            .1
            .replacen(&guarded, &format!("pub async fn {symbol}("), 1);
        assert!(
            scan_event_write_guard(&unguarded)
                .iter()
                .any(|v| v.contains("non-cfg(debug)") && v.contains(symbol)),
            "guard must reject {symbol} compiled into release"
        );
    }
    // Their writer jobs, named from production code.
    for job in [
        "DebugUnplannedTask",
        "DebugRestampEvent",
        "DebugDropEvidenceArtifact",
    ] {
        let mut elsewhere = base.clone();
        elsewhere.push((
            PathBuf::from("crates/hoh-core/src/persistence/sneaky.rs"),
            format!("fn f() -> &'static str {{ stringify!(Job::{job}) }}"),
        ));
        assert!(
            scan_event_write_guard(&elsewhere)
                .iter()
                .any(|v| v.contains("sneaky.rs") && v.contains(job)),
            "guard must reject a production reference to Job::{job}"
        );
    }
    Ok(())
}

/// One token of Rust source as the source guards read it (D-S1-1): an identifier, keyword or number, one punctuation
/// character, or a literal (string, raw string, byte string, char) kept whole and never read as code. Comments are no
/// tokens. An identifier is read whole by Rust's rules (M4T06S2-500): `_` or XID_Start, then XID_Continue, so a combining
/// mark or a zero-width joiner continues it; a raw identifier `r#name` is the identifier `name` (its token starts at the
/// `r`). A character outside comments and literals that is no whitespace and that no token starts with is `Unknown`:
/// never punctuation or whitespace, and the guards that read it refuse it ([`unknown_characters`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tok<'a> {
    Ident(&'a str),
    Punct(char),
    Literal(&'a str),
    Unknown(char),
}

/// Rust's whitespace: Pattern_White_Space (the Reference's lexical structure). Other Unicode spaces are no whitespace
/// to rustc.
fn rust_whitespace(c: char) -> bool {
    matches!(
        c,
        '\t' | '\n'
            | '\u{b}'
            | '\u{c}'
            | '\r'
            | ' '
            | '\u{85}'
            | '\u{200e}'
            | '\u{200f}'
            | '\u{2028}'
            | '\u{2029}'
    )
}

/// Whether `c` starts a Rust identifier (`_` or XID_Start) or, with `start` false, continues one (XID_Continue). A number
/// starts as an ASCII digit and continues as an identifier does, so its suffix is part of it. Non-ASCII characters are
/// read by the Unicode tables of the regex crate.
fn ident_char(c: char, start: bool) -> bool {
    static XID: std::sync::LazyLock<[regex::Regex; 2]> = std::sync::LazyLock::new(|| {
        [r"\A\p{XID_Start}\z", r"\A\p{XID_Continue}\z"]
            .map(|p| regex::Regex::new(p).unwrap_or_else(|e| panic!("{p}: {e}")))
    });
    if c.is_ascii() {
        c.is_ascii_alphanumeric() || c == '_'
    } else {
        XID[usize::from(!start)].is_match(c.encode_utf8(&mut [0; 4]))
    }
}

/// The end of the identifier or number that starts at byte `i` of `text`.
fn ident_end(text: &str, i: usize) -> usize {
    let mut end = i;
    for c in text[i..].chars() {
        if !ident_char(c, end == i) {
            break;
        }
        end += c.len_utf8();
    }
    end
}

/// `s` for a message: printable ASCII as it is, every other character escaped (`\u{301}`), so an invisible one shows.
fn escaped(s: &str) -> String {
    s.chars()
        .map(|c| {
            if c.is_ascii_graphic() || c == ' ' {
                c.to_string()
            } else {
                c.escape_unicode().to_string()
            }
        })
        .collect()
}

/// The characters of `text` that no Rust token holds ([`Tok::Unknown`] among `tokens`, its tokens), one line each:
/// `<name>:<line>: an unknown character \u{..}`. The source guards refuse them (M4T06S2-500).
fn unknown_characters(name: &str, text: &str, tokens: &[Token<'_>]) -> Vec<String> {
    tokens
        .iter()
        .filter_map(|t| match t.tok {
            Tok::Unknown(c) => Some(format!(
                "{name}:{}: an unknown character {}",
                line_of(text, t.at),
                c.escape_unicode()
            )),
            _ => None,
        })
        .collect()
}

/// A token and its byte offset in the text.
#[derive(Debug, Clone, Copy)]
struct Token<'a> {
    tok: Tok<'a>,
    at: usize,
}

/// The tokens of `text`. Literals and comments are those of [`skip_rust_literal_or_comment`], which calls
/// the classifier's `lex_skip`.
fn rust_tokens(text: &str) -> Vec<Token<'_>> {
    let mut out = Vec::new();
    let mut i = 0;
    while let Some(c) = text[i..].chars().next() {
        if let Some(next) = skip_rust_literal_or_comment(text, i) {
            if !(text[i..].starts_with("//") || text[i..].starts_with("/*")) {
                out.push(Token {
                    tok: Tok::Literal(&text[i..next]),
                    at: i,
                });
            }
            i = next;
        } else if text[i..].starts_with("r#")
            && text[i + 2..]
                .chars()
                .next()
                .is_some_and(|c| !c.is_ascii_digit() && ident_char(c, true))
        {
            let end = ident_end(text, i + 2);
            out.push(Token {
                tok: Tok::Ident(&text[i + 2..end]),
                at: i,
            });
            i = end;
        } else if ident_char(c, true) {
            let end = ident_end(text, i);
            out.push(Token {
                tok: Tok::Ident(&text[i..end]),
                at: i,
            });
            i = end;
        } else {
            let tok = if "!#$%&'()*+,-./:;<=>?@[]^{|}~".contains(c) {
                Some(Tok::Punct(c))
            } else if rust_whitespace(c) {
                None
            } else {
                Some(Tok::Unknown(c))
            };
            if let Some(tok) = tok {
                out.push(Token { tok, at: i });
            }
            i += c.len_utf8();
        }
    }
    out
}

/// `tokens` as one comparable string: single spaces between tokens, every literal as `<literal>`, every character
/// outside printable ASCII escaped ([`escaped`]).
fn token_shape(tokens: &[Token<'_>]) -> String {
    tokens
        .iter()
        .map(|t| match t.tok {
            Tok::Ident(s) => escaped(s),
            Tok::Punct(c) => c.to_string(),
            Tok::Literal(_) => "<literal>".to_owned(),
            Tok::Unknown(c) => c.escape_unicode().to_string(),
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// The token shape of Rust source `text`.
fn shape_of(text: &str) -> String {
    token_shape(&rust_tokens(text))
}

/// The index of the token that closes the group `tokens[open]` opens (`(`, `[` or `{`), by the nesting of all three.
fn group_end(tokens: &[Token<'_>], open: usize) -> Option<usize> {
    if !matches!(tokens.get(open)?.tok, Tok::Punct('(' | '[' | '{')) {
        return None;
    }
    let mut depth = 0usize;
    for (k, token) in tokens.iter().enumerate().skip(open) {
        match token.tok {
            Tok::Punct('(' | '[' | '{') => depth += 1,
            Tok::Punct(')' | ']' | '}') => {
                depth = depth.checked_sub(1)?;
                if depth == 0 {
                    return Some(k);
                }
            }
            _ => {}
        }
    }
    None
}

/// The 1-based line of byte offset `at` in `text`.
fn line_of(text: &str, at: usize) -> usize {
    text[..at].bytes().filter(|&b| b == b'\n').count() + 1
}

/// The `impl` blocks of `tokens` at item position, as (first body token, closing brace, whether the implementing type is
/// `ProducedEventKind`, read as the last path segment before any generic arguments, after `for` if there is one).
fn impl_blocks(tokens: &[Token<'_>]) -> Vec<(usize, usize, bool)> {
    let mut blocks = Vec::new();
    for (k, token) in tokens.iter().enumerate() {
        let item_position = k == 0
            || matches!(
                tokens[k - 1].tok,
                Tok::Punct(';' | '}' | '{' | ']') | Tok::Ident("unsafe" | "default")
            );
        if token.tok != Tok::Ident("impl") || !item_position {
            continue;
        }
        let Some(open) = (k + 1..tokens.len()).find(|&j| tokens[j].tok == Tok::Punct('{')) else {
            continue;
        };
        let Some(close) = group_end(tokens, open) else {
            continue;
        };
        let header = &tokens[k + 1..open];
        let mut angle = 0i64;
        let mut self_type_from = 0;
        for (j, t) in header.iter().enumerate() {
            match t.tok {
                Tok::Punct('<') => angle += 1,
                Tok::Punct('>') if j == 0 || header[j - 1].tok != Tok::Punct('-') => angle -= 1,
                Tok::Ident("for")
                    if angle == 0 && header.get(j + 1).map(|n| n.tok) != Some(Tok::Punct('<')) =>
                {
                    self_type_from = j + 1;
                }
                _ => {}
            }
        }
        // The implementing type's path: after `for`, or after the impl's own generic parameters.
        let mut path = &header[self_type_from..];
        if self_type_from == 0 && path.first().map(|t| t.tok) == Some(Tok::Punct('<')) {
            let mut depth = 0i64;
            let end = path.iter().position(|t| {
                match t.tok {
                    Tok::Punct('<') => depth += 1,
                    Tok::Punct('>') => depth -= 1,
                    _ => {}
                }
                depth == 0
            });
            path = &path[end.map_or(path.len(), |e| e + 1)..];
        }
        let last = path
            .iter()
            .take_while(|t| !matches!(t.tok, Tok::Punct('<') | Tok::Ident("where")))
            .filter_map(|t| match t.tok {
                Tok::Ident(s) => Some(s),
                _ => None,
            })
            .last();
        blocks.push((open + 1, close, last == Some("ProducedEventKind")));
    }
    blocks
}

/// The variant names product sources reference (D-S1-1): every `ProducedEventKind::<Variant>`, and every
/// `Self::<Variant>` whose innermost `impl` block is one of `ProducedEventKind` (inherent or trait). Read from tokens:
/// a name in a string or comment is not a reference. The completeness scan of [`scan_registry_guard`] and
/// `kind_registry_completeness_derived_from_code`, derived from the production sources themselves, never a hand-written
/// list.
fn referenced_variants(sources: &[(PathBuf, String)]) -> std::collections::BTreeSet<String> {
    let mut referenced = std::collections::BTreeSet::new();
    for (_, text) in sources {
        let tokens = rust_tokens(text);
        let impls = impl_blocks(&tokens);
        for (k, window) in tokens.windows(4).enumerate() {
            let [
                owner,
                Token {
                    tok: Tok::Punct(':'),
                    ..
                },
                Token {
                    tok: Tok::Punct(':'),
                    ..
                },
                Token {
                    tok: Tok::Ident(name),
                    ..
                },
            ] = window
            else {
                continue;
            };
            // Variant names start with an uppercase ASCII letter (methods start lowercase; ALL is the registry).
            if !name.starts_with(|c: char| c.is_ascii_uppercase()) || *name == "ALL" {
                continue;
            }
            let ours = match owner.tok {
                Tok::Ident("ProducedEventKind") => true,
                Tok::Ident("Self") => impls
                    .iter()
                    .filter(|(from, to, _)| *from <= k && k < *to)
                    .min_by_key(|(from, to, _)| to - from)
                    .is_some_and(|(_, _, of_kinds)| *of_kinds),
                _ => false,
            };
            if ours {
                referenced.insert((*name).to_owned());
            }
        }
    }
    referenced
}

/// The registry guard of AC-013-04 (M4-T06 S1, D-S1-1): a token-level whitelist of the one production form of the
/// produced-kind registry, so it admits no unregistered variant and no dynamic producer branch can output one. Strings,
/// raw strings, char literals and comments never count as code.
/// 1. Exactly one `macro_rules! define_produced_event_kinds`, with no `cfg`/`cfg_attr` anywhere in it and exactly its
///    two rules: the `@impl` rule, whose `class()` match is token-equal to `$( Self::$variant => $layers, )*` and which
///    keeps its `ALL` count check, and the public rule, which forwards to the `@impl` rule with its own `extra:` list
///    and nothing else.
/// 2. Outside that definition the name occurs exactly once in the product: one invocation (whatever its delimiter,
///    spacing or path prefix) whose arguments are exactly `ProducedEventKind`, at the top level of a file with no
///    inner attribute, with no attribute on it. No other `macro_rules!` body names it, nothing imports or renames it,
///    and nothing invokes its `@impl` rule.
/// 3. No product source names a variant `ALL` does not register ([`referenced_variants`]).
fn scan_registry_guard(sources: &[(PathBuf, String)]) -> Vec<String> {
    scan_registry_guard_with(sources, true)
}

/// `strict = false` is the pre-low12 checker, used only to prove refusal-set inclusion on identical fixtures.
fn scan_registry_guard_with(sources: &[(PathBuf, String)], strict: bool) -> Vec<String> {
    const NAME: &str = "define_produced_event_kinds";
    let mut violations = Vec::new();
    let registered: std::collections::BTreeSet<String> = ProducedEventKind::ALL
        .iter()
        .map(|k| format!("{k:?}"))
        .collect();
    for variant in referenced_variants(sources) {
        if !registered.contains(&variant) {
            violations.push(format!("unregistered ProducedEventKind::{variant}"));
        }
    }
    let mut definitions = Vec::new();
    let mut invocations = Vec::new();
    for (path, text) in sources {
        let tokens = rust_tokens(text);
        let at = |k: usize| format!("{}:{}", path.display(), line_of(text, tokens[k].at));
        // The brace/bracket/paren depth before each token.
        let mut depth = Vec::with_capacity(tokens.len());
        let mut d = 0usize;
        for token in &tokens {
            if matches!(token.tok, Tok::Punct(')' | ']' | '}')) {
                d = d.saturating_sub(1);
            }
            depth.push(d);
            if matches!(token.tok, Tok::Punct('(' | '[' | '{')) {
                d += 1;
            }
        }
        // Every macro_rules! body: the definition, or another that names it.
        let mut definition = None;
        let mut k = 0;
        while k + 3 < tokens.len() {
            let (Tok::Ident("macro_rules"), Tok::Punct('!'), Tok::Ident(name)) =
                (tokens[k].tok, tokens[k + 1].tok, tokens[k + 2].tok)
            else {
                k += 1;
                continue;
            };
            let Some(close) = group_end(&tokens, k + 3) else {
                violations.push(format!("{}: unclosed macro_rules! {name}", at(k)));
                break;
            };
            let body = &tokens[k + 4..close];
            if name == NAME {
                definitions.push(at(k));
                definition = Some((k, close));
                check_registry_definition(body, &|j| at(k + 4 + j), &mut violations, strict);
            } else if body.iter().any(|t| t.tok == Tok::Ident(NAME)) {
                violations.push(format!(
                    "{}: another macro_rules! body ({name}) names {NAME}: no forwarding macro",
                    at(k)
                ));
            }
            k = close + 1;
        }
        // Every other occurrence of the name: the one invocation, or a violation.
        for (k, token) in tokens.iter().enumerate() {
            if token.tok != Tok::Ident(NAME)
                || definition.is_some_and(|(from, to)| from <= k && k <= to)
            {
                continue;
            }
            let invoked = tokens.get(k + 1).map(|t| t.tok) == Some(Tok::Punct('!'));
            let Some(close) = invoked.then(|| group_end(&tokens, k + 2)).flatten() else {
                violations.push(format!(
                    "{}: names {NAME} outside its definition and its one invocation (an import, a rename or a path)",
                    at(k)
                ));
                continue;
            };
            invocations.push(at(k));
            let args = &tokens[k + 3..close];
            if token_shape(args) != "ProducedEventKind" {
                if token_shape(args).starts_with("@ impl") {
                    violations.push(format!("{}: invokes the @impl rule of {NAME}", at(k)));
                }
                violations.push(format!(
                    "{}: {NAME}! with arguments `{}`, not exactly `ProducedEventKind` (an extra (unregistered) variant or another rule)",
                    at(k),
                    token_shape(args)
                ));
            }
            // The path's first token: back over `::segment`, a leading `::` and `$crate`.
            let mut start = k;
            while start >= 2
                && tokens[start - 1].tok == Tok::Punct(':')
                && tokens[start - 2].tok == Tok::Punct(':')
            {
                start -= 2;
                if start >= 1 && matches!(tokens[start - 1].tok, Tok::Ident(_)) {
                    start -= 1;
                    if start >= 1 && tokens[start - 1].tok == Tok::Punct('$') {
                        start -= 1;
                    }
                }
            }
            if start > 0 && tokens[start - 1].tok == Tok::Punct(']') {
                violations.push(format!(
                    "{}: the {NAME}! invocation carries an attribute",
                    at(k)
                ));
            }
            if depth[start] != 0 {
                violations.push(format!(
                    "{}: the {NAME}! invocation is not at the top level of its file (an item around it)",
                    at(k)
                ));
            }
            if tokens.windows(3).any(|w| {
                w[0].tok == Tok::Punct('#')
                    && w[1].tok == Tok::Punct('!')
                    && w[2].tok == Tok::Punct('[')
            }) {
                violations.push(format!(
                    "{}: the file of the {NAME}! invocation has an inner attribute",
                    at(k)
                ));
            }
        }
    }
    if definitions.len() != 1 {
        violations.push(format!(
            "{} definitions of {NAME}: exactly one ({definitions:?})",
            definitions.len()
        ));
    }
    if invocations.len() != 1 {
        violations.push(format!(
            "{} invocations of {NAME} outside its definition: exactly one ({invocations:?})",
            invocations.len()
        ));
    }
    violations
}

/// The whitelist of the definition of the produced-kind registry macro (`body`: the tokens inside its braces; `at`
/// names a body token's place), see [`scan_registry_guard`] 1.
fn check_registry_definition(
    body: &[Token<'_>],
    at: &dyn Fn(usize) -> String,
    violations: &mut Vec<String>,
    strict: bool,
) {
    for (j, token) in body.iter().enumerate() {
        if matches!(token.tok, Tok::Ident("cfg" | "cfg_attr")) {
            violations.push(format!(
                "{}: cfg in the definition of define_produced_event_kinds!",
                at(j)
            ));
        }
    }
    // The rules: matcher group `=>` transcriber group, separated by `;`.
    let mut rules = Vec::new();
    let mut j = 0;
    while j < body.len() {
        let Some(matcher_end) = group_end(body, j) else {
            violations.push(format!(
                "{}: define_produced_event_kinds! has a rule that is not `(matcher) => {{ transcriber }}`",
                at(j)
            ));
            return;
        };
        let arrow = matcher_end + 1;
        let is_arrow = body.get(arrow).map(|t| t.tok) == Some(Tok::Punct('='))
            && body.get(arrow + 1).map(|t| t.tok) == Some(Tok::Punct('>'));
        let Some(transcriber_end) = is_arrow.then(|| group_end(body, arrow + 2)).flatten() else {
            violations.push(format!(
                "{}: define_produced_event_kinds! has a rule that is not `(matcher) => {{ transcriber }}`",
                at(j)
            ));
            return;
        };
        rules.push((j, matcher_end, arrow + 2, transcriber_end));
        j = transcriber_end + 1;
        if body.get(j).map(|t| t.tok) == Some(Tok::Punct(';')) {
            j += 1;
        }
    }
    let impl_rules: Vec<_> = rules
        .iter()
        .filter(|(m, ..)| token_shape(&body[m + 1..(m + 3).min(body.len())]) == "@ impl")
        .collect();
    let public_matcher = shape_of("($enum_name:ident $(, extra: $( $extra:ident ),+ $(,)? )?)");
    let public_rules: Vec<_> = rules
        .iter()
        .filter(|(m, me, ..)| token_shape(&body[*m..=*me]) == public_matcher)
        .collect();
    if rules.len() != 2 || impl_rules.len() != 1 || public_rules.len() != 1 {
        violations.push(format!(
            "{}: define_produced_event_kinds! must have exactly its @impl rule and its public rule `{public_matcher}`, found {} rules",
            at(0),
            rules.len()
        ));
        return;
    }
    // The @impl rule: one class() whose match is the expected arms, and the ALL count check.
    let &(_, _, from, to) = impl_rules[0];
    let transcriber = &body[from..=to];
    let classes: Vec<usize> = (0..transcriber.len().saturating_sub(1))
        .filter(|&i| {
            transcriber[i].tok == Tok::Ident("fn") && transcriber[i + 1].tok == Tok::Ident("class")
        })
        .collect();
    let arms = classes.first().and_then(|&class| {
        let m = (class..transcriber.len().saturating_sub(2)).find(|&i| {
            transcriber[i].tok == Tok::Ident("match")
                && transcriber[i + 1].tok == Tok::Ident("self")
                && transcriber[i + 2].tok == Tok::Punct('{')
        })?;
        let end = group_end(transcriber, m + 2)?;
        Some(token_shape(&transcriber[m + 3..end]))
    });
    let expected_arms = shape_of("$( Self::$variant => $layers, )*");
    if classes.len() != 1 || arms.as_deref() != Some(expected_arms.as_str()) {
        violations.push(format!(
            "{}: the class() match of define_produced_event_kinds! is not exactly `{expected_arms}` (a wildcard arm, a named or guarded catch-all, a cfg or another arm): {} fn class, arms `{}`",
            at(from),
            classes.len(),
            arms.unwrap_or_default()
        ));
    }
    let count_check = shape_of(
        "const _: () = assert!($enum_name::ALL.len() == [$( $enum_name::$variant, )* $( $enum_name::$extra, )*].len(), \"\");",
    );
    if !token_shape(transcriber).contains(&count_check) {
        violations.push(format!(
            "{}: the @impl rule of define_produced_event_kinds! lacks its ALL count check `{count_check}`",
            at(from)
        ));
    }
    if strict {
        // M4T06S1-201: the exact count assertion is one top-level const, with no gate and no trailing item.
        // A copy nested in an unused fn, or a duplicate assertion, cannot satisfy this check.
        let counts: Vec<usize> = transcriber
            .windows(2)
            .enumerate()
            .filter_map(|(i, pair)| {
                (pair[0].tok == Tok::Ident("const") && pair[1].tok == Tok::Ident("_")).then_some(i)
            })
            .collect();
        let exact = match counts.as_slice() {
            [i] => {
                let mut depth = 0isize;
                for token in &transcriber[..*i] {
                    match token.tok {
                        Tok::Punct('(' | '[' | '{') => depth += 1,
                        Tok::Punct(')' | ']' | '}') => depth -= 1,
                        _ => {}
                    }
                }
                depth == 1
                    && *i > 0
                    && transcriber[*i - 1].tok == Tok::Punct('}')
                    && token_shape(&transcriber[*i..transcriber.len() - 1]) == count_check
            }
            _ => false,
        };
        if !exact {
            violations.push(format!(
                "{}: the ALL count check must be exactly one unconditional top-level item",
                at(from)
            ));
        }
    }
    // The public rule: the @impl rule with the registry's arms and its own `extra:` list, nothing else.
    let &(_, _, from, to) = public_rules[0];
    let transcriber = &body[from + 1..to];
    if strict {
        // M4T06S1-202: compare the whole rule, including each wire literal and layer list, with the registry this
        // candidate compiled. Head/tail agreement alone must not hide extra code or changed/repeated entries.
        let rows = ProducedEventKind::ALL
            .iter()
            .map(|kind| {
                let layers = kind
                    .class()
                    .iter()
                    .map(|layer| format!("Layer::{layer:?}"))
                    .collect::<Vec<_>>()
                    .join(",");
                format!("{kind:?} => ({:?}, &[{layers}]),", kind.as_str())
            })
            .collect::<String>();
        let expected = format!(
            "$crate::define_produced_event_kinds!(@impl $enum_name [{rows}] [ $( $( $extra ),+ )? ]);"
        );
        let expected = rust_tokens(&expected);
        if !transcriber
            .iter()
            .map(|t| t.tok)
            .eq(expected.iter().map(|t| t.tok))
        {
            violations.push(format!(
                "{}: the public rule differs from the whole compiled registry",
                at(from)
            ));
        }
    }
    let head = shape_of("$crate::define_produced_event_kinds!(@impl $enum_name [");
    let tail = shape_of("] [ $( $( $extra ),+ )? ]);");
    let shape = token_shape(transcriber);
    let calls = transcriber
        .iter()
        .filter(|t| t.tok == Tok::Ident("define_produced_event_kinds"))
        .count();
    if calls != 1 || !shape.starts_with(&head) || !shape.ends_with(&tail) {
        violations.push(format!(
            "{}: the public rule of define_produced_event_kinds! passes extras other than its own `extra:` list, or more than its one @impl call: `{}`",
            at(from),
            shape.get(shape.len().saturating_sub(80)..).unwrap_or(&shape)
        ));
    }
}

#[test]
fn kind_registry_completeness_derived_from_code() -> R {
    // Completeness derived from the production sources themselves, never a hand-written list.
    let sources = product_sources()?;
    let referenced = referenced_variants(&sources);
    assert!(
        !referenced.is_empty(),
        "expected production code to reference ProducedEventKind variants"
    );
    let registered: std::collections::BTreeSet<String> = ProducedEventKind::ALL
        .iter()
        .map(|k| format!("{k:?}"))
        .collect();
    for variant in &referenced {
        assert!(
            registered.contains(variant),
            "production code references unregistered ProducedEventKind::{variant}"
        );
    }
    for &kind in ProducedEventKind::ALL {
        assert!(!kind.class().is_empty(), "{kind:?} has empty class()");
        assert_eq!(ProducedEventKind::parse(kind.as_str()), Some(kind));
        assert_eq!(
            EventKind::from_wire(kind.as_str()),
            EventKind::Produced(kind)
        );
    }
    Ok(())
}

#[cfg(debug_assertions)]
#[tokio::test]
async fn kind_registry_debug_unknown_event_helper_roundtrip() -> R {
    let dir = tempfile::tempdir()?;
    let (store, path) = open(&dir)?;
    world(&path, "RUNNING")?;
    let seq = store
        .debug_commit_unknown_event(crate::persistence::DebugUnknownEvent {
            project_id: "p1".to_owned(),
            event_id: "dbg/unknown/1".to_owned(),
            run_id: Some("R".to_owned()),
            kind: "fixture.unknown".to_owned(),
            payload: json!({"source": "debug_helper"}),
        })
        .await?;
    assert!(seq > 0);
    let stored_kind: String = Connection::open(&path)?.query_row(
        "SELECT kind FROM events WHERE event_id = 'dbg/unknown/1'",
        [],
        |r| r.get(0),
    )?;
    assert_eq!(stored_kind, "fixture.unknown");
    let decoded = EventKind::from_wire(&stored_kind);
    assert_eq!(decoded, EventKind::Unknown("fixture.unknown".to_owned()));
    assert!(decoded.is_unknown());
    Ok(())
}

#[test]
fn every_events_insert_is_the_insert_function() -> R {
    // (1), scan: the SQL `INSERT INTO events` appears in the product only in writer::insert's body,
    // NewEvent.kind is ProducedEventKind, no NewEvent uses a raw string/format! kind, and no production
    // code references the debug-only unknown-kind helper.
    let sources = product_sources()?;
    let violations = scan_event_write_guard(&sources);
    assert_eq!(violations, Vec::<String>::new());
    // The scan sees one where it is.
    let writer = std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("src/persistence/writer.rs"),
    )?;
    assert_eq!(
        legacy_body(&writer, "insert").map(|b| b.matches("INSERT INTO events").count()),
        Some(1)
    );
    Ok(())
}

/// AC-013-04 / TEST-013-04 (M4-T06 S1): the product is clean under the construction/INSERT guard and the registry
/// guard, and each bypass negative is detected on its own: a raw kind string where a cancel branch's variant belongs,
/// a second `INSERT INTO events`, and an unregistered dynamic branch (the unclassified variant itself is the
/// `test_013_04_doctests` compile-fail negative in `kinds.rs`). A negative a guard lets through fails this test.
#[test]
fn test_013_04_source_guards_refuse_each_bypass_or_fail() -> R {
    let base = product_sources()?;
    assert_eq!(scan_event_write_guard(&base), Vec::<String>::new());
    assert_eq!(scan_registry_guard(&base), Vec::<String>::new());

    let mut detected: Vec<(&'static str, bool)> = Vec::new();
    let mut check = |label: &'static str, needle: &str, hits: &[String]| {
        let hit = hits.iter().any(|v| v.contains(needle));
        if !hit {
            eprintln!("NOT DETECTED {label}: the guard reported {hits:?}");
        }
        detected.push((label, hit));
    };
    let fake = |name: &str| PathBuf::from(format!("crates/hoh-core/src/persistence/{name}"));

    // Negative 1: a cancel branch turned back into a string kind at a construction site, three spellings.
    for (label, expr) in [
        (
            "raw_kind.format!",
            "format!(\"cancel.{}\", signal.as_str())",
        ),
        ("raw_kind.literal.to_owned", "\"cancel.sigkill\".to_owned()"),
        (
            "raw_kind.replace",
            "\"lease.inspected\".replace(\"lease\", \"cancel\")",
        ),
        // M4T06S1-106: the spellings a text match of the expression missed.
        ("raw_kind.raw_string", "r#\"cancel.sigkill\"#"),
        ("raw_kind.string_from", "String::from(\"cancel.sigkill\")"),
        ("raw_kind.concat", "concat!(\"cancel.\", \"sigkill\")"),
    ] {
        let mut raw = base.clone();
        raw.push((
            fake("control_string.rs"),
            format!(
                "fn step(signal: Signal) -> NewEvent {{ NewEvent {{ project_id: p, event_id: id, run_id: None, kind: {expr}, payload: json!({{}}), intent: Intent::Progress }} }}"
            ),
        ));
        check(
            label,
            "non-ProducedEventKind kind expression",
            &scan_event_write_guard(&raw),
        );
    }

    // Negative 2: a second INSERT INTO events outside writer::insert (plain and schema-qualified).
    for (label, sql) in [
        (
            "bypass_insert.plain",
            "INSERT INTO events(project_id) VALUES (?1)",
        ),
        (
            "bypass_insert.schema_qualified",
            "INSERT OR IGNORE INTO main.events(project_id) VALUES (?1)",
        ),
    ] {
        let mut bypass = base.clone();
        bypass.push((fake("bypass.rs"), format!("const SQL: &str = \"{sql}\";")));
        check(
            label,
            "bypass INSERT INTO events",
            &scan_event_write_guard(&bypass),
        );
    }

    // Negative 3: an unregistered dynamic branch, three ways.
    // (a) The production registry invocation gains an `extra:` variant: in the enum, in neither ALL nor parse.
    let mut extra = base.clone();
    {
        let text = extra
            .iter_mut()
            .find(|(p, _)| p.ends_with("src/kinds.rs"))
            .map(|(_, t)| t)
            .ok_or("kinds.rs missing")?;
        let before = text.clone();
        *text = text.replacen(
            "define_produced_event_kinds!(ProducedEventKind);",
            "define_produced_event_kinds!(ProducedEventKind, extra: CancelZombie);",
            1,
        );
        assert_ne!(&*text, &before, "the registry invocation was not rewritten");
    }
    check(
        "unregistered_branch.extra_variant",
        "extra (unregistered) variant",
        &scan_registry_guard(&extra),
    );
    // (b) The class() match gains a wildcard arm, with which an unclassified variant compiles.
    let mut wildcard = base.clone();
    {
        let text = wildcard
            .iter_mut()
            .find(|(p, _)| p.ends_with("src/kinds.rs"))
            .map(|(_, t)| t)
            .ok_or("kinds.rs missing")?;
        let before = text.clone();
        *text = text.replacen(
            "$( Self::$variant => $layers, )*\n                }",
            "$( Self::$variant => $layers, )*\n                    _ => &[],\n                }",
            1,
        );
        assert_ne!(&*text, &before, "the class() match was not rewritten");
    }
    check(
        "unregistered_branch.wildcard_class_arm",
        "wildcard arm",
        &scan_registry_guard(&wildcard),
    );
    // (c) A branch returns a variant the registry does not list.
    let mut rogue = base.clone();
    rogue.push((
        fake("kinds_rogue.rs"),
        "fn branch(step: SettleStep) -> ProducedEventKind { match step { _ => ProducedEventKind::CancelZombie } }"
            .to_owned(),
    ));
    check(
        "unregistered_branch.unlisted_variant",
        "unregistered ProducedEventKind::CancelZombie",
        &scan_registry_guard(&rogue),
    );

    let missed: Vec<&str> = detected
        .iter()
        .filter(|(_, hit)| !hit)
        .map(|(label, _)| *label)
        .collect();
    assert_eq!(
        missed,
        Vec::<&str>::new(),
        "bypass negatives the guards let through"
    );
    assert_eq!(detected.len(), 11);
    Ok(())
}

/// `base` with the text of `kinds.rs` rewritten by `edit` (a negative whose anchor is gone leaves the clean base, which
/// the guard passes: the negative then counts as not detected, never as a vacuous pass).
fn with_kinds(base: &[(PathBuf, String)], edit: &dyn Fn(&str) -> String) -> Vec<(PathBuf, String)> {
    let mut sources = base.to_vec();
    for (path, text) in &mut sources {
        if path.ends_with("hoh-core/src/kinds.rs") {
            let edited = edit(text);
            if edited == *text {
                eprintln!("the edit left kinds.rs unchanged");
            }
            *text = edited;
        }
    }
    sources
}

/// `base` plus one more product file with `text`.
fn with_file(base: &[(PathBuf, String)], name: &str, text: &str) -> Vec<(PathBuf, String)> {
    let mut sources = base.to_vec();
    sources.push((
        PathBuf::from(format!("crates/hoh-core/src/{name}")),
        text.to_owned(),
    ));
    sources
}

/// AC-013-04 (D-S1-1, M4T06S1-101): the registry guard reads tokens and whitelists the one production form, so each
/// way an unregistered variant could compile past it is detected for its own reason, and registry text inside a string,
/// raw string or comment is never code. A negative the guard lets through, or a false positive, fails this test.
#[test]
fn test_013_04_registry_guard_whitelist_refuses_each_bypass_or_fails() -> R {
    let base = product_sources()?;
    assert_eq!(scan_registry_guard(&base), Vec::<String>::new());

    const CLASS_ARMS: &str = "$( Self::$variant => $layers, )*\n                }";
    const INVOCATION: &str = "define_produced_event_kinds!(ProducedEventKind);";
    const IMPL: &str = "impl ProducedEventKind {\n";
    let arm = |extra: &str| -> String {
        format!("$( Self::$variant => $layers, )*\n                    {extra}\n                }}")
    };
    let invocation = |with: &str| -> Box<dyn Fn(&str) -> String> {
        let with = with.to_owned();
        Box::new(move |text: &str| text.replacen(INVOCATION, &with, 1))
    };

    let mut detected: Vec<(String, bool)> = Vec::new();
    let mut check = |label: &str, needle: &str, sources: &[(PathBuf, String)]| {
        let hits = scan_registry_guard(sources);
        let hit = hits.iter().any(|v| v.contains(needle));
        if !hit {
            eprintln!("NOT DETECTED {label}: the guard reported {hits:?}");
        }
        detected.push((label.to_owned(), hit));
    };

    // The reviewer's R1, whole and by its three parts: a cfg(not(doctest)) named catch-all arm in class(), a `[...]`
    // invocation with `extra: RogueBypass` beside the cfg(doctest) one, and `Self::RogueBypass` in an impl helper.
    let r1_arm = arm("#[cfg(not(doctest))]\n                    other => &[Layer::Project],");
    let r1_invocation = "#[cfg(doctest)]\ndefine_produced_event_kinds!(ProducedEventKind);\n#[cfg(not(doctest))]\ndefine_produced_event_kinds![ProducedEventKind, extra: RogueBypass];";
    let r1_helper = "impl ProducedEventKind {\n    pub const fn rogue_helper() -> Self {\n        Self::RogueBypass\n    }\n";
    let r1 = with_kinds(&base, &|text| {
        text.replacen(CLASS_ARMS, &r1_arm, 1)
            .replacen(INVOCATION, r1_invocation, 1)
            .replacen(IMPL, r1_helper, 1)
    });
    check("R1.whole.class", "class() match", &r1);
    check("R1.whole.invocation", "extra (unregistered) variant", &r1);
    check(
        "R1.whole.self_variant",
        "unregistered ProducedEventKind::RogueBypass",
        &r1,
    );
    check(
        "R1.class_cfg_other_arm",
        "class() match",
        &with_kinds(&base, &|text| text.replacen(CLASS_ARMS, &r1_arm, 1)),
    );
    check(
        "R1.class_cfg",
        "cfg in the definition",
        &with_kinds(&base, &|text| text.replacen(CLASS_ARMS, &r1_arm, 1)),
    );
    check(
        "R1.bracket_invocation_beside_cfg_doctest",
        "invocations of define_produced_event_kinds",
        &with_kinds(&base, &invocation(r1_invocation)),
    );
    check(
        "R1.self_variant_in_impl_helper",
        "unregistered ProducedEventKind::RogueBypass",
        &with_kinds(&base, &|text| text.replacen(IMPL, r1_helper, 1)),
    );

    // The one invocation with an extra variant, by each delimiter, spacing and path prefix.
    for (label, with) in [
        (
            "extra.paren",
            "define_produced_event_kinds!(ProducedEventKind, extra: RogueBypass);",
        ),
        (
            "extra.bracket",
            "define_produced_event_kinds![ProducedEventKind, extra: RogueBypass];",
        ),
        (
            "extra.brace",
            "define_produced_event_kinds! {ProducedEventKind, extra: RogueBypass}",
        ),
        (
            "extra.spaced",
            "define_produced_event_kinds ! ( ProducedEventKind , extra : RogueBypass ) ;",
        ),
        (
            "extra.newlines",
            "define_produced_event_kinds\n!\n[\nProducedEventKind,\nextra:\nRogueBypass\n];",
        ),
        (
            "extra.crate_path",
            "crate::define_produced_event_kinds!(ProducedEventKind, extra: RogueBypass);",
        ),
        (
            "extra.hoh_core_path",
            "::hoh_core::define_produced_event_kinds!(ProducedEventKind, extra: RogueBypass);",
        ),
    ] {
        check(
            label,
            "extra (unregistered) variant",
            &with_kinds(&base, &invocation(with)),
        );
    }
    // An attribute on the one invocation, or an item around it.
    check(
        "invocation.attribute",
        "attribute",
        &with_kinds(
            &base,
            &invocation("#[cfg(not(doctest))]\ndefine_produced_event_kinds!(ProducedEventKind);"),
        ),
    );
    check(
        "invocation.inside_an_item",
        "top level",
        &with_kinds(
            &base,
            &invocation(
                "#[cfg(not(doctest))]\nmod registry {\n    define_produced_event_kinds!(ProducedEventKind);\n}\npub use registry::ProducedEventKind;",
            ),
        ),
    );
    // A second exact invocation elsewhere.
    check(
        "invocation.second",
        "invocations of define_produced_event_kinds",
        &with_file(
            &base,
            "second_registry.rs",
            "crate::define_produced_event_kinds!(ProducedEventKind);\n",
        ),
    );
    // A forwarding macro, and a renamed import of the macro.
    check(
        "forwarding_macro",
        "another macro_rules! body",
        &with_file(
            &base,
            "forward.rs",
            "macro_rules! forward {\n    ($($t:tt)*) => { $crate::define_produced_event_kinds!($($t)*); };\n}\nforward!(RogueKinds, extra: RogueBypass);\n",
        ),
    );
    check(
        "renamed_import",
        "names define_produced_event_kinds",
        &with_file(
            &base,
            "renamed.rs",
            "use crate::define_produced_event_kinds as registry;\nregistry!(RogueKinds, extra: RogueBypass);\n",
        ),
    );
    // A direct call of the @impl rule.
    check(
        "direct_impl_rule",
        "@impl rule",
        &with_file(
            &base,
            "impl_rule.rs",
            "crate::define_produced_event_kinds!(@impl RogueKinds [ RogueA => (\"rogue.a\", &[Layer::Project]) ] [ RogueBypass ]);\n",
        ),
    );
    // Catch-all arms in class(): wildcard, named, underscore-named and guarded.
    for (label, extra) in [
        ("class.wildcard", "_ => &[],"),
        ("class.named_catch_all", "other => &[],"),
        ("class.underscore_named", "_other => &[],"),
        ("class.guarded", "_ if true => &[],"),
        (
            "class.named_variant_arm",
            "Self::RogueBypass => &[Layer::Project],",
        ),
    ] {
        check(
            label,
            "class() match",
            &with_kinds(&base, &|text| text.replacen(CLASS_ARMS, &arm(extra), 1)),
        );
    }
    // A cfg anywhere in the definition, its count check removed, or its own extras list widened.
    check(
        "definition.cfg_attr",
        "cfg in the definition",
        &with_kinds(&base, &|text| {
            text.replacen(
                "        impl $enum_name {",
                "        #[cfg_attr(all(), allow(dead_code))]\n        impl $enum_name {",
                1,
            )
        }),
    );
    check(
        "definition.count_check_removed",
        "count check",
        &with_kinds(&base, &|text| {
            let Some(start) = text.find("        const _: () = assert!(") else {
                return text.to_owned();
            };
            let Some(len) = text[start..].find(");\n") else {
                return text.to_owned();
            };
            format!("{}{}", &text[..start], &text[start + len + 3..])
        }),
    );
    check(
        "definition.extras_widened",
        "extras",
        &with_kinds(&base, &|text| {
            text.replacen(
                "] [ $( $( $extra ),+ )? ]);",
                "] [ RogueBypass $( $( , $extra ),+ )? ]);",
                1,
            )
        }),
    );
    // Unregistered variants named by path: in a function, in an impl of a trait for ProducedEventKind.
    check(
        "variant.path",
        "unregistered ProducedEventKind::RogueBypass",
        &with_file(
            &base,
            "rogue_path.rs",
            "fn f() -> ProducedEventKind { ProducedEventKind::RogueBypass }\n",
        ),
    );
    check(
        "variant.self_in_trait_impl",
        "unregistered ProducedEventKind::RogueDefault",
        &with_file(
            &base,
            "rogue_default.rs",
            "impl Default for crate::kinds::ProducedEventKind {\n    fn default() -> Self {\n        Self::RogueDefault\n    }\n}\n",
        ),
    );

    // No false positive: registry text in a string, raw string, byte string or comment is no code, and `Self::X` in an
    // impl of another type is that type's.
    let mut clean: Vec<(String, Vec<String>)> = Vec::new();
    for (label, text) in [
        (
            "string",
            "const S: &str = \"define_produced_event_kinds![ProducedEventKind, extra: RogueBypass]; ProducedEventKind::RogueBypass\";\n",
        ),
        (
            "raw_string",
            "const S: &str = r#\"define_produced_event_kinds!{ProducedEventKind, extra: RogueBypass} \"_ => &[]\" ProducedEventKind::RogueBypass macro_rules! f { () => { define_produced_event_kinds!(@impl X [] [Y]); } }\"#;\n",
        ),
        (
            "byte_string",
            "const B: &[u8] = b\"define_produced_event_kinds!(ProducedEventKind, extra: RogueBypass);\";\n",
        ),
        (
            "line_comment",
            "fn f() {} // define_produced_event_kinds!(ProducedEventKind, extra: RogueBypass); ProducedEventKind::RogueBypass\n",
        ),
        (
            "block_comment",
            "/* define_produced_event_kinds![ProducedEventKind, extra: RogueBypass];\n   impl ProducedEventKind { fn g() -> Self { Self::RogueBypass } } */\nfn g() {}\n",
        ),
        (
            "other_type_impl",
            "impl From<ProducedEventKind> for OtherKind {\n    fn from(_: ProducedEventKind) -> Self {\n        Self::Produced\n    }\n}\n",
        ),
    ] {
        clean.push((
            label.to_owned(),
            scan_registry_guard(&with_file(&base, "fp.rs", text)),
        ));
    }
    clean.push((
        "kinds_raw_string_before_the_macro".to_owned(),
        scan_registry_guard(&with_kinds(&base, &|text| {
            format!("const _CLASS: &str = r#\"fn class(self) {{ match self {{ _ => &[] }} }} define_produced_event_kinds!(ProducedEventKind, extra: X);\"#;\n{text}")
        })),
    ));
    let false_positives: Vec<&(String, Vec<String>)> =
        clean.iter().filter(|(_, hits)| !hits.is_empty()).collect();

    let missed: Vec<&str> = detected
        .iter()
        .filter(|(_, hit)| !hit)
        .map(|(label, _)| label.as_str())
        .collect();
    assert_eq!(
        (missed, false_positives),
        (Vec::<&str>::new(), Vec::new()),
        "registry bypasses the guard let through, and registry text in literals or comments it took for code"
    );
    assert_eq!(detected.len(), 30);
    assert_eq!(clean.len(), 7);
    Ok(())
}

/// AC-013-04 (D-S1-1 item 5, M4T06S1-106): a function returning `NewEvent` by a qualified path (`-> writer::NewEvent`,
/// as `persistence/public.rs` does) has a body, not a literal: the literal inside it is the one read, and a raw kind
/// there is refused for its own reason.
#[test]
fn test_013_04_event_write_guard_reads_a_qualified_return_type_as_a_type() {
    let path = PathBuf::from("crates/hoh-core/src/persistence/qualified.rs");
    let clean = "fn gap() -> writer::NewEvent {\n    let payload = json!({});\n    writer::NewEvent {\n        intent: writer::Intent::Record,\n        event_id: id,\n        kind: PublicKind::Gap.produced_kind(),\n        payload,\n    }\n}\nfn again(e: NewEvent) -> crate::persistence::writer::NewEvent {\n    crate::persistence::writer::NewEvent { kind, ..e }\n}\n";
    let ours = |hits: Vec<String>| -> Vec<String> {
        hits.into_iter()
            .filter(|v| v.contains("qualified.rs"))
            .collect()
    };
    assert_eq!(
        ours(scan_event_write_guard(&[(path.clone(), clean.to_owned())])),
        Vec::<String>::new()
    );
    let raw = clean.replacen("PublicKind::Gap.produced_kind()", "r#\"public.gap\"#", 1);
    assert_eq!(
        ours(scan_event_write_guard(&[(path.clone(), raw)])),
        vec![format!(
            "{}:3: non-ProducedEventKind kind expression `<literal>`",
            path.display()
        )]
    );
}

/// AC-013-04 (D-S1-1 item 5, M4T06S1-106): the product view of a source leaves out its inline test module and the
/// `#[cfg(test)]` items after it, and nothing else: product code after the test module is scanned.
#[test]
fn test_013_04_product_view_keeps_product_code_after_the_test_module() {
    let text = "fn before() {}\n#[cfg(test)]\nmod tests {\n    fn t() { let s = \"}\"; }\n}\n#[cfg(test)]\n#[test]\nfn later_test() {}\npub fn after() { let _ = \"INSERT INTO events(project_id) VALUES (1)\"; }\n";
    let view = product_view(text);
    assert!(view.contains("fn before()"), "{view}");
    assert!(!view.contains("fn t()"), "{view}");
    assert!(!view.contains("fn later_test()"), "{view}");
    assert!(
        view.contains("pub fn after()"),
        "product code after the test module was cut: {view}"
    );
    // The event-write guard sees the second INSERT there.
    let sources = vec![(
        PathBuf::from("crates/hoh-core/src/persistence/after.rs"),
        view,
    )];
    assert!(
        scan_event_write_guard(&sources)
            .iter()
            .any(|v| v.contains("bypass INSERT INTO events")),
        "the INSERT after the test module was not scanned"
    );
}

/// The Rust string literals of `text` (with their line continuations), roughly: enough for SQL. Read through the source
/// guards' one lexer (D-S1-1 item 5): raw strings whole, whatever quotes they hold; nothing from a comment or a char
/// literal. An escaped character is kept without its backslash.
fn literals(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    for token in rust_tokens(text) {
        let Tok::Literal(literal) = token.tok else {
            continue;
        };
        let literal = literal.strip_prefix('b').unwrap_or(literal);
        if let Some(raw) = literal.strip_prefix('r') {
            let hashes = raw.len() - raw.trim_start_matches('#').len();
            let inner = &raw[hashes..raw.len() - hashes];
            out.push(
                inner
                    .strip_prefix('"')
                    .and_then(|s| s.strip_suffix('"'))
                    .unwrap_or(inner)
                    .to_owned(),
            );
        } else if let Some(inner) = literal.strip_prefix('"') {
            let inner = inner.strip_suffix('"').unwrap_or(inner);
            let mut s = String::new();
            let mut escaped = false;
            for c in inner.chars() {
                if escaped {
                    escaped = false;
                    s.push(c);
                } else if c == '\\' {
                    escaped = true;
                } else {
                    s.push(c);
                }
            }
            out.push(s);
        }
    }
    out
}

/// The SQL literals of `text` that read a Record kind by run without `hold::of_run`: a `<alias>.kind = '<kind>'` (or
/// `kind = '<kind>'`) of a kind in RECORD_KINDS whose alias is matched by `run_id =` in the same literal.
fn record_reads_by_run(text: &str) -> Vec<String> {
    let mut found = Vec::new();
    for literal in literals(text) {
        for kind in super::RECORD_KINDS {
            let quoted = format!("kind = '{kind}'");
            let mut rest = literal.as_str();
            while let Some(at) = rest.find(&quoted) {
                let before = &rest[..at];
                let alias: String = before
                    .chars()
                    .rev()
                    .skip_while(|c| *c == '.')
                    .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                    .collect::<String>()
                    .chars()
                    .rev()
                    .collect();
                let dotted = before.ends_with('.');
                let needle = if dotted {
                    format!("{alias}.run_id =")
                } else {
                    "run_id =".to_owned()
                };
                let by_run = if dotted {
                    literal.contains(&needle)
                } else {
                    // Unqualified: a `run_id =` not preceded by an alias's dot.
                    literal
                        .match_indices(&needle)
                        .any(|(i, _)| !literal[..i].ends_with('.'))
                };
                if by_run {
                    found.push(format!("{kind}: {}", literal.trim()));
                }
                rest = &rest[at + quoted.len()..];
            }
        }
    }
    found
}

/// The by-run reads of a Record kind in persistence's `sources`, each as `path: hit` ([`record_reads_by_run`]).
fn record_read_violations(sources: &[(PathBuf, String)]) -> Vec<String> {
    let mut found = Vec::new();
    for (path, text) in sources {
        if !path.to_string_lossy().contains("persistence") {
            continue;
        }
        for hit in record_reads_by_run(text) {
            found.push(format!("{}: {hit}", path.display()));
        }
    }
    found
}

#[test]
fn every_read_of_a_record_kind_by_run_goes_through_of_run() -> R {
    // (1), scan: in persistence, an SQL literal naming a Record kind and selecting it by `run_id =` reads only the
    // run's own rows and misses its project-scoped Records: such reads go through `hold::of_run`.
    assert_eq!(
        record_read_violations(&product_sources()?),
        Vec::<String>::new()
    );
    // The scan itself: a read by run, by alias, and the ones it lets be.
    assert_eq!(
        record_reads_by_run(
            r#""SELECT 1 FROM events WHERE run_id = ?1 AND kind = 'candidate.stale'""#
        )
        .len(),
        1
    );
    assert_eq!(
        record_reads_by_run(
            r#""SELECT 1 FROM events s WHERE s.run_id = ?1 AND s.kind = 'issue.resolved'""#
        )
        .len(),
        1
    );
    assert!(
        record_reads_by_run(
            r#""SELECT 1 FROM events o, events f WHERE o.run_id = ?1 AND f.kind = 'candidate.reconcile_failed'""#
        )
        .is_empty()
    );
    assert!(
        record_reads_by_run(
            r#"&format!("SELECT 1 FROM events s WHERE {} AND s.kind = 'candidate.stale'", of_run("s", "?1"))"#
        )
        .is_empty()
    );
    Ok(())
}

#[test]
fn a_failure_is_never_a_stopped_runs_held_or_run_stopped() {
    // Rule 2 (c): the recorders of failures take only a Failure, which neither form of a stopped run's refusal makes.
    for stopped in [
        PersistError::Held {
            run: "R".to_owned(),
            state: RunState::Completed,
        },
        PersistError::RunStopped {
            run: "R".to_owned(),
            state: RunState::Incomplete,
        },
    ] {
        assert!(
            matches!(
                super::Failure::try_from(stopped),
                Err(PersistError::Held { .. } | PersistError::RunStopped { .. })
            ),
            "a stopped run's refusal is no failure"
        );
    }
    let failure = super::Failure::try_from(PersistError::Storage("disk".to_owned()));
    assert_eq!(
        failure.map(|f| f.to_string()).ok().as_deref(),
        Some("storage error: disk")
    );
}

/// R's candidates: C1 superseded by C2's freeze (history), C3 VERIFYING under an open round (a live obligation).
const CANDIDATES: &str = "
INSERT INTO specs(spec_id, project_id, sha256, revision) VALUES ('s1', 'p1', printf('%064d', 1), 1);
INSERT INTO candidates(candidate_id, run_id, git_commit, git_tree, spec_sha256, environment_sha256, test_plan_sha256,
  source_path, state, created_at) VALUES
  ('C1', 'R', printf('%040d', 1), printf('%040d', 1), printf('%064d', 1), printf('%064d', 2), printf('%064d', 3),
   '/repo', 'VERIFYING', '2026-11-15T00:00:00Z'),
  ('C2', 'R', printf('%040d', 2), printf('%040d', 2), printf('%064d', 1), printf('%064d', 2), printf('%064d', 3),
   '/repo', 'FROZEN', '2026-11-15T00:00:00Z'),
  ('C3', 'R', printf('%040d', 3), printf('%040d', 3), printf('%064d', 1), printf('%064d', 2), printf('%064d', 3),
   '/repo', 'VERIFYING', '2026-11-15T00:00:00Z');
INSERT INTO events(project_id, event_id, run_id, kind, payload_json, created_at) VALUES
  ('p1', 'C1/round', 'R', 'verification.round_opened', '{\"round_id\": \"rd1\", \"candidate_id\": \"C1\"}',
   '2026-11-15T00:00:00Z'),
  ('p1', 'C2/frozen', 'R', 'candidate.frozen', '{\"candidate_id\": \"C2\", \"superseded\": [\"C1\"]}',
   '2026-11-15T00:00:00Z'),
  ('p1', 'C3/round', 'R', 'verification.round_opened', '{\"round_id\": \"rd3\", \"candidate_id\": \"C3\"}',
   '2026-11-15T00:00:00Z');
";

#[tokio::test]
async fn a_stopped_runs_history_is_recovered_as_records_and_its_live_obligation_waits() -> R {
    // (5)–(7) of the test plan, as far as the two predicates go: on a stopped run, a superseded candidate's recovery is
    // history — wanted at the host's start, written as Records (project-scoped), its failure only
    // candidate.reconcile_failed — while a live obligation is neither due nor wanted, and its write would be Held.
    for state in [RunState::Completed, RunState::Incomplete] {
        let dir = tempfile::tempdir()?;
        let (store, path) = open(&dir)?;
        let (from, through) = path_to(state);
        world(&path, from)?;
        Connection::open(&path)?.execute_batch(CANDIDATES)?;
        for (n, to) in through.into_iter().enumerate() {
            enter(&store, &path, to, &format!("move-{n}")).await?;
        }
        let reader = store.reader()?;
        assert!(reader.start_recovery_wanted("C1")?, "{state:?}");
        assert!(!reader.start_recovery_wanted("C3")?, "{state:?}");
        assert!(!reader.recovery_due("C1")?);
        assert!(!reader.recovery_due("C3")?);
        let now = std::time::SystemTime::now();
        store
            .record_start_recovery("C1", Err((true, "lost".to_owned())), now)
            .await?;
        store.record_recovery("C1", Ok(1), now).await?;
        let written: Vec<(Option<String>, String, Value)> = events(&path)?
            .into_iter()
            .filter(|e| e.4["candidate_id"] == "C1" && e.3 != "verification.round_opened")
            .map(|e| (e.2, e.3, e.4["run_id"].clone()))
            .collect();
        assert_eq!(
            written,
            [
                (None, "candidate.reconcile_failed".to_owned(), json!("R")),
                (None, "candidate.reconcile_recovered".to_owned(), json!("R"))
            ],
            "{state:?}"
        );
        assert_eq!(stopped(&path)?, Some(state));
        // The live obligation's recovery, were it tried, is the run's progress: Held.
        let refused = store
            .record_recovery("C3", Err((false, "x".to_owned())), now)
            .await;
        assert!(
            matches!(refused, Err(PersistError::Held { .. })),
            "{state:?}: {refused:?}"
        );
        // It is due again once the run leaves its stop (INCOMPLETE takes a CancelRun).
        if state == RunState::Incomplete {
            store.submit_command(cancel(revision(&path)?)).await?;
            assert!(store.reader()?.recovery_due("C3")?);
        }
    }
    Ok(())
}

// M2T13R-02: whether a run is stopped is read without its history, and equals the ADR's definition read from it.

/// The ADR's own definition of a stopped run, read from R's whole history: in G, and R's latest event the run.result of
/// that state (docs/adr/ADR-031.md correction D). The reference [`super::stopped`]'s indexed reading must equal.
fn stopped_by_history(path: &Path) -> R<bool> {
    Ok(Connection::open(path)?.query_row(
        "SELECT EXISTS(SELECT 1 FROM runs r WHERE r.run_id = 'R' \
           AND r.state IN ('COMPLETED', 'FAILED', 'CANCELLED', 'INCOMPLETE') \
           AND (SELECT e.kind || '/' || coalesce(json_extract(e.payload_json, '$.state'), '') FROM events e \
                WHERE e.run_id = 'R' ORDER BY e.seq DESC LIMIT 1) = 'run.result/' || r.state)",
        [],
        |r| r.get(0),
    )?)
}

/// After `step`: the store's reading of R's stop equals the ADR's.
fn same(path: &Path, step: &str) -> R {
    assert_eq!(
        stopped(path)?.is_some(),
        stopped_by_history(path)?,
        "{step}: {:?}",
        events(path)?.iter().rev().take(3).collect::<Vec<_>>()
    );
    Ok(())
}

/// R moved by a compare-and-set that changes nothing but its revision, with no event (`Touch`).
async fn touch(store: &Store, path: &Path) -> R<Result<(), PersistError>> {
    Ok(store
        .commit(Commit {
            cas: vec![StateCas {
                id: "R".to_owned(),
                expected_revision: revision(path)?,
                change: Change::Touch(writer::Entity::Run),
            }],
            ..Commit::default()
        })
        .await
        .map(drop))
}

/// A ResumeRun of R at `revision`.
fn resume(revision: i64) -> SubmitCommand {
    SubmitCommand {
        command_id: format!("c-resume-{revision}"),
        idempotency_key: format!("k-resume-{revision}"),
        kind: "ResumeRun".to_owned(),
        target: RunTarget::Resume,
        event: event(
            &format!("e-resume-{revision}"),
            Some("R"),
            ProducedEventKind::RunResumed,
            Intent::Progress,
        ),
        ..cancel(revision)
    }
}

#[tokio::test]
async fn a_runs_stop_read_by_its_current_results_id_is_the_adrs_on_every_path() -> R {
    // M2T13R-02: `stopped` reads R's latest run.result by the (run_id, kind, seq) index and its id's revision, not R's
    // whole history. It equals the ADR's definition (latest event the result of the state) because every transaction
    // that leaves R in G with its revision moved ends with R's result at that revision, and every event of a stopped R
    // is a command's, which moves it. Walked here on every path a run's events take around its stops.
    // Each state of G and the stay states, entered by a commit; then a Record, Progress, a Touch with no event.
    for state in [
        RunState::Completed,
        RunState::Failed,
        RunState::Cancelled,
        RunState::Incomplete,
        RunState::Paused,
        RunState::Blocked,
    ] {
        let dir = tempfile::tempdir()?;
        let (store, path) = stopped_world(&dir, state).await?;
        same(&path, &format!("{state:?} entered"))?;
        store
            .commit(Commit {
                events: vec![event(
                    "rec",
                    Some("R"),
                    ProducedEventKind::RunnerDiagnostic,
                    Intent::Record,
                )],
                ..Commit::default()
            })
            .await?;
        same(&path, &format!("{state:?} a record"))?;
        let _held = store
            .commit(Commit {
                events: vec![event(
                    "prog",
                    Some("R"),
                    ProducedEventKind::AttemptCreated,
                    Intent::Progress,
                )],
                ..Commit::default()
            })
            .await;
        same(&path, &format!("{state:?} progress"))?;
        // A Touch with no event; then, in one transaction, a Touch and Progress (M2T13R-100: a stopped run is moved
        // by its command only, so both are Held for G; a stay state's are written).
        let touched = touch(&store, &path).await?;
        assert_eq!(
            touched.is_err(),
            G.contains(&state),
            "{state:?} touched: {touched:?}"
        );
        same(&path, &format!("{state:?} touched"))?;
        let _held = store
            .commit(Commit {
                events: vec![event(
                    "prog2",
                    Some("R"),
                    ProducedEventKind::AttemptCreated,
                    Intent::Progress,
                )],
                ..Commit::default()
            })
            .await;
        same(&path, &format!("{state:?} progress after the touch"))?;
        let together = store
            .commit(Commit {
                cas: vec![StateCas {
                    id: "R".to_owned(),
                    expected_revision: revision(&path)?,
                    change: Change::Touch(writer::Entity::Run),
                }],
                events: vec![event(
                    "prog3",
                    Some("R"),
                    ProducedEventKind::AttemptCreated,
                    Intent::Progress,
                )],
                ..Commit::default()
            })
            .await;
        assert_eq!(
            together.is_err(),
            G.contains(&state),
            "{state:?} a touch and progress in one transaction: {together:?}"
        );
        same(
            &path,
            &format!("{state:?} a touch and progress in one transaction"),
        )?;
    }
    // INCOMPLETE: a command that keeps R in G moves it and ends with its result; one that does not is refused.
    let dir = tempfile::tempdir()?;
    let (store, path) = stopped_world(&dir, RunState::Incomplete).await?;
    drop(store);
    let ctx = Ctx::quiet();
    let mut conn = Connection::open(&path)?;
    let tx = writer::begin(&mut conn, &ctx)?;
    super::command(&tx, "R")?;
    writer::insert_event(
        &tx,
        &event(
            "commanded",
            Some("R"),
            ProducedEventKind::InputAccepted,
            Intent::Progress,
        ),
    )?;
    let refused = writer::commit(tx, &ctx);
    assert!(
        matches!(refused, Err(PersistError::IntegrityViolation(_))),
        "{refused:?}"
    );
    same(&path, "a command that does not move its stopped run")?;
    let tx = writer::begin(&mut conn, &ctx)?;
    super::command(&tx, "R")?;
    let current = revision(&path)?;
    writer::write(
        &tx,
        &Commit {
            cas: vec![StateCas {
                id: "R".to_owned(),
                expected_revision: current,
                change: Change::Touch(writer::Entity::Run),
            }],
            events: vec![event(
                "commanded",
                Some("R"),
                ProducedEventKind::InputAccepted,
                Intent::Progress,
            )],
            ..Commit::default()
        },
        &ctx,
    )?;
    writer::commit(tx, &ctx)?;
    same(&path, "a command that moves its stopped run")?;
    assert_eq!(stopped(&path)?, Some(RunState::Incomplete));
    drop(conn);
    // INCOMPLETE left by ResumeRun and entered again; left by CancelRun.
    let (store, _) = open(&dir)?;
    store.submit_command(resume(revision(&path)?)).await?;
    same(&path, "resumed")?;
    enter(&store, &path, RunState::Incomplete, "again").await?;
    same(&path, "INCOMPLETE again")?;
    assert_eq!(stopped(&path)?, Some(RunState::Incomplete));
    store.submit_command(cancel(revision(&path)?)).await?;
    same(&path, "cancel requested")?;
    // A run SQL put into G with no result, and its progress.
    let dir = tempfile::tempdir()?;
    let (store, path) = open(&dir)?;
    world(&path, "INCOMPLETE")?;
    same(&path, "seeded")?;
    store
        .commit(Commit {
            events: vec![event(
                "after",
                Some("R"),
                ProducedEventKind::AttemptCreated,
                Intent::Progress,
            )],
            ..Commit::default()
        })
        .await?;
    same(&path, "seeded, then progress")?;
    Ok(())
}

#[tokio::test]
async fn whether_a_run_is_stopped_is_read_without_its_history() -> R {
    // M2T13R-02: the stop's reading does the same work for a run with 1 000 events as for one with 100 000 (SQLite's
    // VM steps of its statement), stopped or not.
    let mut steps = Vec::new();
    for history in [1_000, 100_000] {
        for stopped_now in [true, false] {
            let dir = tempfile::tempdir()?;
            let (store, path) = stopped_world(&dir, RunState::Incomplete).await?;
            drop(store);
            let conn = Connection::open(&path)?;
            // R's history before its stop: `history` events of a few kinds, then its result again last.
            conn.execute_batch(&format!(
                "CREATE TEMP TABLE result AS SELECT * FROM events WHERE kind = 'run.result';
                 DELETE FROM ui_event_index WHERE seq IN (SELECT seq FROM events WHERE kind = 'run.result'); DELETE FROM events WHERE kind = 'run.result';
                 WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < {history})
                 INSERT INTO events(project_id, event_id, run_id, kind, payload_json, created_at)
                   SELECT 'p1', 'h' || i, 'R', 'k' || (i % 7), '{{}}', '2026-11-15T00:00:00Z' FROM n;
                 INSERT INTO events(project_id, event_id, run_id, kind, payload_json, created_at)
                   SELECT project_id, event_id, run_id, kind, payload_json, created_at FROM temp.result;"
            ))?;
            if !stopped_now {
                conn.execute_batch(
                    "INSERT INTO events(project_id, event_id, run_id, kind, payload_json, created_at) VALUES
                       ('p1', 'later', 'R', 'k1', '{}', '2026-11-15T00:00:00Z');
                     UPDATE runs SET revision = revision + 1 WHERE run_id = 'R';",
                )?;
            }
            let mut statement = conn.prepare(&format!(
                "SELECT state FROM main.runs WHERE run_id = ?1 AND {}",
                super::stopped_sql("?1")
            ))?;
            let found = statement.exists(params!["R"])?;
            assert_eq!(found, stopped_now, "{history}");
            steps.push((
                history,
                stopped_now,
                statement.get_status(rusqlite::StatementStatus::VmStep),
            ));
        }
    }
    for stopped_now in [true, false] {
        let of = |history: i64| {
            steps
                .iter()
                .find(|(h, s, _)| *h == history && *s == stopped_now)
                .map(|(.., n)| *n)
                .unwrap_or(i32::MAX)
        };
        assert!(
            of(100_000) <= of(1_000) + 10,
            "stopped {stopped_now}: {steps:?}"
        );
    }
    Ok(())
}

// M2T13R-03 (the runner's unrecovered candidates): one indexed rule for the runner's tick and the stall detector's (d).

/// The rule as it was written before (one scan of the history per failure): the reference of the indexed statement.
fn unrecovered_by_history(path: &Path) -> R<std::collections::BTreeSet<String>> {
    let conn = Connection::open(path)?;
    let mut statement = conn.prepare(&format!(
        "SELECT DISTINCT json_extract(f.payload_json, '$.candidate_id') FROM events f \
         WHERE f.kind = 'candidate.reconcile_failed' \
         AND f.seq > coalesce((SELECT max(r.seq) FROM events r WHERE r.kind = 'candidate.reconcile_recovered' \
           AND json_extract(r.payload_json, '$.candidate_id') = json_extract(f.payload_json, '$.candidate_id')), 0) \
         AND NOT EXISTS(SELECT 1 FROM events s WHERE s.kind = 'candidate.stale' AND {} \
           AND json_extract(s.payload_json, '$.reason') = 'evidence_unrecoverable' \
           AND json_extract(s.payload_json, '$.candidate_id') = json_extract(f.payload_json, '$.candidate_id'))",
        super::of_run(
            "s",
            "(SELECT run_id FROM candidates WHERE candidate_id = json_extract(f.payload_json, '$.candidate_id'))"
        )
    ))?;
    let rows = statement.query_map([], |r| r.get(0))?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// `verification::live_obligation` as it was written before (the project's history read by kind): the reference.
fn live_obligation_by_history(conn: &Connection, candidate: &str) -> R<bool> {
    Ok(conn.query_row(
        &format!(
            "SELECT EXISTS(SELECT 1 FROM candidates c WHERE c.candidate_id = ?1 \
               AND c.state IN ('VERIFYING', 'REJECTED', 'INVALID')) \
             AND EXISTS(SELECT 1 FROM events o WHERE o.kind = 'verification.round_opened' \
               AND json_extract(o.payload_json, '$.candidate_id') = ?1 AND NOT EXISTS(SELECT 1 FROM events x \
                 WHERE x.kind = 'verification.round_closed' \
                 AND json_extract(x.payload_json, '$.round_id') = json_extract(o.payload_json, '$.round_id'))) \
             AND NOT EXISTS(SELECT 1 FROM events s WHERE s.kind = 'candidate.stale' \
               AND {} AND json_extract(s.payload_json, '$.candidate_id') = ?1) \
             AND NOT EXISTS(SELECT 1 FROM events f, json_each(f.payload_json, '$.superseded') v \
               WHERE f.kind = 'candidate.frozen' AND f.run_id = (SELECT run_id FROM candidates \
               WHERE candidate_id = ?1) AND v.value = ?1)",
            super::of_run("s", "(SELECT run_id FROM candidates WHERE candidate_id = ?1)")
        ),
        params![candidate],
        |r| r.get(0),
    )?)
}

/// `Reader::recovery_not_before`'s read as it was written before: the reference.
fn last_failure_by_history(
    conn: &Connection,
    candidate: &str,
) -> R<Option<crate::persistence::recovery::Failed>> {
    let mut statement = conn.prepare(
        "SELECT json_extract(f.payload_json, '$.attempt'), json_extract(f.payload_json, '$.at_ms') FROM events f \
         WHERE f.kind = 'candidate.reconcile_failed' AND json_extract(f.payload_json, '$.candidate_id') = ?1 \
         AND f.seq > coalesce((SELECT max(r.seq) FROM events r WHERE r.kind = 'candidate.reconcile_recovered' \
           AND json_extract(r.payload_json, '$.candidate_id') = ?1), 0) ORDER BY f.seq DESC LIMIT 1",
    )?;
    let mut rows = statement.query_map(params![candidate], |r| Ok((r.get(0)?, r.get(1)?)))?;
    Ok(rows.next().transpose()?)
}

/// `closing::held_by_recovery` as it was written before (the project's history read by kind for each round): the
/// reference.
fn held_by_recovery_by_history(
    conn: &Connection,
    run: &str,
) -> R<std::collections::BTreeSet<String>> {
    let mut statement = conn.prepare(
        "SELECT t.value FROM events o, json_each(o.payload_json, '$.tasks') t \
         WHERE o.kind = ?1 AND o.run_id = ?2 AND EXISTS(SELECT 1 FROM events f \
           WHERE f.kind = 'candidate.reconcile_failed' \
           AND json_extract(f.payload_json, '$.candidate_id') = json_extract(o.payload_json, '$.candidate_id') \
           AND f.seq > coalesce((SELECT max(r.seq) FROM events r WHERE r.kind = 'candidate.reconcile_recovered' \
             AND json_extract(r.payload_json, '$.candidate_id') = json_extract(o.payload_json, '$.candidate_id')), 0))",
    )?;
    let rows = statement.query_map(params!["verification.round_opened", run], |r| r.get(0))?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// The judgment as `closing::superseded`, `reports::stale_reason`, `verification::live_obligation`, record_recovery and
/// `Reader::start_recovery_wanted` read it before (a scan of the run's events and every Record): a `candidate.stale`
/// of run `run` naming `candidate`, for `reason` when one is given — the reference.
fn judged_by_history(
    conn: &Connection,
    candidate: &str,
    run: &str,
    reason: Option<&str>,
) -> R<bool> {
    Ok(conn.query_row(
        &format!(
            "SELECT EXISTS(SELECT 1 FROM events s WHERE {} AND s.kind = 'candidate.stale' \
               AND json_extract(s.payload_json, '$.candidate_id') = ?1 \
               AND (?3 IS NULL OR json_extract(s.payload_json, '$.reason') = ?3))",
            super::of_run("s", "?2")
        ),
        params![candidate, run, reason],
        |r| r.get(0),
    )?)
}

/// `closing::record_recovery`'s reads as it made them before (every event of the kind naming the candidate): its
/// failures, its recoveries and the payloads of its failures since its last recovery — the reference.
fn streak_by_history(conn: &Connection, candidate: &str) -> R<(u64, u64, Vec<Value>)> {
    let of = |kind: &str| -> R<Vec<(i64, Value)>> {
        let mut statement = conn.prepare(
            "SELECT seq, payload_json FROM events WHERE kind = ?1 AND json_extract(payload_json, '$.candidate_id') = ?2 \
             ORDER BY seq",
        )?;
        let rows = statement.query_map(params![kind, candidate], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
        })?;
        rows.map(|row| {
            let (seq, payload) = row?;
            Ok((seq, serde_json::from_str(&payload)?))
        })
        .collect()
    };
    let recovered = of("candidate.reconcile_recovered")?;
    let failed = of("candidate.reconcile_failed")?;
    let since = recovered.last().map_or(0, |(seq, _)| *seq);
    Ok((
        u64::try_from(failed.len())?,
        u64::try_from(recovered.len())?,
        failed
            .into_iter()
            .filter(|(seq, _)| *seq > since)
            .map(|(_, payload)| payload)
            .collect(),
    ))
}

/// Rounds of C1 and C3 that name their verifier tasks (CANDIDATES' rounds name none).
const ROUNDS_WITH_TASKS: &str = "
INSERT INTO events(project_id, event_id, run_id, kind, payload_json, created_at) VALUES
  ('p1', 'C1/round-b', 'R', 'verification.round_opened',
   '{\"round_id\": \"rd1b\", \"candidate_id\": \"C1\", \"tasks\": {\"qa\": \"Q-C1\", \"reviewer\": \"V-C1\"}}', 'x'),
  ('p1', 'C3/round-b', 'R', 'verification.round_opened',
   '{\"round_id\": \"rd3b\", \"candidate_id\": \"C3\", \"tasks\": {\"qa\": \"Q-C3\", \"reviewer\": \"V-C3\"}}', 'x');
";

/// After `step`: the indexed reads of the recovery give what the rules they replace give — the unrecovered set for
/// every run and each run's own candidates' part of it, each candidate's live obligation and last failure, and each
/// run's verifier tasks held by a recovery.
fn same_recovery_reads(path: &Path, step: &str) -> R<std::collections::BTreeSet<String>> {
    let conn = Connection::open(path)?;
    let runs: Vec<String> = conn
        .prepare("SELECT run_id FROM runs")?
        .query_map([], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    for run in &runs {
        assert_eq!(
            super::super::closing::held_by_recovery(&conn, run)?,
            held_by_recovery_by_history(&conn, run)?,
            "{step}: verifiers of {run} held by a recovery"
        );
    }
    let candidates: Vec<String> = conn
        .prepare("SELECT candidate_id FROM candidates")?
        .query_map([], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    for candidate in &candidates {
        assert_eq!(
            super::super::verification::live_obligation(&conn, candidate)?,
            live_obligation_by_history(&conn, candidate)?,
            "{step}: live obligation of {candidate}"
        );
        assert_eq!(
            crate::persistence::recovery::last_failure(&conn, candidate, &mut Default::default())?,
            last_failure_by_history(&conn, candidate)?,
            "{step}: last failure of {candidate}"
        );
        let streak =
            crate::persistence::recovery::streak(&conn, candidate, &mut Default::default())?;
        assert_eq!(
            (streak.failures, streak.recoveries, streak.since),
            streak_by_history(&conn, candidate)?,
            "{step}: the failures and recoveries of {candidate}"
        );
        for run in &runs {
            for reason in [None, Some("evidence_unrecoverable")] {
                assert_eq!(
                    crate::persistence::recovery::judged(
                        &conn,
                        candidate,
                        run,
                        reason,
                        &mut Default::default()
                    )?,
                    judged_by_history(&conn, candidate, run, reason)?,
                    "{step}: the judgment of {candidate} on {run} ({reason:?})"
                );
            }
        }
    }
    same_unrecovered(path, step)
}

/// After `step`: the indexed statement gives the reference's set for every run, and its own candidates' part of it for
/// each run.
fn same_unrecovered(path: &Path, step: &str) -> R<std::collections::BTreeSet<String>> {
    let reference = unrecovered_by_history(path)?;
    let conn = Connection::open(path)?;
    assert_eq!(
        crate::persistence::unrecovered_candidates(&conn, None)?,
        reference,
        "{step}"
    );
    let runs: Vec<String> = conn
        .prepare("SELECT run_id FROM runs")?
        .query_map([], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    for run in runs {
        let of_run: std::collections::BTreeSet<String> = conn
            .prepare("SELECT candidate_id FROM candidates WHERE run_id = ?1")?
            .query_map(params![run], |r| r.get(0))?
            .collect::<Result<_, _>>()?;
        assert_eq!(
            crate::persistence::unrecovered_candidates(&conn, Some(&run))?,
            reference.intersection(&of_run).cloned().collect(),
            "{step}: run {run}"
        );
    }
    Ok(reference)
}

/// `n` minutes after the epoch.
fn minutes(n: u64) -> std::time::SystemTime {
    std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_800_000_000 + 60 * n)
}

#[tokio::test]
async fn the_recovery_reads_by_index_are_the_rules_they_replace() -> R {
    // M2T13R-03, -102: the reads of the recovery by the facts' ids and the rules they replace give the same answers —
    // the unrecovered candidates for every run and for each run's own, each candidate's live obligation, last failure,
    // judgment and streak, each run's verifiers held by a recovery — on the worlds the tests of recovery use, on the
    // reviewer's two dimensions (another run's Records, a run's judged candidates) and on a long history.
    // Recoveries of a working run's candidates: failures, a recovery, failures again, judged unrecoverable; a
    // permanent failure; a superseded candidate's failure.
    let dir = tempfile::tempdir()?;
    let (store, path) = open(&dir)?;
    world(&path, "RUNNING")?;
    Connection::open(&path)?.execute_batch(&format!("{CANDIDATES}{ROUNDS_WITH_TASKS}"))?;
    same_recovery_reads(&path, "none")?;
    let transient = || Err((false, "x".to_owned()));
    let steps: Vec<(&str, crate::persistence::RecoveryOutcome, u64)> = vec![
        ("C1", transient(), 0),
        ("C3", transient(), 1),
        ("C1", Ok(1), 2),
        ("C1", transient(), 3),
        ("C2", transient(), 4),
        ("C1", transient(), 8),
        ("C1", transient(), 20),
        ("C3", Err((true, "damaged".to_owned())), 21),
        ("C2", Ok(0), 22),
    ];
    let mut seen = 0;
    for (n, (candidate, outcome, at)) in steps.into_iter().enumerate() {
        store
            .record_recovery(candidate, outcome, minutes(at))
            .await?;
        seen = seen.max(same_recovery_reads(&path, &format!("step {n} {candidate}"))?.len());
    }
    assert!(seen > 0, "a candidate was unrecovered on the way");
    // A stopped run's recoveries, written as Records project-scoped (run_id null, the run in the payload).
    for state in [RunState::Completed, RunState::Incomplete] {
        let dir = tempfile::tempdir()?;
        let (store, path) = open(&dir)?;
        let (from, through) = path_to(state);
        world(&path, from)?;
        Connection::open(&path)?.execute_batch(&format!("{CANDIDATES}{ROUNDS_WITH_TASKS}"))?;
        for (n, to) in through.into_iter().enumerate() {
            enter(&store, &path, to, &format!("move-{n}")).await?;
        }
        store
            .record_start_recovery("C1", Err((false, "lost".to_owned())), minutes(0))
            .await?;
        assert_eq!(
            same_recovery_reads(&path, &format!("{state:?} failed"))?.len(),
            1
        );
        store.record_recovery("C1", Ok(1), minutes(1)).await?;
        assert_eq!(
            same_recovery_reads(&path, &format!("{state:?} recovered"))?.len(),
            0
        );
    }
    // The stall detector's worlds (stall/tests.rs (10)): one judged unrecoverable, one backing off.
    let dir = tempfile::tempdir()?;
    let (_store, path) = open(&dir)?;
    world(&path, "RUNNING")?;
    Connection::open(&path)?.execute_batch(&format!(
        "{CANDIDATES}{ROUNDS_WITH_TASKS}
         INSERT INTO events(project_id, event_id, run_id, kind, payload_json, created_at) VALUES
           ('p1', 'C1/reconcile_failed/1', 'R', 'candidate.reconcile_failed', '{{\"candidate_id\": \"C1\"}}', 'x'),
           ('p1', 'C1/stale', 'R', 'candidate.stale', '{{\"candidate_id\": \"C1\", \"reason\": \"evidence_unrecoverable\"}}', 'x'),
           ('p1', 'C3/reconcile_failed/1', 'R', 'candidate.reconcile_failed',
            '{{\"candidate_id\": \"C3\", \"recovery_not_before\": \"2100-01-01T00:00:00Z\"}}', 'x'),
           ('p1', 'C2/stale', 'R', 'candidate.stale', '{{\"candidate_id\": \"C2\", \"reason\": \"superseded\"}}', 'x'),
           ('p1', 'C2/reconcile_failed/1', 'R', 'candidate.reconcile_failed', '{{\"candidate_id\": \"C2\"}}', 'x'),
           ('p1', 'C3/closed', 'R', 'verification.round_closed', '{{\"round_id\": \"rd3\"}}', 'x');"
    ))?;
    assert_eq!(same_recovery_reads(&path, "the detector's world")?.len(), 2);
    // The reviewer's dimensions (M2T13R-102, -101): stopped Q's Records, and R's candidates judged unrecoverable.
    for (name, world_sql) in [
        ("another run's Records", another_runs_records(2_000)),
        ("judged candidates", judged_candidates(200)),
    ] {
        let dir = tempfile::tempdir()?;
        let (store, path) = open(&dir)?;
        drop(store);
        world(&path, "RUNNING")?;
        Connection::open(&path)?.execute_batch(&world_sql)?;
        same_recovery_reads(&path, name)?;
    }
    // A long history: two runs, 3 000 recovery facts of either run or project-scoped, among 20 000 other events.
    let dir = tempfile::tempdir()?;
    let (_store, path) = open(&dir)?;
    world(&path, "RUNNING")?;
    Connection::open(&path)?.execute_batch(&format!(
        "{CANDIDATES}{ROUNDS_WITH_TASKS}
         INSERT INTO runs(run_id, project_id, state, mode, revision, created_at) VALUES
           ('Q', 'p1', 'RUNNING', 'AUTO', 1, '2026-11-15T00:00:00Z');
         WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 40)
         INSERT INTO candidates(candidate_id, run_id, git_commit, git_tree, spec_sha256, environment_sha256,
           test_plan_sha256, source_path, state, created_at)
           SELECT 'Q' || i, 'Q', printf('%040d', i), printf('%040d', i), printf('%064d', 1), printf('%064d', 2),
             printf('%064d', 3), '/repo',
             CASE i % 5 WHEN 0 THEN 'REJECTED' WHEN 1 THEN 'INVALID' WHEN 2 THEN 'FROZEN' ELSE 'VERIFYING' END,
             'x' FROM n;
         WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 23000),
           g(i, run, kind, payload) AS (SELECT i,
             CASE WHEN i % 23 < 3 AND (i * 7) % 11 = 0 THEN NULL WHEN i % 2 = 0 THEN 'Q' ELSE 'R' END,
             CASE i % 23 WHEN 0 THEN 'candidate.reconcile_failed' WHEN 1 THEN 'candidate.reconcile_recovered'
               WHEN 2 THEN 'candidate.stale' WHEN 3 THEN 'verification.round_opened'
               WHEN 4 THEN 'verification.round_closed' WHEN 5 THEN 'candidate.frozen' ELSE 'k' || (i % 5) END,
             json_object('candidate_id', CASE WHEN i % 23 = 2 AND i % 2 = 0 THEN 'Q' || ((i * 13) % 10 + 1)
                 WHEN i % 23 = 2 THEN 'C1' WHEN i % 2 = 0 THEN 'Q' || ((i * 13) % 40 + 1)
                 ELSE 'C' || ((i * 13) % 3 + 1) END,
               'run_id', CASE WHEN i % 2 = 0 THEN 'Q' ELSE 'R' END,
               'round_id', CASE WHEN i % 23 = 4 THEN 'rd' || ((i * 7) % 105) ELSE 'rd' || (i % 211) END,
               'tasks', json_object('qa', 'q' || i, 'reviewer', 'v' || i),
               'superseded', json_array(CASE WHEN i % 2 = 0 THEN 'Q' || ((i * 17) % 10 + 11) ELSE 'C2' END),
               'reason', CASE WHEN i % 2 = 0 AND ((i * 13) % 10) % 3 = 0 THEN 'evidence_unrecoverable'
                 ELSE 'superseded' END) FROM n),
           -- The product's ids (M2T13R-102): each candidate's failures and recoveries numbered from 1, its first
           -- judgment `<c>/stale` and the later ones, which the product never writes, events of another kind.
           h AS (SELECT g.*, json_extract(payload, '$.candidate_id') AS c,
             row_number() OVER (PARTITION BY json_extract(payload, '$.candidate_id'), kind ORDER BY i) AS k FROM g)
         INSERT INTO events(project_id, event_id, run_id, kind, payload_json, created_at)
           SELECT 'p1', CASE WHEN kind = 'candidate.reconcile_failed' THEN c || '/reconcile_failed/' || k
               WHEN kind = 'candidate.reconcile_recovered' THEN c || '/reconcile_recovered/' || k
               WHEN kind = 'candidate.stale' AND k = 1 THEN c || '/stale' ELSE 'e' || i END,
             run, CASE WHEN kind = 'candidate.stale' AND k > 1 THEN 'k' || (i % 5) ELSE kind END, payload, 'x'
           FROM h ORDER BY i;"
    ))?;
    let found = same_recovery_reads(&path, "a long history")?;
    let judged: i64 = Connection::open(&path)?.query_row(
        "SELECT count(DISTINCT json_extract(payload_json, '$.candidate_id')) FROM events \
         WHERE kind = 'candidate.stale' AND json_extract(payload_json, '$.reason') = 'evidence_unrecoverable'",
        [],
        |r| r.get(0),
    )?;
    assert!(
        found.iter().any(|c| c.starts_with('Q'))
            && found.iter().any(|c| c.starts_with('C'))
            && judged > 0,
        "the long history has unrecovered candidates of both runs, and judged ones: {found:?}, {judged}"
    );
    // And candidates with a live obligation and without, with a last failure and without.
    let conn = Connection::open(&path)?;
    let (mut live, mut failing) = (std::collections::BTreeSet::new(), 0);
    let all: Vec<String> = conn
        .prepare("SELECT candidate_id FROM candidates")?
        .query_map([], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    for candidate in &all {
        live.insert(super::super::verification::live_obligation(
            &conn, candidate,
        )?);
        failing += usize::from(
            crate::persistence::recovery::last_failure(&conn, candidate, &mut Default::default())?
                .is_some(),
        );
    }
    assert!(
        live.len() == 2 && failing > 0 && failing < all.len(),
        "{live:?} {failing} of {}",
        all.len()
    );
    // And verifiers held by a recovery in both runs, not all of them.
    for run in ["R", "Q"] {
        let held = super::super::closing::held_by_recovery(&conn, run)?;
        let named: i64 = conn.query_row(
            "SELECT count(DISTINCT t.value) FROM events o, json_each(o.payload_json, '$.tasks') t \
             WHERE o.kind = 'verification.round_opened' AND o.run_id = ?1",
            params![run],
            |r| r.get(0),
        )?;
        assert!(
            !held.is_empty() && i64::try_from(held.len())? < named,
            "{run}: {} of {named}",
            held.len()
        );
    }
    Ok(())
}

/// R's 30 recovery facts at the product's ids, over C1 to C3 by turns: C1's recoveries, C2's and C3's failures.
const THIRTY_FACTS: &str = "
WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 30),
  f(i, c, kind) AS (SELECT i, 'C' || (i % 3 + 1),
    CASE i % 3 WHEN 0 THEN 'candidate.reconcile_recovered' ELSE 'candidate.reconcile_failed' END FROM n)
INSERT INTO events(project_id, event_id, run_id, kind, payload_json, created_at)
  SELECT 'p1', c || CASE kind WHEN 'candidate.reconcile_failed' THEN '/reconcile_failed/' ELSE '/reconcile_recovered/' END
      || row_number() OVER (PARTITION BY c, kind ORDER BY i),
    'R', kind, json_object('candidate_id', c, 'attempt', i, 'at_ms', '0'), 'x'
  FROM f ORDER BY i;
";

/// A store of R with C1 to C3, `extra`, `history` other events of R and [`THIRTY_FACTS`]: (its directory, a connection).
fn with_history(extra: &str, history: usize) -> R<(tempfile::TempDir, Connection)> {
    let dir = tempfile::tempdir()?;
    let (store, path) = open(&dir)?;
    drop(store);
    world(&path, "RUNNING")?;
    let conn = Connection::open(&path)?;
    conn.execute_batch(&format!(
        "{CANDIDATES}{extra}
         WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < {history})
         INSERT INTO events(project_id, event_id, run_id, kind, payload_json, created_at)
           SELECT 'p1', 'h' || i, 'R', 'k' || (i % 7), '{{}}', 'x' FROM n;
         {THIRTY_FACTS}"
    ))?;
    Ok((dir, conn))
}

/// What `read` found, and its work (SQLite's VM steps).
fn work_of<T>(
    read: impl FnOnce(&mut crate::persistence::recovery::Work) -> Result<T, PersistError>,
) -> R<(T, i64)> {
    let mut work = crate::persistence::recovery::Work::default();
    let found = read(&mut work)?;
    Ok((found, work.0))
}

#[test]
fn the_unrecovered_candidates_are_read_without_the_history() -> R {
    // M2T13R-03, -102: the read's work (SQLite's VM steps) is the same with 1 000 and 100 000 other events in the
    // history, for every run and for one run, with the same 30 recovery facts.
    let mut steps: Vec<(usize, bool, i64)> = Vec::new();
    for history in [1_000, 100_000] {
        let (_dir, conn) = with_history("", history)?;
        for by_run in [false, true] {
            let (found, work) = work_of(|work| {
                crate::persistence::recovery::unrecovered(&conn, by_run.then_some("R"), work)
            })?;
            assert!(!found.is_empty(), "{history} {by_run}");
            steps.push((history, by_run, work));
        }
    }
    for by_run in [false, true] {
        let of = |history: usize| {
            steps
                .iter()
                .find(|(h, b, _)| *h == history && *b == by_run)
                .map_or(i64::MAX, |(.., n)| *n)
        };
        assert!(of(100_000) <= of(1_000) + 50, "by run {by_run}: {steps:?}");
    }
    Ok(())
}

#[test]
fn a_candidates_live_obligation_and_last_failure_are_read_without_the_history() -> R {
    // M2T13R-03, -102: what the runner's tick reads for each candidate it may recover — `recovery_due`'s live obligation
    // and `recovery_not_before`'s last failure — does the same work (SQLite's VM steps) with 1 000 and 100 000 other
    // events in the history.
    let mut steps: Vec<(usize, &str, i64)> = Vec::new();
    for history in [1_000, 100_000] {
        let (_dir, conn) = with_history("", history)?;
        let (live, work) =
            work_of(|work| super::super::verification::live_obligation_counted(&conn, "C3", work))?;
        assert!(live, "{history}");
        steps.push((history, "live obligation", work));
        let (failed, work) =
            work_of(|work| crate::persistence::recovery::last_failure(&conn, "C3", work))?;
        assert!(failed.is_some(), "{history}");
        steps.push((history, "last failure", work));
    }
    for name in ["live obligation", "last failure"] {
        let of = |history: usize| {
            steps
                .iter()
                .find(|(h, n, _)| *h == history && *n == name)
                .map_or(i64::MAX, |(.., s)| *s)
        };
        assert!(of(100_000) <= of(1_000) + 50, "{name}: {steps:?}");
    }
    Ok(())
}

#[test]
fn a_runs_verifiers_held_by_a_recovery_are_read_without_the_history() -> R {
    // M2T13R-03, -102: `closing::held_by_recovery`, which each scheduling round of a working run reads, does the same
    // work (SQLite's VM steps) with 1 000 and 100 000 other events in the history.
    let mut steps = Vec::new();
    for history in [1_000, 100_000] {
        let (_dir, conn) = with_history(ROUNDS_WITH_TASKS, history)?;
        let (held, work) =
            work_of(|work| super::super::closing::held_by_recovery_counted(&conn, "R", work))?;
        assert_eq!(
            held,
            ["Q-C3", "V-C3"].map(str::to_owned).into_iter().collect(),
            "{history}"
        );
        steps.push((history, work));
    }
    assert!(steps[1].1 <= steps[0].1 + 50, "{steps:?}");
    Ok(())
}

// M2T13R-100: the stop is judged on the transaction's pre-image, at the gate where the revision can move.

/// The spec and one requirement of R (`s1`, `REQ-1`), for a plan.
const SPEC: &str = "
INSERT INTO specs(spec_id, project_id, sha256, revision) VALUES ('s1', 'p1', printf('%064d', 1), 1);
INSERT INTO requirements(requirement_id, spec_id, title, required_release) VALUES ('REQ-1', 's1', 'r', 1);
UPDATE runs SET spec_id = 's1' WHERE run_id = 'R';
";

/// R, its tasks and its events, as they are.
fn r_as_it_is(path: &Path) -> R<(Value, Vec<Row>)> {
    Ok((
        Connection::open(path)?
            .query_row(
                "SELECT json_object('state', state, 'revision', revision, 'tasks', \
             (SELECT count(*) FROM tasks WHERE run_id = 'R')) FROM runs WHERE run_id = 'R'",
                [],
                |r| r.get::<_, String>(0),
            )
            .map(|text| serde_json::from_str(&text).unwrap_or(Value::Null))?,
        events(path)?,
    ))
}

#[tokio::test]
async fn a_stopped_run_is_moved_by_its_command_only_in_any_order_within_a_transaction() -> R {
    // M2T13R-100 (the design correction of ADR-031's record, review round 2): in one transaction, a writer that is not
    // the run's command moves a stopped run's revision first (a Touch) or its state (INCOMPLETE -> FAILED), then writes
    // Progress or a Record of it: the move itself is refused (RunStopped, Held at the actor) and nothing of the
    // transaction is written; so is a plan imported on it (its Touch and plan.imported). The run, its tasks and its
    // events stay as they were.
    for state in G {
        let dir = tempfile::tempdir()?;
        let (store, path) = stopped_world(&dir, state).await?;
        Connection::open(&path)?.execute_batch(SPEC)?;
        let before = r_as_it_is(&path)?;
        let touch = || -> R<StateCas> {
            Ok(StateCas {
                id: "R".to_owned(),
                expected_revision: revision(&path)?,
                change: Change::Touch(writer::Entity::Run),
            })
        };
        let mut tries: Vec<(&str, Commit)> = vec![
            (
                "touch + progress",
                Commit {
                    cas: vec![touch()?],
                    events: vec![event(
                        "p",
                        Some("R"),
                        ProducedEventKind::AttemptCreated,
                        Intent::Progress,
                    )],
                    ..Commit::default()
                },
            ),
            (
                "touch + record",
                Commit {
                    cas: vec![touch()?],
                    events: vec![event(
                        "r",
                        Some("R"),
                        ProducedEventKind::RunnerDiagnostic,
                        Intent::Record,
                    )],
                    ..Commit::default()
                },
            ),
            (
                "touch alone",
                Commit {
                    cas: vec![touch()?],
                    ..Commit::default()
                },
            ),
        ];
        if state == RunState::Incomplete {
            tries.push((
                "a move to FAILED + progress",
                Commit {
                    cas: vec![StateCas {
                        id: "R".to_owned(),
                        expected_revision: revision(&path)?,
                        change: Change::Run(RunState::Failed),
                    }],
                    events: vec![event(
                        "f",
                        Some("R"),
                        ProducedEventKind::AttemptCreated,
                        Intent::Progress,
                    )],
                    ..Commit::default()
                },
            ));
        }
        for (what, commit) in tries {
            let refused = store.commit(commit).await;
            assert!(
                matches!(refused, Err(PersistError::Held { .. })),
                "{state:?} {what}: {refused:?}"
            );
            assert_eq!(r_as_it_is(&path)?, before, "{state:?} {what}");
        }
        let imported = store
            .import_plan(
                "R",
                json!({"tasks": [{"task_id": "X", "title": "x", "role": "developer", "writer": false,
                    "depends_on": [], "requirement_ids": ["REQ-1"]}]}),
            )
            .await;
        assert!(
            matches!(imported, Err(PersistError::Held { .. })),
            "{state:?} import_plan: {imported:?}"
        );
        assert_eq!(r_as_it_is(&path)?, before, "{state:?} import_plan");
        assert_eq!(stopped(&path)?, Some(state));
    }
    Ok(())
}

#[tokio::test]
async fn raw_sql_that_moves_a_stopped_run_meets_the_backstop_trigger() -> R {
    // M2T13R-100: on the writer connection, SQL that moves a stopped run's revision or state around the
    // compare-and-set is refused by the TEMP trigger (judged on the run before the update), so it cannot open the
    // window in which the run reads as not stopped: the progress after it is refused too. Another column of the run
    // moves; a command's run moves.
    for state in G {
        let dir = tempfile::tempdir()?;
        let (store, path) = stopped_world(&dir, state).await?;
        drop(store);
        let conn = Connection::open(&path)?;
        super::install(&conn)?;
        for sql in [
            "UPDATE runs SET revision = revision + 1 WHERE run_id = 'R'",
            "UPDATE runs SET state = 'RUNNING' WHERE run_id = 'R'",
        ] {
            let refused = conn.execute(sql, []);
            assert!(
                refused
                    .as_ref()
                    .is_err_and(|e| e.to_string().contains(super::RUN_STOPPED)),
                "{state:?} {sql}: {refused:?}"
            );
        }
        let progress = conn.execute(
            "INSERT INTO events(project_id, event_id, run_id, kind, payload_json, created_at) \
             VALUES ('p1', 'raw', 'R', 'test.progress', '{}', '2026-11-15T00:00:00Z')",
            [],
        );
        assert!(progress.is_err(), "{state:?}: {progress:?}");
        assert_eq!(stopped(&path)?, Some(state));
        conn.execute(
            "UPDATE runs SET config_snapshot_json = '{}' WHERE run_id = 'R'",
            [],
        )?;
        conn.execute("INSERT INTO temp.command_run(run_id) VALUES ('R')", [])?;
        conn.execute(
            "UPDATE runs SET revision = revision + 1 WHERE run_id = 'R'",
            [],
        )?;
    }
    Ok(())
}

/// R's `n` candidates J1.. (STALE), each with a failed recovery and judged unrecoverable, at the product's ids.
fn judged_candidates(n: usize) -> String {
    format!(
        "INSERT INTO specs(spec_id, project_id, sha256, revision) VALUES ('s1', 'p1', printf('%064d', 1), 1);
         WITH RECURSIVE k(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM k WHERE i < {n})
         INSERT INTO candidates(candidate_id, run_id, git_commit, git_tree, spec_sha256, environment_sha256,
           test_plan_sha256, source_path, state, created_at)
           SELECT 'J' || i, 'R', printf('%040d', i), printf('%040d', i), printf('%064d', 1), printf('%064d', 2),
             printf('%064d', 3), '/repo', 'STALE', 'x' FROM k;
         WITH RECURSIVE k(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM k WHERE i < {n})
         INSERT INTO events(project_id, event_id, run_id, kind, payload_json, created_at)
           SELECT 'p1', 'J' || i || '/reconcile_failed/1', 'R', 'candidate.reconcile_failed',
             json_object('candidate_id', 'J' || i, 'attempt', 1), 'x' FROM k;
         WITH RECURSIVE k(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM k WHERE i < {n})
         INSERT INTO events(project_id, event_id, run_id, kind, payload_json, created_at)
           SELECT 'p1', 'J' || i || '/stale', 'R', 'candidate.stale',
             json_object('candidate_id', 'J' || i, 'reason', 'evidence_unrecoverable'), 'x' FROM k;"
    )
}

#[test]
fn the_unrecovered_candidates_grow_linearly_with_the_runs_judged_ones() -> R {
    // M2T13R-101, -102: N candidates of R, each with a failed recovery and judged unrecoverable (the result stays
    // empty): the read's work (SQLite's VM steps) grows linearly with N — a bounded number of look-ups by id per
    // candidate, none a scan. Bound asserted: from N = 100 to N = 3 000 (×30), at most ×30.
    let mut steps: Vec<(usize, bool, i64)> = Vec::new();
    for n in [100, 3_000] {
        let dir = tempfile::tempdir()?;
        let (store, path) = open(&dir)?;
        drop(store);
        world(&path, "RUNNING")?;
        let conn = Connection::open(&path)?;
        conn.execute_batch(&judged_candidates(n))?;
        for by_run in [false, true] {
            let (found, work) = work_of(|work| {
                crate::persistence::recovery::unrecovered(&conn, by_run.then_some("R"), work)
            })?;
            assert!(found.is_empty(), "{n} {by_run}: {found:?}");
            steps.push((n, by_run, work));
        }
    }
    for by_run in [false, true] {
        let of = |n: usize| {
            steps
                .iter()
                .find(|(m, b, _)| *m == n && *b == by_run)
                .map_or(i64::MAX, |(.., s)| *s)
        };
        assert!(of(3_000) <= of(100) * 30, "by run {by_run}: {steps:?}");
    }
    Ok(())
}

/// Another run Q, stopped (COMPLETED), with `records` / 10 candidates and `records` recovery facts of them written as
/// Records (project-scoped: `run_id` null, Q in the payload) at the product's ids: failures and recoveries by turns, and
/// each candidate judged unrecoverable; and R's own: C1 failed then recovered, C3 failing.
fn another_runs_records(records: usize) -> String {
    format!(
        "{CANDIDATES}{ROUNDS_WITH_TASKS}
         INSERT INTO runs(run_id, project_id, state, mode, revision, created_at) VALUES
           ('Q', 'p1', 'COMPLETED', 'AUTO', 1, '2026-11-15T00:00:00Z');
         WITH RECURSIVE k(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM k WHERE i < {candidates})
         INSERT INTO candidates(candidate_id, run_id, git_commit, git_tree, spec_sha256, environment_sha256,
           test_plan_sha256, source_path, state, created_at)
           SELECT 'Q' || i, 'Q', printf('%040d', i), printf('%040d', i), printf('%064d', 1), printf('%064d', 2),
             printf('%064d', 3), '/repo', 'REJECTED', 'x' FROM k;
         WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < {facts}),
           f(i, c, kind) AS (SELECT i, 'Q' || (i % {candidates} + 1), CASE (i / {candidates}) % 2
             WHEN 0 THEN 'candidate.reconcile_failed' ELSE 'candidate.reconcile_recovered' END FROM n)
         INSERT INTO events(project_id, event_id, run_id, kind, payload_json, created_at)
           SELECT 'p1', c || CASE kind WHEN 'candidate.reconcile_failed' THEN '/reconcile_failed/'
               ELSE '/reconcile_recovered/' END || row_number() OVER (PARTITION BY c, kind ORDER BY i),
             NULL, kind, json_object('candidate_id', c, 'run_id', 'Q', 'attempt', 1, 'at_ms', '0'), 'x'
           FROM f ORDER BY i;
         INSERT INTO events(project_id, event_id, run_id, kind, payload_json, created_at)
           SELECT 'p1', candidate_id || '/stale', NULL, 'candidate.stale',
             json_object('candidate_id', candidate_id, 'run_id', 'Q', 'reason', 'evidence_unrecoverable'), 'x'
           FROM candidates WHERE run_id = 'Q';
         INSERT INTO events(project_id, event_id, run_id, kind, payload_json, created_at) VALUES
           ('p1', 'C1/reconcile_failed/1', 'R', 'candidate.reconcile_failed',
            '{{\"candidate_id\": \"C1\", \"attempt\": 1, \"at_ms\": \"0\"}}', 'x'),
           ('p1', 'C3/reconcile_failed/1', 'R', 'candidate.reconcile_failed',
            '{{\"candidate_id\": \"C3\", \"attempt\": 1, \"at_ms\": \"0\"}}', 'x'),
           ('p1', 'C1/reconcile_recovered/1', 'R', 'candidate.reconcile_recovered',
            '{{\"candidate_id\": \"C1\"}}', 'x'),
           ('p1', 'C3/reconcile_failed/2', 'R', 'candidate.reconcile_failed',
            '{{\"candidate_id\": \"C3\", \"attempt\": 2, \"at_ms\": \"0\"}}', 'x');",
        candidates = records / 10,
        facts = records - records / 10,
    )
}

#[test]
fn a_runs_recovery_reads_do_not_grow_with_another_runs_records() -> R {
    // M2T13R-102 (the reviewer's dimension): stopped Q's recovery facts, written as Records (project-scoped), grow from
    // 1 000 to 100 000 (its candidates with them, 100 to 10 000). Every read of R's does the same work (SQLite's VM
    // steps, +50): its unrecovered candidates, C3's last failure, live obligation, judgment (any reason: closing's
    // `superseded`, reports' `stale_reason`; as unrecoverable: `start_recovery_wanted`) and streak (record_recovery's),
    // R's verifiers held by a recovery. Every run's unrecovered candidates grow with the candidates only: Q's ×100, a
    // bounded number of look-ups by id each, so at most ×100.
    use crate::persistence::recovery;
    let mut steps: Vec<(usize, &str, i64)> = Vec::new();
    let c3: std::collections::BTreeSet<String> = ["C3".to_owned()].into_iter().collect();
    for records in [1_000, 100_000] {
        let dir = tempfile::tempdir()?;
        let (store, path) = open(&dir)?;
        drop(store);
        world(&path, "RUNNING")?;
        let conn = Connection::open(&path)?;
        conn.execute_batch(&another_runs_records(records))?;
        let (found, work) = work_of(|work| recovery::unrecovered(&conn, Some("R"), work))?;
        assert_eq!(found, c3, "{records}");
        steps.push((records, "unrecovered of R", work));
        let (found, work) = work_of(|work| recovery::unrecovered(&conn, None, work))?;
        assert_eq!(found, c3, "{records}");
        steps.push((records, "unrecovered of every run", work));
        let (found, work) = work_of(|work| recovery::last_failure(&conn, "C3", work))?;
        assert_eq!(found, Some((Some(2), Some("0".to_owned()))), "{records}");
        steps.push((records, "last failure of C3", work));
        let (found, work) =
            work_of(|work| super::super::verification::live_obligation_counted(&conn, "C3", work))?;
        assert!(found, "{records}");
        steps.push((records, "live obligation of C3", work));
        for (name, reason) in [
            ("judgment of C3", None),
            (
                "judgment of C3 as unrecoverable",
                Some("evidence_unrecoverable"),
            ),
        ] {
            let (found, work) = work_of(|work| recovery::judged(&conn, "C3", "R", reason, work))?;
            assert!(!found, "{records}");
            steps.push((records, name, work));
        }
        let (found, work) = work_of(|work| recovery::streak(&conn, "C3", work))?;
        assert_eq!(
            (found.failures, found.recoveries, found.since.len()),
            (2, 0, 2)
        );
        steps.push((records, "streak of C3", work));
        let (found, work) =
            work_of(|work| super::super::closing::held_by_recovery_counted(&conn, "R", work))?;
        assert_eq!(
            found,
            ["Q-C3", "V-C3"].map(str::to_owned).into_iter().collect(),
            "{records}"
        );
        steps.push((records, "held by recovery of R", work));
    }
    let of = |records: usize, name: &str| {
        steps
            .iter()
            .find(|(r, n, _)| *r == records && *n == name)
            .map_or(i64::MAX, |(.., s)| *s)
    };
    for (_, name, _) in steps.iter().filter(|(r, ..)| *r == 1_000) {
        let bound = if *name == "unrecovered of every run" {
            of(1_000, name) * 100
        } else {
            of(1_000, name) + 50
        };
        assert!(of(100_000, name) <= bound, "{name}: {steps:?}");
    }
    Ok(())
}

#[test]
fn the_recovery_facts_are_named_only_by_their_module() -> R {
    // M2T13R-102: the kinds of a candidate's recovery facts are used in persistence/recovery.rs only (and registered
    // in kinds.rs) — so every read of them is one of its reads by the product's ids and every write takes its ids from
    // it (a read by a scan of the history, or a write under another id, would have to name a kind) — and its list of
    // them is used only by hold.rs's list of the kinds written as Records.
    assert_eq!(
        recovery_fact_violations(&product_sources()?),
        Vec::<String>::new()
    );
    Ok(())
}

/// What [`the_recovery_facts_are_named_only_by_their_module`] finds wrong in `sources`.
fn recovery_fact_violations(sources: &[(PathBuf, String)]) -> Vec<String> {
    let module = |path: &Path| path.ends_with("hoh-core/src/persistence/recovery.rs");
    let registry = |path: &Path| path.ends_with("hoh-core/src/kinds.rs");
    let kinds = super::super::recovery::KINDS;
    let mut found = Vec::new();
    if !sources.iter().any(|(path, code)| {
        module(path) && kinds.iter().all(|kind| code.contains(&format!("{kind:?}")))
    }) {
        found.push("the scan reads the module that names them".to_owned());
    }
    if !sources.iter().any(|(path, code)| {
        registry(path)
            && kinds
                .iter()
                .all(|kind| code.contains(&format!("\"{}\"", kind.as_str())))
    }) {
        found.push("the scan reads the registry that maps their wire names".to_owned());
    }
    for (path, code) in sources {
        if module(path) || registry(path) {
            continue;
        }
        for kind in kinds {
            if code.contains(kind.as_str()) {
                found.push(format!("{} names {}", path.display(), kind.as_str()));
            }
            if code.contains(&format!("ProducedEventKind::{kind:?}")) {
                found.push(format!(
                    "{} names ProducedEventKind::{kind:?}",
                    path.display()
                ));
            }
        }
        if !path.ends_with("hoh-core/src/persistence/hold.rs")
            && code
                .lines()
                .any(|line| line.contains("recovery::") && line.contains("KINDS"))
        {
            found.push(format!("{} uses recovery's KINDS", path.display()));
        }
    }
    found
}

/// `trace/facts.rs` as compiled: the module that holds ChainFacts and everything that builds one (DC-T06S2d item 1).
const FACTS_RS: &str = include_str!("../../trace/facts.rs");

/// What `trace/facts.rs` may hold (DC-T06S2d item 2), item by item and in order, as token shapes ([`token_shape`];
/// comments are no tokens, so its documentation may change): the one `use`; the type with its derives and private
/// fields; its read accessors and the merge of one node's facts (each fact either holds, deriving nothing); the export's
/// copied broken shape; and the two derivations, whose bodies stand as `{ <derivation> }` and are read by
/// [`derivation_violations`].
const FACTS_ITEMS: [&str; 6] = [
    "use super : : { Binding , EvidenceChain } ;",
    "# [ derive ( Debug , Clone , Copy , PartialEq , Eq ) ] pub struct ChainFacts { stale : bool , orphan : bool , \
     broken : bool , }",
    "impl ChainFacts { pub fn stale ( self ) - > bool { self . stale } pub fn orphan ( self ) - > bool { self . orphan } \
     pub fn broken ( self ) - > bool { self . broken } pub ( super ) fn merged ( self , other : Self ) - > Self { Self { \
     stale : self . stale | | other . stale , orphan : self . orphan | | other . orphan , broken : self . broken | | \
     other . broken , } } }",
    "pub ( super ) const LISTED_BROKEN : ChainFacts = ChainFacts { stale : false , orphan : false , broken : true , } ;",
    "pub fn result_facts ( binding : & Binding < ' _ > , spec_revision : i64 , status : & str , evidence : & [ \
     EvidenceChain < ' _ > ] , ) - > ChainFacts { <derivation> }",
    "pub fn evidence_facts ( chain : & EvidenceChain < ' _ > ) - > ChainFacts { <derivation> }",
];

/// The words a derivation's body may use (DC-T06S2d item 2): its parameters and locals, the fields it reads and writes,
/// the two derivations, and the std names it calls. Any other identifier (a helper, a path out of the module, a nested
/// item, `unsafe`) is a violation.
const DERIVATION_WORDS: [&str; 34] = [
    "let",
    "mut",
    "for",
    "in",
    "Some",
    "None",
    "false",
    "matches",
    "ChainFacts",
    "stale",
    "orphan",
    "broken",
    "passing",
    "status",
    "other_revision",
    "spec_revision",
    "binding",
    "revision",
    "candidate_state",
    "current",
    "evidence",
    "is_empty",
    "iter",
    "any",
    "e",
    "evidence_facts",
    "result_facts",
    "state",
    "chain",
    "facts",
    "outcome",
    "artifact",
    "results",
    "result",
];

/// The top-level items of `tokens`, each as its first and last token: an item ends at its `;` outside any group, or at
/// the close of its first `{` group when no `;` follows that group (a `fn`, `impl` or `struct`; a `const` or `use`
/// with braces ends at its `;`). None, failing closed, when a group does not close or the last item does not end.
fn top_items(tokens: &[Token<'_>]) -> Option<Vec<(usize, usize)>> {
    let mut out = Vec::new();
    let mut k = 0;
    while k < tokens.len() {
        let start = k;
        loop {
            match tokens.get(k)?.tok {
                Tok::Punct(';') => break,
                Tok::Punct('{') => {
                    let end = group_end(tokens, k)?;
                    k = if tokens.get(end + 1).map(|t| t.tok) == Some(Tok::Punct(';')) {
                        end + 1
                    } else {
                        end
                    };
                    break;
                }
                Tok::Punct('(' | '[') => k = group_end(tokens, k)? + 1,
                Tok::Punct(')' | ']' | '}') => return None,
                _ => k += 1,
            }
        }
        out.push((start, k));
        k += 1;
    }
    Some(out)
}

/// The tokens of a derivation's body that are not its vocabulary, one line each (DC-T06S2d item 2): an identifier
/// outside [`DERIVATION_WORDS`], a macro other than `matches!`, an attribute (`#`), a macro variable (`$`), a lifetime
/// or label (`'`), and a literal other than the four statuses and states it reads.
fn derivation_violations(body: &[Token<'_>], text: &str) -> Vec<String> {
    let mut out = Vec::new();
    for (k, token) in body.iter().enumerate() {
        let what = match token.tok {
            Tok::Ident(w) if !DERIVATION_WORDS.contains(&w) => Some(format!("`{}`", escaped(w))),
            // A macro call: a name, `!` and a group (`a != b` is none); `matches!` only with parentheses.
            Tok::Punct('!')
                if k > 0
                    && matches!(body[k - 1].tok, Tok::Ident(_))
                    && matches!(
                        body.get(k + 1).map(|t| t.tok),
                        Some(Tok::Punct('(' | '[' | '{'))
                    )
                    && (body[k - 1].tok != Tok::Ident("matches")
                        || body[k + 1].tok != Tok::Punct('(')) =>
            {
                Some(format!(
                    "the macro `{}!`",
                    escaped(text[body[k - 1].at..token.at].trim())
                ))
            }
            Tok::Punct(c @ ('#' | '$' | '\'')) => Some(format!("`{c}`")),
            Tok::Literal(l)
                if !["\"PASS\"", "\"DEGRADED\"", "\"STALE\"", "\"INVALID\""].contains(&l) =>
            {
                Some(format!("the literal {l}"))
            }
            _ => None,
        };
        if let Some(what) = what {
            out.push(format!(
                "trace/facts.rs:{}: a derivation uses {what}",
                line_of(text, token.at)
            ));
        }
    }
    out
}

/// The violations of `trace/facts.rs` text `text` (DC-T06S2d item 2), one line each: an item that is not the pinned one
/// at its place ([`FACTS_ITEMS`]), a missing or a further item, and each token of a derivation's body outside its
/// vocabulary ([`derivation_violations`]). Anywhere in it, a character no Rust token holds ([`unknown_characters`]) and
/// a raw identifier (`r#false` names a binding, not the literal) are violations too (M4T06S2-500). Fails closed: text
/// that does not split into items is one violation more.
fn facts_violations(text: &str) -> Vec<String> {
    let tokens = rust_tokens(text);
    let mut out = unknown_characters("trace/facts.rs", text, &tokens);
    for t in &tokens {
        if let Tok::Ident(w) = t.tok
            && text[t.at..].starts_with("r#")
        {
            out.push(format!(
                "trace/facts.rs:{}: a raw identifier `r#{}`",
                line_of(text, t.at),
                escaped(w)
            ));
        }
    }
    let Some(items) = top_items(&tokens) else {
        out.push("trace/facts.rs: does not split into items".to_owned());
        return out;
    };
    let mut shapes = Vec::new();
    for (start, end) in items {
        let item = &tokens[start..=end];
        let shape = token_shape(item);
        let derivation = ["pub fn result_facts (", "pub fn evidence_facts ("]
            .iter()
            .any(|head| shape.starts_with(head));
        // A derivation's body: its first `{` group (its signature holds none), which ends the item.
        let body = item
            .iter()
            .position(|t| t.tok == Tok::Punct('{'))
            .and_then(|open| Some((open, group_end(item, open)?)))
            .filter(|&(_, close)| derivation && close == item.len() - 1);
        match body {
            Some((open, close)) => {
                out.extend(derivation_violations(&item[open + 1..close], text));
                shapes.push(format!("{} {{ <derivation> }}", token_shape(&item[..open])));
            }
            None => shapes.push(shape),
        }
    }
    for (k, want) in FACTS_ITEMS.iter().enumerate() {
        match shapes.get(k) {
            Some(got) if got == want => {}
            Some(got) => out.push(format!(
                "trace/facts.rs: item {} is not the pinned one: {got}",
                k + 1
            )),
            None => out.push(format!("trace/facts.rs: item {} is missing: {want}", k + 1)),
        }
    }
    for got in shapes.iter().skip(FACTS_ITEMS.len()) {
        out.push(format!("trace/facts.rs: an item that is not pinned: {got}"));
    }
    out
}

/// `trace/facts.rs` text with `code` added: as a further item at its end, or as the first statement of derivation `f`'s
/// body.
fn facts_with(code: &str, into: Option<&str>) -> R<String> {
    let changed = match into {
        None => format!("{FACTS_RS}\n{code}\n"),
        Some(f) => {
            let head = format!("pub fn {f}(");
            let at = FACTS_RS.find(&head).ok_or("no such derivation")?;
            let open = at + FACTS_RS[at..].find("{\n").ok_or("no body")? + 1;
            format!("{}\n    {code}{}", &FACTS_RS[..open], &FACTS_RS[open..])
        }
    };
    if changed == FACTS_RS {
        return Err("the edit changed nothing".into());
    }
    Ok(changed)
}

/// `trace/facts.rs` text with `old` replaced by `new` once.
fn facts_replaced(old: &str, new: &str) -> R<String> {
    if !FACTS_RS.contains(old) {
        return Err(format!("trace/facts.rs has no {old:?}").into());
    }
    Ok(FACTS_RS.replacen(old, new, 1))
}

/// Asserts that `facts_violations` rejects `text`, with a violation that names `marker`.
fn facts_reject(what: &str, text: &str, marker: &str) {
    let found = facts_violations(text);
    assert!(
        found.iter().any(|v| v.contains(marker)),
        "{what} must be rejected, naming {marker:?}: {found:?}"
    );
}

/// DC-T06S2d item 2: `trace/facts.rs` holds exactly its pinned items (none further, none missing, each one's tokens),
/// and its derivations use only their vocabulary. Each way to add a builder of ChainFacts there or to change what a
/// non-derivation item builds is rejected, and the scan fails closed on text it cannot split into items.
#[test]
fn s2_fix5_trace_facts_holds_exactly_its_items() -> R {
    assert_eq!(facts_violations(FACTS_RS), Vec::<String>::new());
    // Further items.
    for (what, code, marker) in [
        (
            "a further builder",
            "pub(super) fn listed(broken: bool) -> ChainFacts {\n    ChainFacts { stale: false, orphan: false, broken }\n}",
            "fn listed",
        ),
        (
            "a macro_rules!",
            "macro_rules! facts {\n    () => {};\n}",
            "macro_rules",
        ),
        (
            "a trait impl",
            "impl Default for ChainFacts {\n    fn default() -> Self {\n        LISTED_BROKEN\n    }\n}",
            "impl Default",
        ),
        ("a further use", "use std::mem;", "use std"),
        ("a test module", "#[cfg(test)]\nmod tests;", "mod tests"),
        (
            "a static",
            "static CURRENT: bool = false;",
            "static CURRENT",
        ),
    ] {
        facts_reject(what, &facts_with(code, None)?, marker);
    }
    // A pinned item changed.
    for (what, old, new, marker) in [
        (
            "Default derived",
            "Copy, PartialEq, Eq)]",
            "Copy, Default, PartialEq, Eq)]",
            "Default",
        ),
        (
            "a public field",
            "    broken: bool,\n}",
            "    pub broken: bool,\n}",
            "pub broken",
        ),
        (
            "the merge as a derivation (Codex's mutant D)",
            "broken: self.broken || other.broken",
            "broken: self.broken && other.broken",
            "& & other . broken",
        ),
        (
            "another copied shape",
            "    broken: true,\n};",
            "    broken: false,\n};",
            "broken : false , } ;",
        ),
        (
            "an accessor that derives",
            "        self.broken\n",
            "        self.broken && !self.stale\n",
            "self . broken & & ! self . stale",
        ),
        (
            "a pinned item gone",
            "pub(super) const LISTED_BROKEN",
            "pub(super) const LISTED",
            "LISTED :",
        ),
    ] {
        facts_reject(what, &facts_replaced(old, new)?, marker);
    }
    // A derivation's body out of its vocabulary.
    for (what, code, f, marker) in [
        (
            "a nested fn",
            "fn clear(f: &mut ChainFacts) { f.broken = false; }",
            "evidence_facts",
            "`clear`",
        ),
        (
            "a nested macro_rules!",
            "macro_rules! m { () => {} }",
            "result_facts",
            "`macro_rules`",
        ),
        (
            "a path out of the module",
            "let _ = super::label;",
            "evidence_facts",
            "`super`",
        ),
        ("unsafe", "unsafe {}", "result_facts", "`unsafe`"),
        (
            "a macro from the parent",
            "broken!(facts);",
            "evidence_facts",
            "the macro `broken!`",
        ),
        (
            "matches! by brackets",
            "let _ = matches![state, None];",
            "evidence_facts",
            "the macro `matches!`",
        ),
        (
            "an attribute",
            "#[allow(unused)] let _x = 1;",
            "result_facts",
            "`#`",
        ),
        (
            "another literal",
            "let _ = \"FROZEN\";",
            "evidence_facts",
            "\"FROZEN\"",
        ),
    ] {
        facts_reject(what, &facts_with(code, Some(f))?, marker);
    }
    // Spellings read as Rust reads them (M4T06S2-500): an identifier whole, by its Unicode rules. Every one not rejected
    // is listed.
    let missed: Vec<String> = [
        // Codex's compiled spelling, verbatim: the derivation calls a method of the parent module whose name holds
        // U+0301, `impl<'a> EvidenceChain<'a> { fn broken\u{301}(&self) -> Option<&'a str> { self.binding.candidate_state
        // } }` in trace.rs. Rust reads `broken\u{301}` as one identifier, outside the vocabulary.
        (
            "a method whose name holds a combining mark",
            facts_replaced(
                "let state = chain.binding.candidate_state;",
                "let state = chain.broken\u{301}();",
            )?,
            "`broken\\u{301}`",
        ),
        // A zero-width non-joiner or joiner continues an identifier (XID_Continue), as rustc reads it.
        (
            "a zero-width non-joiner inside an identifier",
            facts_with("let current\u{200c}state = false;", Some("result_facts"))?,
            "`current\\u{200c}state`",
        ),
        (
            "a zero-width joiner inside an identifier",
            facts_with("let broken\u{200d} = false;", Some("result_facts"))?,
            "`broken\\u{200d}`",
        ),
        // A homoglyph: Cyrillic U+0430 for the Latin a of `state`.
        (
            "a non-ASCII homoglyph identifier",
            facts_with(
                "let st\u{430}te = chain.binding.candidate_state;",
                Some("evidence_facts"),
            )?,
            "`st\\u{430}te`",
        ),
        // A keyword with a combining mark is an identifier, no keyword.
        (
            "a combining mark after a keyword",
            facts_with("let mut\u{301} = false;", Some("result_facts"))?,
            "`mut\\u{301}`",
        ),
        // A raw identifier is one identifier (`r#false` names a binding, not the literal); the pin admits none.
        (
            "a raw identifier",
            facts_with("let r#passing = false;", Some("result_facts"))?,
            "a raw identifier `r#passing`",
        ),
        (
            "a raw identifier in a pinned item",
            facts_replaced("    broken: bool,\n}", "    r#broken: bool,\n}")?,
            "a raw identifier `r#broken`",
        ),
        // Outside comments and literals a character no Rust token holds is refused, never passed as punctuation or
        // whitespace.
        (
            "an unknown control character outside comments",
            facts_with("let passing =\u{7} false;", Some("result_facts"))?,
            "an unknown character \\u{7}",
        ),
        (
            "an escape character outside comments",
            facts_with("let passing = false;\u{1b}", Some("result_facts"))?,
            "an unknown character \\u{1b}",
        ),
        (
            "a no-break space, which rustc does not read as whitespace",
            facts_with("let\u{a0}passing = false;", Some("result_facts"))?,
            "an unknown character \\u{a0}",
        ),
        (
            "a zero-width space",
            facts_with("let passing = false\u{200b};", Some("result_facts"))?,
            "an unknown character \\u{200b}",
        ),
        (
            "a bidirectional override",
            facts_with("let passing = \u{202e}false;", Some("result_facts"))?,
            "an unknown character \\u{202e}",
        ),
        (
            "a combining mark that starts no identifier",
            facts_with("let passing = \u{301}false;", Some("result_facts"))?,
            "an unknown character \\u{301}",
        ),
        (
            "an unknown character in a pinned item",
            facts_replaced("pub struct ChainFacts", "pub struct\u{7} ChainFacts")?,
            "an unknown character \\u{7}",
        ),
        (
            "a backslash outside a literal",
            facts_with("let passing = \\false;", Some("result_facts"))?,
            "an unknown character \\u{5c}",
        ),
    ]
    .into_iter()
    .filter_map(|(what, text, marker)| {
        let found = facts_violations(&text);
        (!found.iter().any(|v| v.contains(marker)))
            .then(|| format!("{what}, naming {marker}: {found:?}"))
    })
    .collect();
    assert!(missed.is_empty(), "each must be rejected: {missed:#?}");
    // Within its vocabulary a derivation may change (its behaviour tests hold it): a comparison is no macro call.
    assert_eq!(
        facts_violations(&facts_with(
            "let current = state != None;",
            Some("evidence_facts")
        )?),
        Vec::<String>::new()
    );
    // Comments are no tokens, whatever they hold.
    assert_eq!(
        facts_violations(&facts_with(
            "// \u{7} r#x broken\u{301} \u{200b}\n    /* \u{a0} mut\u{301} \\ */",
            Some("evidence_facts")
        )?),
        Vec::<String>::new()
    );
    // It fails closed.
    facts_reject(
        "an unclosed group",
        &format!("{FACTS_RS}\nfn open() {{\n"),
        "does not split into items",
    );
    facts_reject(
        "a stray close",
        &format!("{FACTS_RS}\n}}\n"),
        "does not split into items",
    );
    Ok(())
}

/// DC-T06S2b's guard, what is left of it under DC-T06S2d (M4T06S2-400). Every build or change of a ChainFacts is held by
/// field privacy at `trace/facts.rs`'s boundary (the compile_fail doctests on `trace::facts`, written in its parent
/// module, and on `trace::ChainFacts`, from another crate), and that module's items by [`facts_violations`]. This scan
/// keeps the reads privacy cannot see. One line per violation:
/// 1. `trace.rs` (the parent: the export and the labels) reads a status or a candidate state (`"PASS"`, `"DEGRADED"`,
///    `"STALE"`, `"INVALID"`) itself, `export` does not call `result_facts`, or `labelled_nodes` does not call both
///    derivations.
/// 2. `persistence/evidence_page.rs` does not call `evidence_facts` and `result_facts` exactly once each, or names a
///    label, a status or a candidate state itself.
/// 3. `persistence/snapshot.rs` (the acceptance count) does not call `result_facts` exactly once.
///
/// In any of the three, a character no Rust token holds is one too ([`unknown_characters`], M4T06S2-500).
fn scan_chain_facts_guard(sources: &[(PathBuf, String)]) -> Vec<String> {
    let calls = |text: &str, f: &str| {
        let tokens = rust_tokens(text);
        tokens
            .windows(2)
            .filter(|w| w[0].tok == Tok::Ident(f) && w[1].tok == Tok::Punct('('))
            .count()
    };
    let mut out = Vec::new();
    let mut seen = (false, false, false);
    for (path, text) in sources {
        let name = path.display();
        if [
            "hoh-core/src/trace.rs",
            "persistence/evidence_page.rs",
            "persistence/snapshot.rs",
        ]
        .iter()
        .any(|f| path.ends_with(f))
        {
            out.extend(unknown_characters(
                &name.to_string(),
                text,
                &rust_tokens(text),
            ));
        }
        if path.ends_with("hoh-core/src/trace.rs") {
            seen.0 = true;
            for lit in literals(text) {
                if ["PASS", "DEGRADED", "STALE", "INVALID"].contains(&lit.as_str()) {
                    out.push(format!("{name}: \"{lit}\" outside trace/facts.rs"));
                }
            }
            if legacy_body(text, "export").is_none_or(|b| calls(b, "result_facts") == 0) {
                out.push(format!("{name}: export does not call result_facts"));
            }
            let labelled = legacy_body(text, "labelled_nodes").unwrap_or_default();
            for f in ["result_facts", "evidence_facts"] {
                if calls(labelled, f) == 0 {
                    out.push(format!("{name}: labelled_nodes does not call {f}"));
                }
            }
        }
        if path.ends_with("persistence/evidence_page.rs") {
            seen.1 = true;
            for f in ["evidence_facts", "result_facts"] {
                let n = calls(text, f);
                if n != 1 {
                    out.push(format!("{name}: calls {f} {n} times, not once"));
                }
            }
            for lit in literals(text) {
                if [
                    "broken", "orphan", "stale", "current", "PASS", "DEGRADED", "STALE", "INVALID",
                ]
                .contains(&lit.as_str())
                {
                    out.push(format!("{name}: names \"{lit}\" itself"));
                }
            }
        }
        if path.ends_with("persistence/snapshot.rs") {
            seen.2 = true;
            let n = calls(text, "result_facts");
            if n != 1 {
                out.push(format!("{name}: calls result_facts {n} times, not once"));
            }
        }
    }
    if seen != (true, true, true) {
        out.push(format!(
            "trace.rs, evidence_page.rs or snapshot.rs not scanned: {seen:?}"
        ));
    }
    out
}

/// The product's sources with `file`'s text changed by `f` (which must change it).
fn sources_with(
    base: &[(PathBuf, String)],
    file: &str,
    f: &dyn Fn(&str) -> String,
) -> R<Vec<(PathBuf, String)>> {
    let mut sources = base.to_vec();
    let entry = sources
        .iter_mut()
        .find(|(p, _)| p.ends_with(file))
        .ok_or("source missing")?;
    let changed = f(&entry.1);
    if changed == entry.1 {
        return Err(format!("the edit of {file} changed nothing").into());
    }
    entry.1 = changed;
    Ok(sources)
}

/// Asserts that [`scan_chain_facts_guard`] rejects `sources` in `file` with a violation that names `what`.
fn guard_rejects(sources: &[(PathBuf, String)], file: &str, what: &str) {
    let found = scan_chain_facts_guard(sources);
    assert!(
        found.iter().any(|v| v.contains(file) && v.contains(what)),
        "the guard must reject {what} in {file}: {found:?}"
    );
}

/// DC-T06S2b (M4-T06 S2 fix round 3), as DC-T06S2d leaves it: one derivation of a chain's facts. Each way back to two
/// that privacy cannot see is rejected: the evidence route labelling by its own rule or its own labels, a status read
/// in `trace.rs` outside `trace/facts.rs`, the labels or the acceptance count not calling the derivations.
#[test]
fn s2_fix3_chain_facts_have_one_derivation() -> R {
    let base = product_sources()?;
    assert_eq!(scan_chain_facts_guard(&base), Vec::<String>::new());
    // The evidence route derives its label itself again (the old broken rule).
    let old_rule = sources_with(&base, "persistence/evidence_page.rs", &|t| {
        let at = t.find("crate::trace::evidence_facts(").unwrap_or(t.len());
        let end = t[at..].find(";\n").map_or(t.len(), |e| at + e);
        format!(
            "{}crate::trace::TraceLabel::Current){}",
            &t[..at],
            &t[end..]
        )
    })?;
    guard_rejects(
        &old_rule,
        "evidence_page.rs",
        "calls evidence_facts 0 times",
    );
    // Its own labels, as before S2.
    let own_labels = sources_with(&base, "persistence/evidence_page.rs", &|t| {
        format!(
            "{t}\nfn d(broken: bool) -> &'static str {{ if broken {{ \"broken\" }} else {{ \"current\" }} }}\n"
        )
    })?;
    guard_rejects(&own_labels, "evidence_page.rs", "names \"broken\" itself");
    // A status read in trace.rs outside trace/facts.rs.
    let in_trace = sources_with(&base, "hoh-core/src/trace.rs", &|t| {
        t.replacen(
            "pub fn labelled_nodes(",
            "fn sneaky(s: &str) -> bool { s != \"PASS\" }\n\npub fn labelled_nodes(",
            1,
        )
    })?;
    guard_rejects(&in_trace, "trace.rs", "\"PASS\" outside trace/facts.rs");
    // labelled_nodes labels evidence by its own rule.
    let no_call = sources_with(&base, "hoh-core/src/trace.rs", &|t| {
        let Some(b) = legacy_body(t, "labelled_nodes") else {
            return t.to_owned();
        };
        t.replacen(b, &b.replace("evidence_facts(", "evidence_rule("), 1)
    })?;
    guard_rejects(
        &no_call,
        "trace.rs",
        "labelled_nodes does not call evidence_facts",
    );
    // M4T06S2-500: an identifier is read whole, so another function whose name ends in `result_facts` after a combining
    // mark is no call of it; and a character no Rust token holds is refused.
    let lookalike = sources_with(&base, "persistence/snapshot.rs", &|t| {
        t.replacen("crate::trace::result_facts(", "own\u{301}result_facts(", 1)
    })?;
    guard_rejects(&lookalike, "snapshot.rs", "calls result_facts 0 times");
    let unknown = sources_with(&base, "persistence/evidence_page.rs", &|t| {
        format!("{t}\n\u{7}\n")
    })?;
    guard_rejects(&unknown, "evidence_page.rs", "an unknown character \\u{7}");
    Ok(())
}

/// DC-T06S2c item 3's spellings (M4T06S2-301 and relatives), where DC-T06S2d puts them: in the parent module they do
/// not compile (the compile_fail doctests on `trace::facts`); in `trace/facts.rs`, where its fields are visible, each is
/// a further item the structural pin rejects. And the acceptance count calls the result rule rather than deriving a
/// fourth one.
#[test]
fn s2_fix4_trace_builds_chain_facts_in_its_derivations_only() -> R {
    for (what, code, marker) in [
        (
            "N5: an alias",
            "use self::ChainFacts as ReviewerFacts;\nfn reviewer_alternate_facts(f: ReviewerFacts) -> ReviewerFacts {\n    ReviewerFacts { broken: false, ..f }\n}",
            "ReviewerFacts",
        ),
        (
            "a functional update by its name",
            "fn again(f: ChainFacts) -> ChainFacts { ChainFacts { broken: false, ..f } }",
            "fn again",
        ),
        (
            "Self",
            "impl ChainFacts { fn again(self) -> Self { Self { stale: false, orphan: false, broken: false } } }",
            "fn again",
        ),
        (
            "a type alias",
            "type Facts = ChainFacts;\nfn again() -> Facts { Facts { stale: false, orphan: false, broken: false } }",
            "type Facts",
        ),
        (
            "a path",
            "fn again() -> ChainFacts { crate::trace::ChainFacts { broken: false, orphan: false, stale: false } }",
            "fn again",
        ),
        (
            "a field assignment",
            "fn again(mut f: ChainFacts) -> ChainFacts { f.broken = false; f }",
            "fn again",
        ),
        (
            "a compound assignment",
            "fn again(mut f: ChainFacts, x: bool) -> ChainFacts { f.broken &= x; f }",
            "fn again",
        ),
        (
            "a mutable borrow",
            "fn again(f: &mut ChainFacts) { std::mem::take(&mut f.broken); }",
            "fn again",
        ),
        (
            "a read is a further item too",
            "fn reads(f: ChainFacts) -> bool { f.stale == f.broken && !f.orphan }",
            "fn reads",
        ),
    ] {
        facts_reject(what, &facts_with(code, None)?, marker);
    }
    // A fourth derivation: the acceptance count without the result rule.
    let base = product_sources()?;
    let own = sources_with(&base, "persistence/snapshot.rs", &|t| {
        t.replacen("crate::trace::result_facts(", "own_rule(", 1)
    })?;
    guard_rejects(&own, "snapshot.rs", "calls result_facts 0 times");
    Ok(())
}

/// Codex's two round-3 spellings (M4T06S2-400), verbatim from its mutants E and F: a helper in the module that owns
/// ChainFacts' fields rewrites a result's facts by a tuple assignment, or by a macro that takes the field's name.
const R3_TUPLE: &str = "fn reviewer_rederive(mut f: ChainFacts) -> ChainFacts {\n    (f.broken,) = (false,);\n    f\n}";
const R3_MACRO: &str = "macro_rules! reviewer_set_fact {\n    ($f:ident, $field:ident) => { $f.$field = false; };\n}\nfn reviewer_rederive(mut f: ChainFacts) -> ChainFacts {\n    reviewer_set_fact!(f, broken);\n    f\n}";

/// DC-T06S2d items 1 and 2 (M4T06S2-400): where ChainFacts' fields are visible, in `trace/facts.rs`, Codex's two
/// round-3 spellings are rejected by the structural pin, as further items or inside a derivation's body. In the parent
/// module, where Codex wrote them, they do not compile (the compile_fail doctests on `trace::facts`, E0616).
#[test]
fn s2_fix5_the_r3_spellings_are_rejected() -> R {
    facts_reject(
        "the tuple assignment",
        &facts_with(R3_TUPLE, None)?,
        "fn reviewer_rederive",
    );
    facts_reject(
        "the macro",
        &facts_with(R3_MACRO, None)?,
        "macro_rules ! reviewer_set_fact",
    );
    facts_reject(
        "the macro inside a derivation",
        &facts_with(
            "macro_rules! reviewer_set_fact { ($f:ident, $field:ident) => { $f.$field = false; }; }",
            Some("evidence_facts"),
        )?,
        "`macro_rules`",
    );
    Ok(())
}

/// GUARD-TESTMOD (docs/cr/CR-058-source-guards-test-modules.md): every guard that reads [`product_sources`] judges a
/// file by how its parent declares it. The same file naming the guarded text fails the guard as a product module
/// (`pub mod x;`) and does not as a test module (`#[cfg(test)] mod x;`), whose file is compiled only into test builds.
#[test]
fn guard_testmod_hold_guards_leave_a_test_module_file_out() -> R {
    type Check<'a> = &'a dyn Fn(&[(PathBuf, String)]) -> Vec<String>;
    let insert = "pub fn f() -> &'static str {\n    \"INSERT INTO events(kind) VALUES ('x')\"\n}\n";
    let unregistered =
        "pub fn f() -> ProducedEventKind {\n    ProducedEventKind::OnlyInAFixture\n}\n";
    let record_read = "pub const Q: &str =\n    \"SELECT 1 FROM events WHERE run_id = ?1 AND kind = 'candidate.stale'\";\n";
    let recovery = "pub const K: &str = \"candidate.stale\";\n";
    let variants = |sources: &[(PathBuf, String)]| -> Vec<String> {
        referenced_variants(sources).into_iter().collect()
    };
    let chain_facts = "pub fn f() -> &'static str {\n    \"PASS\"\n}\n";
    let cases: [(&str, &str, &str, Check<'_>, &str); 6] = [
        (
            "the events insert guard",
            "persistence/x.rs",
            insert,
            &scan_event_write_guard,
            "persistence/x.rs: 1 bypass INSERT INTO events",
        ),
        (
            "the registry guard",
            "persistence/x.rs",
            unregistered,
            &scan_registry_guard,
            "unregistered ProducedEventKind::OnlyInAFixture",
        ),
        (
            "the registry's completeness",
            "persistence/x.rs",
            unregistered,
            &variants,
            "OnlyInAFixture",
        ),
        (
            "the record-kind read guard",
            "persistence/x.rs",
            record_read,
            &record_read_violations,
            "persistence/x.rs: ",
        ),
        (
            "the recovery facts guard",
            "persistence/x.rs",
            recovery,
            &recovery_fact_violations,
            "persistence/x.rs names candidate.stale",
        ),
        (
            "the chain facts guard",
            "trace.rs",
            chain_facts,
            &scan_chain_facts_guard,
            "hoh-core/src/trace.rs: \"PASS\" outside trace/facts.rs",
        ),
    ];
    for (what, file, text, check, says) in cases {
        for (declared, product) in [("pub mod", true), ("#[cfg(test)]\nmod", false)] {
            let dir = tempfile::tempdir()?;
            let crates = crate::source_tree::declared_tree(
                dir.path(),
                &format!("hoh-core/src/{file}"),
                declared,
                text,
            )?;
            let found = check(&product_sources_in(&crates)?);
            assert_eq!(
                found.iter().any(|v| v.contains(says)),
                product,
                "{what}, {file} declared `{declared}`: {found:?}"
            );
        }
    }
    Ok(())
}

/// GUARD-TESTMOD fix 1 (CR-058, GTM-R-102): [`product_sources_in`] returns the classifier's error, naming the file, when
/// a module declaration carries a `path` attribute, and on the real tree its file set is the classifier's product
/// files over this walker's roots. An empty or partial set is not a success.
#[test]
fn guard_testmod_hold_walker_returns_the_classifier_error_and_reads_its_product_files() -> R {
    let dir = tempfile::tempdir()?;
    let crates = crate::source_tree::write_tree(
        dir.path(),
        &[
            (
                "hoh-core/src/lib.rs",
                "#[cfg(test)]\n#[path = \"w.rs\"]\nmod w;\n",
            ),
            ("hoh-core/src/w.rs", "pub fn f() {}\n"),
        ],
    )?;
    let err = product_sources_in(&crates).unwrap_err().to_string();
    assert!(
        err.contains("hoh-core/src/lib.rs:3:")
            && err.contains("path attribute")
            && err.contains("mod w"),
        "{err}"
    );
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let got: Vec<_> = product_sources_in(&crates)?
        .into_iter()
        .map(|(p, _)| p)
        .collect();
    let mut expect = Vec::new();
    for krate in ["hoh-core", "hoh-app", "hoh-agents", "hoh-client"] {
        expect.extend(crate::source_tree::product_files(
            &crates.join(krate).join("src"),
        )?);
    }
    expect.sort();
    assert_eq!(
        got, expect,
        "hold reads a different set than the classifier"
    );
    Ok(())
}

/// low12's binding rule: the new refusal set contains the old set, including historical text false positives.
#[test]
fn test_013_04_low12_event_refusals_are_a_superset_on_identical_fixtures() -> R {
    let base = product_sources()?;
    assert!(scan_event_write_guard_with(&base, false).is_empty());
    assert!(scan_event_write_guard(&base).is_empty());
    let mut old_refusals = 0;
    let mut new_refusals = 0;
    for (name, sources) in low12_event_negatives(&base) {
        let old = scan_event_write_guard_with(&sources, false);
        let new = scan_event_write_guard(&sources);
        old_refusals += usize::from(!old.is_empty());
        new_refusals += usize::from(!new.is_empty());
        println!(
            "EVENT_SUPERSET {name}: old_refused={} new_refused={}",
            !old.is_empty(),
            !new.is_empty()
        );
        assert!(
            old.iter().all(|message| new.contains(message)),
            "lost a legacy refusal for {name}"
        );
        assert!(!new.is_empty(), "new negative missed: {name}");
    }
    assert!(old_refusals > 0 && new_refusals > old_refusals);
    Ok(())
}

#[test]
fn test_013_04_low12_registry_refusals_are_a_superset_on_identical_fixtures() -> R {
    let base = product_sources()?;
    assert!(scan_registry_guard_with(&base, false).is_empty());
    assert!(scan_registry_guard(&base).is_empty());
    let text = &base
        .iter()
        .find(|(p, _)| p.ends_with("src/kinds.rs"))
        .expect("kinds.rs")
        .1;
    let start = text
        .find("        const _: () = assert!(")
        .expect("ALL check");
    let end = start + text[start..].find("        );").expect("ALL check end") + "        );".len();
    let count = &text[start..end];
    let mut cases = Vec::new();
    for (name, replacement) in [
        ("removed", String::new()),
        ("disabled", format!("#[cfg(any())]\n{count}")),
        ("nested", format!("fn unused() {{ {count} }}")),
        ("duplicate", format!("{count}\n{count}")),
    ] {
        cases.push((name, low12_registry_edit(&base, count, &replacement)));
    }
    let anchor = "SpecChanged => (\"spec.changed\", &[Layer::Project]),";
    for (name, replacement) in [
        (
            "wire",
            "SpecChanged => (\"unregistered.wire\", &[Layer::Project]),",
        ),
        (
            "layer",
            "SpecChanged => (\"spec.changed\", &[Layer::Agent]),",
        ),
        (
            "middle_tokens",
            "SpecChanged => (\"spec.changed\", &[Layer::Project]), unexpected_tokens",
        ),
        (
            "cfg",
            "#[cfg(any())] SpecChanged => (\"spec.changed\", &[Layer::Project]),",
        ),
    ] {
        cases.push((name, low12_registry_edit(&base, anchor, replacement)));
    }
    let mut old_refusals = 0;
    let mut new_refusals = 0;
    for (name, sources) in cases {
        let old = scan_registry_guard_with(&sources, false);
        let new = scan_registry_guard(&sources);
        old_refusals += usize::from(!old.is_empty());
        new_refusals += usize::from(!new.is_empty());
        println!(
            "REGISTRY_SUPERSET {name}: old_refused={} new_refused={}",
            !old.is_empty(),
            !new.is_empty()
        );
        assert!(
            old.iter().all(|message| new.contains(message)),
            "lost a legacy refusal for {name}"
        );
        assert!(!new.is_empty(), "new negative missed: {name}");
    }
    assert!(old_refusals > 0 && new_refusals > old_refusals);
    Ok(())
}
