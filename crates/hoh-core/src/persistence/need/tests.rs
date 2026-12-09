//! docs/adr/ADR-031.md correction A's guard against a real database: the typed reasons (22 task-level pairs, 2
//! run-level), the only builder of a blocking `need_decision` refusing a variant that does not fit its task, and the
//! scan that keeps every `need_decision` written here (its listed readers aside). The compile-time half of the mutation
//! (`VerifierReason::LocalRepairsExhausted` does not exist) is need.rs's `compile_fail` doc test.

use super::*;
use crate::persistence::retry::{Repair, RepairRequest};
use crate::persistence::{Options, PersistError, Store, selftest};
use rusqlite::Connection;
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

/// Run R RUNNING with development task D (VERIFYING, a source of round R1 on candidate C), its verifier tasks Q (qa)
/// and V (reviewer), and development task W that no round names.
const ROUND: &str = "
INSERT INTO projects(project_id, repo_path, created_at) VALUES ('p1', '/repo', '2026-11-15T00:00:00Z');
INSERT INTO specs(spec_id, project_id, sha256, revision) VALUES ('s1', 'p1', printf('%064d', 1), 1);
INSERT INTO runs(run_id, project_id, spec_id, state, mode, revision, created_at) VALUES
  ('R', 'p1', 's1', 'RUNNING', 'AUTO', 1, '2026-11-15T00:00:00Z');
INSERT INTO tasks(task_id, run_id, spec_id, state, revision, role, writer, created_seq) VALUES
  ('D', 'R', 's1', 'VERIFYING', 2, 'developer', 1, 1),
  ('W', 'R', 's1', 'READY', 0, 'developer', 1, 2),
  ('Q', 'R', 's1', 'RUNNING', 1, 'qa', 0, 3),
  ('V', 'R', 's1', 'READY', 0, 'reviewer', 0, 4);
INSERT INTO events(project_id, event_id, run_id, kind, payload_json, created_at) VALUES
  ('p1', 'R1/opened', 'R', 'verification.round_opened',
   '{\"round_id\": \"R1\", \"candidate_id\": \"C\", \"number\": 1, \"source_task_ids\": [\"D\"],
     \"tasks\": {\"qa\": \"Q\", \"reviewer\": \"V\"}}', '2026-11-15T00:00:00Z');";

fn events(path: &Path) -> R<i64> {
    Ok(Connection::open(path)?.query_row("SELECT count(*) FROM events", [], |r| r.get(0))?)
}

fn need(task_id: &str, reason: TaskReason) -> TaskNeed<'_> {
    TaskNeed {
        project_id: "p1",
        run_id: "R",
        task_id,
        event_id: format!("{task_id}/need"),
        reason,
        fields: json!({"detail": "d"}),
    }
}

#[test]
fn the_typed_reasons_are_the_writers_twenty_three_pairs_and_seven_run_reasons() {
    // Correction A's guard (1): work 12 (dirty_workspace: docs/adr/ADR-039.md decision 7), source 3, verifier 8; run
    // no_spec, stalled, baseline_tests, spec_approval, draft_question, build_readiness and draft_unavailable.
    // Each name parses back to its
    // variant, and a reason only some subjects have has a variant only in their enums.
    assert_eq!(
        (
            WorkReason::ALL.len(),
            SourceReason::ALL.len(),
            VerifierReason::ALL.len(),
            TaskReason::all().len(),
            RunReason::ALL.len()
        ),
        (12, 3, 8, 23, 7)
    );
    // Each ALL holds every variant once, in its position (a variant left out of ALL has a position past its end).
    let positions = |all: Vec<usize>| all.iter().enumerate().all(|(i, p)| i == *p);
    assert!(positions(
        WorkReason::ALL.iter().map(|r| r.position()).collect()
    ));
    assert!(positions(
        SourceReason::ALL.iter().map(|r| r.position()).collect()
    ));
    assert!(positions(
        VerifierReason::ALL.iter().map(|r| r.position()).collect()
    ));
    assert!(positions(
        RunReason::ALL.iter().map(|r| r.position()).collect()
    ));
    assert_eq!(
        (
            WorkReason::DirtyWorkspace.position(),
            SourceReason::Flaky.position(),
            VerifierReason::ReportRejected.position(),
            RunReason::DraftUnavailable.position()
        ),
        (11, 2, 7, 6),
        "the last variant of each closes its ALL"
    );
    for reason in TaskReason::all() {
        let verifier = matches!(reason, TaskReason::Verifier(_));
        assert_eq!(
            TaskReason::of(verifier, reason.as_str()),
            Some(reason),
            "{reason:?}"
        );
    }
    for reason in RunReason::ALL {
        assert_eq!(RunReason::parse(reason.as_str()), Some(*reason));
    }
    assert_eq!(VerifierReason::parse("local_repairs_exhausted"), None);
    assert_eq!(VerifierReason::parse("flaky"), None);
    assert_eq!(WorkReason::parse("flaky"), None);
    assert_eq!(WorkReason::parse("reverify_exhausted"), None);
    assert_eq!(TaskReason::of(false, "repair_refused"), None);
    assert_eq!(TaskReason::of(true, "join_gate_refused"), None);
}

#[test]
fn discussion_and_major_wake_fingerprints_do_not_collide() {
    // M3K-04: a controversy id equal to another trigger's fingerprint must not merge wakes.
    let statement = "ship the parser";
    let sha = crate::context::sha256_hex(statement.as_bytes());
    let discussion = discussion_limit("p", "R", &sha, &["o".to_owned()], "limit");
    let major = major_decision("p", "R", &json!({"class": "spec"}), statement);
    assert_eq!(
        discussion.payload["fingerprint"],
        format!("discussion/{sha}")
    );
    assert_eq!(major.payload["fingerprint"], format!("major/{sha}"));
    assert!(
        !discussion.event_id.contains("discussion/discussion/"),
        "event id is already namespaced: {}",
        discussion.event_id
    );
    let policy = crate::supervise::Policy::Efficient;
    let left = crate::supervise::classify(policy, "need_decision", &discussion.payload, Some(1))
        .expect("discussion wake");
    let right = crate::supervise::classify(policy, "need_decision", &major.payload, Some(1))
        .expect("major wake");
    assert_ne!(left.key.fingerprint, right.key.fingerprint);
}

#[test]
fn a_variant_that_does_not_fit_its_task_is_refused_and_nothing_is_written() -> R {
    // Correction A's runtime mutation: a test-only caller passes a work reason for a verifier task, a source reason for
    // a task no round names, a verifier reason for a development task: IntegrityViolation, nothing written (the
    // transaction rolls back). The fitting ones are built.
    let dir = tempfile::tempdir()?;
    let (store, path) = open(&dir)?;
    drop(store);
    let mut conn = Connection::open(&path)?;
    conn.execute_batch(ROUND)?;
    let before = events(&path)?;
    for (task, reason) in [
        ("Q", TaskReason::Work(WorkReason::LocalRepairsExhausted)),
        ("V", TaskReason::Work(WorkReason::RetriesExhausted)),
        ("W", TaskReason::Source(SourceReason::Flaky)),
        ("Q", TaskReason::Source(SourceReason::ReverifyExhausted)),
        (
            "D",
            TaskReason::Verifier(VerifierReason::VerifierUnknownEffect),
        ),
        ("W", TaskReason::Verifier(VerifierReason::InvalidHandoff)),
    ] {
        let tx = conn.transaction()?;
        let built = task_event(&tx, need(task, reason));
        assert!(
            matches!(&built, Err(PersistError::IntegrityViolation(_))),
            "{task} {reason:?}: {built:?}"
        );
        drop(tx);
        assert_eq!(events(&path)?, before, "{task} {reason:?}");
    }
    for (task, reason) in [
        ("W", TaskReason::Work(WorkReason::AgentFailed)),
        ("D", TaskReason::Work(WorkReason::RetriesExhausted)),
        ("D", TaskReason::Source(SourceReason::JoinGateRefused)),
        ("Q", TaskReason::Verifier(VerifierReason::RetriesExhausted)),
    ] {
        let built = task_event(&conn, need(task, reason))?;
        assert_eq!(
            (
                built.kind.as_str(),
                built.payload["reason"].as_str(),
                built.payload["task_id"].as_str()
            ),
            (KIND, Some(reason.as_str()), Some(task)),
            "{reason:?}"
        );
        assert_eq!(built.payload["detail"], "d");
    }
    Ok(())
}

#[test]
fn a_verifiers_local_repair_is_refused_and_its_refusals_are_typed_by_its_task() -> R {
    // Repair::exhausted by the task's kind: a local repair's refusal of a verifier is an IntegrityViolation with
    // nothing written; a protocol correction's of a verifier is its question, of a development task the work's; a
    // reverification's of a source its source question.
    let dir = tempfile::tempdir()?;
    let (store, path) = open(&dir)?;
    drop(store);
    let mut conn = Connection::open(&path)?;
    conn.execute_batch(ROUND)?;
    let ask = |task: &str, repair: Repair| RepairRequest {
        run_id: "R".to_owned(),
        task_id: task.to_owned(),
        repair,
        limit: 0,
        detail: "d".to_owned(),
        action_id: None,
        hold: true,
    };
    let tx = conn.transaction()?;
    let refused = crate::persistence::retry::repair_in(
        &tx,
        &ask(
            "Q",
            Repair::Local {
                fingerprint: "f".to_owned(),
            },
        ),
    );
    assert!(
        matches!(refused, Err(PersistError::IntegrityViolation(_))),
        "{refused:?}"
    );
    drop(tx);
    for (task, repair, reason) in [
        (
            "Q",
            Repair::Protocol {
                attempt_id: "a".to_owned(),
            },
            "protocol_repairs_exhausted",
        ),
        (
            "W",
            Repair::Protocol {
                attempt_id: "a".to_owned(),
            },
            "protocol_repairs_exhausted",
        ),
        (
            "D",
            Repair::Reverify {
                root: "R1".to_owned(),
            },
            "reverify_exhausted",
        ),
        (
            "V",
            Repair::Reverify {
                root: "R1".to_owned(),
            },
            "reverify_exhausted",
        ),
    ] {
        let (_, commit) = crate::persistence::retry::repair_in(&conn, &ask(task, repair))?;
        let need = commit
            .events
            .iter()
            .find(|e| e.kind == crate::kinds::ProducedEventKind::NeedDecision)
            .ok_or("a refusal's question")?;
        assert_eq!(need.payload["reason"], reason, "{task}");
    }
    // W (a task no round names) has no reverification to refuse: its source question does not fit.
    let tx = conn.transaction()?;
    let refused = crate::persistence::retry::repair_in(
        &tx,
        &ask(
            "W",
            Repair::Reverify {
                root: "x".to_owned(),
            },
        ),
    );
    assert!(
        matches!(refused, Err(PersistError::IntegrityViolation(_))),
        "{refused:?}"
    );
    Ok(())
}

/// The workspace's product sources (hoh-core and hoh-app), test files and inline test modules left out, comments
/// dropped: (path, text).
fn product_sources() -> R<Vec<(PathBuf, String)>> {
    product_sources_in(&Path::new(env!("CARGO_MANIFEST_DIR")).join(".."))
}

/// [`product_sources`] of the workspace whose `crates/` directory is `crates` (a fixture tree in the guard's own test).
fn product_sources_in(crates: &Path) -> R<Vec<(PathBuf, String)>> {
    let mut found = Vec::new();
    for krate in ["hoh-core", "hoh-app"] {
        // Test code is left out by the guards' one classifier (CR-058).
        for path in crate::source_tree::product_files(&crates.join(krate).join("src"))? {
            let text = std::fs::read_to_string(&path)?;
            let product = match text.find("#[cfg(test)]\nmod tests {") {
                Some(at) => &text[..at],
                None => &text,
            };
            let product = product
                .lines()
                .filter(|line| !line.trim_start().starts_with("//"))
                .collect::<Vec<_>>()
                .join("\n");
            found.push((path, product));
        }
    }
    found.sort();
    Ok(found)
}

#[test]
fn every_need_decision_is_written_here_and_read_only_where_listed() -> R {
    // Correction A's guard (4), the scan: the Rust literal "need_decision" and the typed variant
    // `ProducedEventKind::NeedDecision` appear in the product only in kinds.rs, need.rs and its listed
    // readers (the supervisor's KINDS, the classification, the wake's urgency, the deferred questions'
    // filter and a repair's replayed verdict); a writer that builds the event itself turns this red.
    let allowed_literals = [
        ("hoh-core/src/kinds.rs", 1),
        ("hoh-core/src/persistence/need.rs", 1),
        ("hoh-core/src/persistence/supervise.rs", 1),
        ("hoh-core/src/supervise.rs", 1),
        ("hoh-core/src/persistence/wakes.rs", 1),
        ("hoh-core/src/persistence/retry.rs", 1),
        // CR-044 readers classify legacy repair ambiguity and replay determining Task facts;
        // neither constructs a need_decision event. Keep exact per-file literal counts.
        ("hoh-core/src/persistence/ui.rs", 1),
        ("hoh-core/src/persistence/ui/reducer.rs", 1),
        ("hoh-core/src/persistence/ui/stream.rs", 1),
    ];
    let allowed_typed = [
        ("hoh-core/src/persistence/need.rs", 3),
        ("hoh-core/src/persistence/verification.rs", 1),
        // `enum BlockedReason`'s variant declaration (not an event kind).
        ("hoh-core/src/protocol.rs", 1),
    ];
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let (mut found_literals, mut found_typed) = need_decision_names(&crates, &product_sources()?);
    let mut want_literals: Vec<(String, usize)> = allowed_literals
        .iter()
        .map(|(p, n)| ((*p).to_owned(), *n))
        .collect();
    want_literals.sort();
    found_literals.sort();
    assert_eq!(found_literals, want_literals);

    let mut want_typed: Vec<(String, usize)> = allowed_typed
        .iter()
        .map(|(p, n)| ((*p).to_owned(), *n))
        .collect();
    want_typed.sort();
    found_typed.sort();
    assert_eq!(found_typed, want_typed);
    Ok(())
}

/// Files (relative to `crates/`) with a count.
type Names = Vec<(String, usize)>;

/// The files of `sources` (relative to `crates`) that name the event kind `need_decision`, with how often: as the
/// Rust literal, and typed (`NeedDecision`, but `BlockedReason::NeedDecision` and longer names).
fn need_decision_names(crates: &Path, sources: &[(PathBuf, String)]) -> (Names, Names) {
    let mut found_literals = Vec::new();
    let mut found_typed = Vec::new();
    for (path, text) in sources {
        let name = path
            .strip_prefix(crates)
            .unwrap_or(path)
            .display()
            .to_string();
        let n = text.matches("\"need_decision\"").count();
        if n > 0 {
            found_literals.push((name.clone(), n));
        }
        // Catch both `ProducedEventKind::NeedDecision` and any bare `use ...::NeedDecision` import
        // (excluding `BlockedReason::NeedDecision` and `NeedDecisionAppended`).
        let m = text
            .match_indices("NeedDecision")
            .filter(|&(idx, _)| {
                let before = &text[..idx];
                let after = &text[idx + "NeedDecision".len()..];
                let word_after = after
                    .chars()
                    .next()
                    .is_none_or(|c| !c.is_alphanumeric() && c != '_');
                word_after
                    && !before.ends_with("BlockedReason::")
                    && name != "hoh-core/src/kinds.rs"
            })
            .count();
        if m > 0 {
            found_typed.push((name, m));
        }
    }
    (found_literals, found_typed)
}

/// GUARD-TESTMOD (docs/cr/CR-058-source-guards-test-modules.md): the guard judges a file by how its parent declares it.
/// The same file naming the kind is counted as a product module (`pub mod x;`) and not as a test module
/// (`#[cfg(test)] mod x;`), whose file is compiled only into test builds.
#[test]
fn guard_testmod_need_guard_leaves_a_test_module_file_out() -> R {
    let text = "pub const K: &str = \"need_decision\";\npub const T: ProducedEventKind = ProducedEventKind::NeedDecision;\n";
    for (declared, product) in [("pub mod", true), ("#[cfg(test)]\nmod", false)] {
        let dir = tempfile::tempdir()?;
        let crates = crate::source_tree::declared_tree(
            dir.path(),
            "hoh-core/src/persistence/x.rs",
            declared,
            text,
        )?;
        let (literals, typed) = need_decision_names(&crates, &product_sources_in(&crates)?);
        let x = |found: &Names| {
            found
                .iter()
                .any(|(p, n)| p == "hoh-core/src/persistence/x.rs" && *n == 1)
        };
        assert_eq!(
            (x(&literals), x(&typed)),
            (product, product),
            "declared `{declared}`: {literals:?} {typed:?}"
        );
    }
    Ok(())
}

/// GUARD-TESTMOD fix 1 (CR-058, GTM-R-102): [`product_sources_in`] returns the classifier's error, naming the file, when
/// a module declaration carries a `path` attribute, and on the real tree its file set is the classifier's product
/// files over this walker's roots (hoh-core and hoh-app).
#[test]
fn guard_testmod_need_walker_returns_the_classifier_error_and_reads_its_product_files() -> R {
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
    for krate in ["hoh-core", "hoh-app"] {
        expect.extend(crate::source_tree::product_files(
            &crates.join(krate).join("src"),
        )?);
    }
    expect.sort();
    assert_eq!(
        got, expect,
        "need reads a different set than the classifier"
    );
    Ok(())
}
