use crate::persistence::{Options, Store, selftest};
use crate::public_output::{PublicKind, PublicPart};
use rusqlite::Connection;
type R<T = ()> = Result<T, Box<dyn std::error::Error>>;
fn part(id: &str, offset: u64, part: u64) -> PublicPart {
    PublicPart {
        native_stream: "claude".into(),
        native_item_id: id.into(),
        part,
        received_offset: part,
        block_key: id.into(),
        stream: "text".into(),
        first_offset: offset,
        kind: PublicKind::Message,
        speaker: Some("assistant".into()),
        name: None,
        text: "same segment".repeat(2000),
        activity: None,
        model: None,
        usage: None,
        redacted: false,
        complete: false,
        frame_kind: None,
        count: None,
        withheld_bytes: None,
        input_id: None,
    }
}
#[tokio::test]
async fn test_011_05_native_occurrences_and_offsets_are_durable_and_idempotent() -> R {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join(".hoh/state.db");
    let options = || Options {
        wal_probe: Some(selftest::test_probe(None)),
        ..Options::new(crate::spawn::Direct::shared())
    };
    let store = Store::open(&path, options())?;
    Connection::open(&path)?.execute_batch("INSERT INTO projects(project_id,repo_path,created_at) VALUES('p','/repo','now'); INSERT INTO specs VALUES('s','p',printf('%064d',1),1); INSERT INTO runs(run_id,project_id,spec_id,state,mode,created_at) VALUES('r','p','s','RUNNING','AUTO','now'); INSERT INTO tasks(task_id,run_id,spec_id,state,role,created_seq) VALUES('t','r','s','RUNNING','developer',1); INSERT INTO attempts(attempt_id,task_id,state,role_epoch,host_epoch,config_revision) VALUES('a','t','RUNNING',1,1,1);")?;
    let first = part("message-a", 0, 0);
    let seq = store.record_public("a", 1, first.clone()).await?;
    assert!(
        store.record_public("a", 2, first.clone()).await.is_err(),
        "replay still validates the attempt epoch"
    );
    assert!(
        seq.is_some(),
        "native public message commits while attempt runs"
    );
    store.record_public("a", 1, part("message-b", 0, 0)).await?;
    store
        .record_public("a", 1, part("message-a", first.text.len() as u64, 1))
        .await?;
    let events = store.reader()?.events("r")?;
    let messages: Vec<_> = events
        .iter()
        .filter(|(k, _)| k == "public.message")
        .collect();
    assert_eq!(messages.len(), 3);
    assert_eq!(messages[0].1["block_id"], messages[2].1["block_id"]);
    assert_ne!(messages[0].1["block_id"], messages[1].1["block_id"]);
    let ids: Vec<_> = messages
        .iter()
        .map(|(_, p)| p["refs"][0]["artifact_id"].clone())
        .collect();
    assert_eq!(ids[0], ids[1]);
    assert_eq!(ids[0], ids[2]);
    assert!(!ids[0].is_null());
    drop(store);
    let store = Store::open(&path, options())?;
    assert_eq!(store.record_public("a", 1, first).await?, seq);
    assert_eq!(store.reader()?.events("r")?, events);
    let conn = Connection::open(&path)?;
    assert_eq!(
        conn.query_row("SELECT count(*) FROM public_segments", [], |r| r
            .get::<_, i64>(0))?,
        3
    );
    assert_eq!(
        conn.query_row("SELECT count(*) FROM pragma_foreign_key_check", [], |r| r
            .get::<_, i64>(
            0
        ))?,
        0
    );
    Ok(())
}

#[tokio::test]
async fn test_011_05_recovery_preserves_committed_text_and_marks_an_unfinished_stream() -> R {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join(".hoh/state.db");
    let store = Store::open(
        &path,
        Options {
            wal_probe: Some(selftest::test_probe(None)),
            ..Options::new(crate::spawn::Direct::shared())
        },
    )?;
    Connection::open(&path)?.execute_batch("INSERT INTO projects(project_id,repo_path,created_at) VALUES('p','/repo','now'); INSERT INTO specs VALUES('s','p',printf('%064d',1),1); INSERT INTO runs(run_id,project_id,spec_id,state,mode,created_at) VALUES('r','p','s','RUNNING','AUTO','now'); INSERT INTO tasks(task_id,run_id,spec_id,state,role,created_seq) VALUES('t','r','s','RUNNING','developer',1); INSERT INTO attempts(attempt_id,task_id,state,role_epoch,host_epoch,config_revision) VALUES('a','t','RUNNING',1,1,1);")?;
    let seq = store.record_public("a", 1, part("partial", 0, 0)).await?;
    let now = std::time::SystemTime::now();
    let row = store.reconcile_scan("p", now).await?.remove(0);
    store
        .reconcile_apply(
            row,
            crate::reconcile::Disposition::UnknownEffect {
                effects: Vec::new(),
                unknown: Vec::new(),
            },
            crate::reconcile::Process::Gone {
                basis: "test process ended before public stream completion".into(),
            },
            "reconcile",
            now,
            0,
        )
        .await?;
    let events = store.reader()?.events("r")?;
    assert!(
        events
            .iter()
            .any(|(k, p)| k == "public.gap" && p["attempt_id"] == "a"),
        "recovery must not present a partial stream as complete"
    );
    assert_eq!(
        store.record_public("a", 1, part("partial", 0, 0)).await?,
        seq
    );
    assert_eq!(
        events.iter().filter(|(k, _)| k == "public.message").count(),
        1
    );
    Ok(())
}

#[tokio::test]
async fn test_011_05_public_object_with_nul_is_classified_binary() -> R {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join(".hoh/state.db");
    let store = Store::open(
        &path,
        Options {
            wal_probe: Some(selftest::test_probe(None)),
            ..Options::new(crate::spawn::Direct::shared())
        },
    )?;
    Connection::open(&path)?.execute_batch("INSERT INTO projects(project_id,repo_path,created_at) VALUES('p','/repo','now'); INSERT INTO specs VALUES('s','p',printf('%064d',1),1); INSERT INTO runs(run_id,project_id,spec_id,state,mode,created_at) VALUES('r','p','s','RUNNING','AUTO','now'); INSERT INTO tasks(task_id,run_id,spec_id,state,role,created_seq) VALUES('t','r','s','RUNNING','developer',1); INSERT INTO attempts(attempt_id,task_id,state,role_epoch,host_epoch,config_revision) VALUES('a','t','RUNNING',1,1,1);")?;
    let mut nul = part("nul-body", 0, 0);
    nul.text = format!("prefix\0{}", "x".repeat(20_000));
    store.record_public("a", 1, nul).await?;
    let kind: String = Connection::open(&path)?.query_row(
        "SELECT text_kind FROM ui_object_metadata LIMIT 1",
        [],
        |r| r.get(0),
    )?;
    assert_eq!(kind, "binary");
    Ok(())
}

#[tokio::test]
async fn test_011_05_correlatable_native_user_echo_is_not_duplicated() -> R {
    use crate::persistence::{CommandOutcome, Input, Intent, NewEvent, RunTarget, SubmitCommand};
    let dir = tempfile::tempdir()?;
    let path = dir.path().join(".hoh/state.db");
    let store = Store::open(
        &path,
        Options {
            wal_probe: Some(selftest::test_probe(None)),
            ..Options::new(crate::spawn::Direct::shared())
        },
    )?;
    Connection::open(&path)?.execute_batch(
        "INSERT INTO projects(project_id,repo_path,created_at) VALUES('p','/repo','now');
         INSERT INTO specs VALUES('s','p',printf('%064d',1),1);
         INSERT INTO runs(run_id,project_id,spec_id,state,mode,created_at) VALUES('r','p','s','RUNNING','AUTO','now');
         INSERT INTO tasks(task_id,run_id,spec_id,state,role,created_seq) VALUES('t','r','s','RUNNING','developer',1);
         INSERT INTO attempts(attempt_id,task_id,state,role_epoch,host_epoch,config_revision) VALUES('a','t','RUNNING',1,1,1);",
    )?;
    let command_id = "cmd-echo-1";
    let input_id = crate::ids::child_id(command_id, "input");
    let accepted = store
        .submit_command(SubmitCommand {
            command_id: command_id.into(),
            idempotency_key: command_id.into(),
            kind: "SendInput".into(),
            run_id: "r".into(),
            expected_revision: 0,
            payload: serde_json::json!({"text":"please fix X","input_kind":"STEER","target_role":"developer"}),
            payload_sha256: "a".repeat(64),
            target: RunTarget::Input(Input::Send {
                text: "please fix X".into(),
                target_role: Some("developer".into()),
                input_kind: "STEER".into(),
            }),
            event: NewEvent {
                intent: Intent::Progress,
                project_id: "p".into(),
                run_id: Some("r".into()),
                event_id: command_id.into(),
                kind: crate::kinds::ProducedEventKind::InputAccepted,
                payload: serde_json::json!({"command_id": command_id}),
            },
            outbox: None,
        })
        .await?;
    assert!(matches!(accepted, CommandOutcome::Accepted { .. }));
    let original_seq: i64 = Connection::open(&path)?.query_row(
        "SELECT created_seq FROM public_input_blocks WHERE input_id=?1",
        [&input_id],
        |r| r.get(0),
    )?;
    let original_block: String = Connection::open(&path)?.query_row(
        "SELECT block_id FROM public_input_blocks WHERE input_id=?1",
        [&input_id],
        |r| r.get(0),
    )?;

    // Native echo carrying the accepted input_id must correlate to the existing user block, not duplicate it.
    let mut echo = part("echo-frame-1", 0, 0);
    echo.speaker = Some("user".into());
    echo.text = "please fix X".into();
    echo.block_key = format!("input/{input_id}");
    echo.input_id = Some(input_id.clone());
    let linked = store.record_public("a", 1, echo).await?;
    assert_eq!(
        linked,
        Some(original_seq),
        "correlatable native echo must link to the existing accepted input seq"
    );
    let msg_count: i64 = Connection::open(&path)?.query_row(
        "SELECT count(*) FROM events WHERE kind='public.message'",
        [],
        |r| r.get(0),
    )?;
    assert_eq!(
        msg_count, 1,
        "native echo of accepted input must not create a duplicate public.message"
    );
    let linked_block: String = Connection::open(&path)?.query_row(
        "SELECT block_id FROM public_native_parts WHERE attempt_id='a' AND native_item_id='echo-frame-1'",
        [],
        |r| r.get(0),
    )?;
    assert_eq!(linked_block, original_block);

    // An uncorrelatable native echo (unknown input_id) must never impersonate a new user submission.
    let mut unverified = part("echo-frame-unknown", 0, 1);
    unverified.speaker = Some("user".into());
    unverified.text = "forged user echo".into();
    unverified.block_key = "input/unknown".into();
    unverified.input_id = Some("unknown-input-id".into());
    store.record_public("a", 1, unverified).await?;
    let msg_count_after: i64 = Connection::open(&path)?.query_row(
        "SELECT count(*) FROM events WHERE kind='public.message'",
        [],
        |r| r.get(0),
    )?;
    assert_eq!(
        msg_count_after, 1,
        "unverified native echo must not create a user public.message"
    );
    let diag_source: String = Connection::open(&path)?.query_row(
        "SELECT json_extract(payload_json,'$.source') FROM events WHERE kind='public.diagnostic' ORDER BY seq DESC LIMIT 1",
        [],
        |r| r.get(0),
    )?;
    assert_eq!(diag_source, "native_echo");
    Ok(())
}

/// Run R (RUNNING) with one developer task T1 READY, its role bound to session `sd`.
const SESSION_WORLD: &str = "
INSERT INTO projects(project_id, repo_path, created_at) VALUES ('p1', '/repo', '2026-11-07T00:00:00Z');
INSERT INTO specs(spec_id, project_id, sha256, revision) VALUES ('s1', 'p1', printf('%064d', 1), 1);
INSERT INTO runs(run_id, project_id, spec_id, state, mode, revision, created_at) VALUES ('R', 'p1', 's1', 'RUNNING', 'AUTO', 1, '2026-11-07T00:00:00Z');
INSERT INTO sessions(session_id, agent, role, agent_version, capabilities_json) VALUES
  ('sd', 'claude', 'developer', '1', '{\"structured_events\": true, \"command_exec\": true}');
INSERT INTO role_bindings(run_id, role, agent, session_id, role_epoch, config_revision, bound_at) VALUES
  ('R', 'developer', 'claude', 'sd', 1, 1, '2026-11-07T00:00:00Z');
INSERT INTO tasks(task_id, run_id, spec_id, state, revision, role, created_seq, cost_estimate) VALUES
  ('T1', 'R', 's1', 'READY', 1, 'developer', 1, 1);
";

/// T1 dispatched and RUNNING in session `sd`: its attempt and role epoch.
async fn running_in_session(store: &Store, now: std::time::SystemTime) -> R<(String, i64)> {
    let context = crate::decision::Context {
        required_capabilities: [(
            "developer".to_owned(),
            ["structured_events", "command_exec"]
                .map(str::to_owned)
                .into_iter()
                .collect(),
        )]
        .into(),
        now: Some(now),
        ..crate::decision::Context::default()
    };
    store.pace_run("R", context.clone()).await?;
    let attempt = store
        .schedule_round("R", context)
        .await?
        .dispatched
        .ok_or("T1 not dispatched")?
        .attempt_id;
    let notice = store
        .runner_waiting("p1")
        .await?
        .dispatches
        .into_iter()
        .find(|d| d.attempt_id == attempt)
        .ok_or("no notice")?;
    assert!(store.runner_received(notice, now).await?);
    assert!(
        store
            .runner_running(
                &attempt,
                crate::persistence::AttemptFacts {
                    pid: Some(4242),
                    ..Default::default()
                },
                serde_json::json!({"kind": "proc"}),
            )
            .await?
    );
    Ok((attempt, 1))
}

/// DC-M4T09c: every kind of public gap (a native stream left unfinished, a dropped body, an interrupted attempt and
/// the process-end loss) carries the attempt's identity and is indexed in the session of the attempt's public blocks.
#[tokio::test]
async fn test_011_05_every_public_gap_kind_is_indexed_with_its_attempts_session() -> R {
    use crate::persistence::{Ending, Observed};
    use crate::public_output::{PublicDrop, PublicEndGap};
    let dir = tempfile::tempdir()?;
    let path = dir.path().join(".hoh/state.db");
    let store = Store::open(
        &path,
        Options {
            wal_probe: Some(selftest::test_probe(None)),
            ..Options::new(crate::spawn::Direct::shared())
        },
    )?;
    Connection::open(&path)?.execute_batch(SESSION_WORLD)?;
    let now = crate::time::parse_rfc3339("2026-11-07T00:00:00Z").ok_or("time")?;
    let (attempt, epoch) = running_in_session(&store, now).await?;
    let mut message = part("m1", 0, 0);
    message.text = "hello\n".into();
    store.record_public(&attempt, epoch, message).await?;
    let mut unfinished = part("gap/9/native_stream_unfinished", 0, 2);
    unfinished.kind = PublicKind::Gap;
    unfinished.block_key = "gap/9".into();
    unfinished.received_offset = 9;
    unfinished.speaker = None;
    unfinished.text = String::new();
    unfinished.activity = Some("native_stream_unfinished".into());
    store.record_public(&attempt, epoch, unfinished).await?;
    let mut place = part("m2", 6, 1);
    place.text = String::new();
    store
        .record_public_gap(
            &attempt,
            epoch,
            PublicDrop {
                part: place,
                dropped_bytes: 7,
                reason: "public_storage_error".into(),
                details: serde_json::Map::new(),
            },
        )
        .await?;
    assert!(
        store
            .runner_finished(
                &attempt,
                Ending {
                    success: false,
                    detail: "FAILED".into(),
                    class: crate::retry::FailureClass::Transient { retry_after: None },
                    at: now + std::time::Duration::from_secs(1),
                    draw: 0,
                    observed: Observed {
                        public_end_gap: Some(PublicEndGap {
                            reason: "public_output_lost".into(),
                            first_dropped_offset: Some(3),
                            unrecorded_parts: 1,
                            dropped_bytes: 4,
                            ..PublicEndGap::default()
                        }),
                        ..Observed::default()
                    },
                    unknown_effect: false,
                },
            )
            .await?
    );
    while !store.ui_backfill().await?.index_ready {}
    let conn = Connection::open(&path)?;
    let session: String = conn.query_row(
        "SELECT i.session_id FROM events e JOIN ui_event_index i ON i.seq=e.seq WHERE e.kind='public.message' AND i.attempt_id=?1",
        [&attempt],
        |r| r.get(0),
    )?;
    assert_eq!(session, "sd");
    let message: serde_json::Value = serde_json::from_str(&conn.query_row(
        "SELECT payload_json FROM events WHERE kind='public.message'",
        [],
        |r| r.get::<_, String>(0),
    )?)?;
    let gaps: i64 = conn.query_row(
        "SELECT count(*) FROM events WHERE kind='public.gap'",
        [],
        |r| r.get(0),
    )?;
    assert_eq!(gaps, 4, "one gap of each kind");
    // An interrupted attempt's gap is named by the state it ended in.
    let ended: String = conn.query_row(
        "SELECT state FROM attempts WHERE attempt_id=?1",
        [&attempt],
        |r| r.get(0),
    )?;
    for reason in [
        "native_stream_unfinished",
        "public_storage_error",
        ended.as_str(),
        "public_output_lost",
    ] {
        let (payload, indexed): (String, Option<String>) = conn
            .query_row(
                "SELECT e.payload_json,i.session_id FROM events e LEFT JOIN ui_event_index i ON i.seq=e.seq WHERE e.kind='public.gap' AND json_extract(e.payload_json,'$.reason')=?1",
                [reason],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .map_err(|e| format!("{reason}: {e}"))?;
        let gap: serde_json::Value = serde_json::from_str(&payload)?;
        assert_eq!(
            indexed.as_deref(),
            Some(session.as_str()),
            "{reason}: {gap}"
        );
        for key in [
            "attempt_id",
            "run_id",
            "task_id",
            "role",
            "role_epoch",
            "session_id",
            "config_revision",
            "spec_id",
        ] {
            assert_eq!(gap[key], message[key], "{reason} {key}: {gap}");
        }
        assert!(gap["block_id"].is_string(), "{reason}: {gap}");
        assert!(gap["current"].is_boolean(), "{reason}: {gap}");
        assert_eq!(gap["complete"], false, "{reason}: {gap}");
    }
    let end: serde_json::Value = serde_json::from_str(&conn.query_row(
        "SELECT payload_json FROM events WHERE kind='public.gap' AND json_extract(payload_json,'$.reason')='public_output_lost'",
        [],
        |r| r.get::<_, String>(0),
    )?)?;
    assert_eq!(end["first_dropped_offset"], 3, "{end}");
    assert_eq!(end["unrecorded_parts"], 1, "{end}");
    assert_eq!(end["dropped_bytes"], 4, "{end}");
    assert_eq!(end["dropped_parts"], 0, "{end}");
    assert_eq!(end["frames_after_close"], 0, "{end}");
    assert_eq!(
        end["current"], false,
        "an ended attempt's gap is history: {end}"
    );
    Ok(())
}

/// DC-M4T09c source guard: a `public.gap` event is built only by the store's one gap builder, never by a payload
/// assembled elsewhere (an inline, interrupted, unfinished, process-end or drain-lost gap alike).
#[test]
fn test_011_05_public_gap_events_have_one_builder() -> R {
    let crates = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .ok_or("no crates dir")?;
    let files = gap_sources(crates)?;
    assert!(
        files.len() > 50,
        "the guard scans the workspace: {}",
        files.len()
    );
    let (offenders, builder) = gap_offenders(crates, &files)?;
    assert!(
        offenders.is_empty(),
        "public.gap built outside its builder: {offenders:?}"
    );
    assert_eq!(builder, 1, "one gap builder in persistence/public.rs");
    Ok(())
}

/// The product `.rs` files of every crate under `crates` that [`test_011_05_public_gap_events_have_one_builder`] reads.
fn gap_sources(crates: &std::path::Path) -> R<Vec<std::path::PathBuf>> {
    let mut files = Vec::new();
    for entry in std::fs::read_dir(crates)? {
        let src = entry?.path().join("src");
        if src.is_dir() {
            // Test code is left out by the guards' one classifier (CR-058).
            files.extend(crate::source_tree::product_files(&src)?);
        }
    }
    Ok(files)
}

/// What [`test_011_05_public_gap_events_have_one_builder`] finds wrong in `files` (under `crates`), and how often
/// persistence/public.rs builds the gap kind.
fn gap_offenders(
    crates: &std::path::Path,
    files: &[std::path::PathBuf],
) -> Result<(Vec<String>, usize), Box<dyn std::error::Error>> {
    let mut offenders = Vec::new();
    let mut builder = 0;
    for file in files {
        let text = std::fs::read_to_string(file)?;
        // An inline test module closes the file; its fixtures are not production payloads.
        let text = text
            .find("#[cfg(test)]\nmod tests {")
            .map_or(text.as_str(), |at| &text[..at]);
        let rel = file.strip_prefix(crates)?.display().to_string();
        // M4-T03 typed every produced kind (CR-028 §2): the wire name lives only in the kind registry, and the typed
        // kind only where the registry maps PublicKind::Gap to it and in the list of kinds a stopped run still records
        // (neither builds a payload).
        let named = text.matches("\"public.gap\"").count();
        let allowed = usize::from(rel == "hoh-core/src/kinds.rs");
        if named != allowed {
            offenders.push(format!("{rel}: \"public.gap\" x{named}"));
        }
        let typed = text.matches("ProducedEventKind::PublicGap").count();
        let allowed = usize::from(rel == "hoh-core/src/persistence/hold.rs");
        if typed != allowed {
            offenders.push(format!("{rel}: ProducedEventKind::PublicGap x{typed}"));
        }
        // In the registry: the PublicKind mapping and the reader predicate `is_public_gap` (it parses a committed wire
        // kind and builds nothing; the Focus view uses it instead of the wire name).
        let mapped = text.matches("Self::PublicGap").count();
        let reader = "Self::parse(wire) == Some(Self::PublicGap)";
        let allowed = if rel == "hoh-core/src/kinds.rs" {
            1 + text.matches(reader).count().min(1)
        } else {
            0
        };
        if mapped != allowed {
            offenders.push(format!("{rel}: Self::PublicGap x{mapped}"));
        }
        // A PublicKind becomes an event kind only in persistence/public.rs (and where the conversions are defined).
        let produced = text.matches(".produced_kind()").count();
        let named_kinds = text.matches(".event_kind()").count();
        let from_public = text.matches("from_public_kind(").count();
        match rel.as_str() {
            "hoh-core/src/persistence/public.rs" => {
                builder = text.matches("PublicKind::Gap.produced_kind()").count();
                // The gap builder, the unverified echo's diagnostic, and the body path's kind behind the dispatch
                // that sends a native gap part to the gap builder.
                if produced != 3
                    || text
                        .matches("PublicKind::Diagnostic.produced_kind()")
                        .count()
                        != 1
                    || named_kinds != 0
                    || from_public != 0
                    || !text.contains("if part.kind == PublicKind::Gap {")
                {
                    offenders.push(format!(
                        "{rel}: .produced_kind() x{produced}, .event_kind() x{named_kinds}, from_public_kind x{from_public} or no gap dispatch"
                    ));
                }
            }
            // The conversions themselves: event_kind() is produced_kind()'s name, produced_kind() the registry's map.
            "hoh-core/src/public_output.rs" => {
                if produced != 1 || named_kinds != 0 || from_public != 1 {
                    offenders.push(format!("{rel}: PublicKind conversions changed"));
                }
            }
            "hoh-core/src/kinds.rs" => {
                if produced + named_kinds != 0 || from_public != 1 {
                    offenders.push(format!("{rel}: PublicKind conversions changed"));
                }
            }
            // Its own Repair::event_kind (a repair step's kind, never a PublicKind), called exactly twice.
            "hoh-core/src/persistence/retry.rs" => {
                if produced + from_public != 0
                    || named_kinds != 2
                    || text.matches("self.event_kind()").count()
                        + text.matches("request.repair.event_kind()").count()
                        != 2
                    || text.contains("PublicKind")
                {
                    offenders.push(format!("{rel}: .event_kind() beyond Repair's own"));
                }
            }
            _ => {
                if produced + named_kinds + from_public != 0 {
                    offenders.push(format!(
                        "{rel}: .produced_kind() x{produced}, .event_kind() x{named_kinds}, from_public_kind x{from_public}"
                    ));
                }
            }
        }
    }
    Ok((offenders, builder))
}

/// GUARD-TESTMOD (docs/cr/CR-058-source-guards-test-modules.md): the guard judges a file by how its parent declares it.
/// The same file building a gap payload is an offender as a product module (`pub mod x;`) and not as a test module
/// (`#[cfg(test)] mod x;`), whose file is compiled only into test builds.
#[test]
fn guard_testmod_public_gap_guard_leaves_a_test_module_file_out() -> R {
    let text = "pub fn f() -> &'static str {\n    \"public.gap\"\n}\n";
    for (declared, product) in [("pub mod", true), ("#[cfg(test)]\nmod", false)] {
        let dir = tempfile::tempdir()?;
        let crates = crate::source_tree::declared_tree(
            dir.path(),
            "hoh-core/src/persistence/x.rs",
            declared,
            text,
        )?;
        let (offenders, _) = gap_offenders(&crates, &gap_sources(&crates)?)?;
        assert_eq!(
            offenders.contains(&"hoh-core/src/persistence/x.rs: \"public.gap\" x1".to_owned()),
            product,
            "declared `{declared}`: {offenders:?}"
        );
    }
    Ok(())
}

/// GUARD-TESTMOD fix 1 (CR-058, GTM-R-102): [`gap_sources`] returns the classifier's error, naming the file, when a
/// module declaration carries a `path` attribute, and on the real tree its file set is the classifier's product files
/// over every crate `src/` under `crates`.
#[test]
fn guard_testmod_public_gap_walker_returns_the_classifier_error_and_reads_its_product_files() -> R {
    let dir = tempfile::tempdir()?;
    let fixture = crate::source_tree::write_tree(
        dir.path(),
        &[
            (
                "hoh-core/src/lib.rs",
                "#[cfg(test)]\n#[path = \"w.rs\"]\nmod w;\n",
            ),
            ("hoh-core/src/w.rs", "pub fn f() {}\n"),
        ],
    )?;
    let err = gap_sources(&fixture).unwrap_err().to_string();
    assert!(
        err.contains("hoh-core/src/lib.rs:3:")
            && err.contains("path attribute")
            && err.contains("mod w"),
        "{err}"
    );
    let crates = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .ok_or("no crates dir")?;
    let mut got = gap_sources(crates)?;
    got.sort();
    let mut expect = Vec::new();
    for entry in std::fs::read_dir(crates)? {
        let src = entry?.path().join("src");
        if src.is_dir() {
            expect.extend(crate::source_tree::product_files(&src)?);
        }
    }
    expect.sort();
    assert_eq!(
        got, expect,
        "the gap walker reads a different set than the classifier"
    );
    Ok(())
}

// Uses the debug-only object fixtures (artifact registration without roots, the reference index), like slice 4's
// TEST-064-03 component tests; the release profile compiles without them.
#[cfg(debug_assertions)]
#[tokio::test]
async fn test_064_03_public_bodies_from_the_public_path_are_object_roots() -> R {
    // M4-T03 slice 4 x M4-T09: bodies above the inline bound go through public::body (objects, artifacts,
    // public_segments occurrences and the event's refs) for both a native part and an accepted input. The object
    // GC must resolve both roots, keep the bodies past the grace period and index them, and still collect an
    // unrooted registered object in the same collection.
    use crate::persistence::{
        ArtifactRow, CommandOutcome, Input, Intent, NewEvent, RunTarget, StoreClock, SubmitCommand,
    };
    use std::time::{Duration, SystemTime};
    struct Later(SystemTime);
    impl crate::delivery::Clock for Later {
        fn now(&self) -> SystemTime {
            self.0
        }
    }
    let dir = tempfile::tempdir()?;
    let path = dir.path().join(".hoh/state.db");
    let grace = Duration::from_secs(48 * 3600);
    let store = Store::open(
        &path,
        Options {
            wal_probe: Some(selftest::test_probe(None)),
            clock: Some(StoreClock(std::sync::Arc::new(Later(
                SystemTime::now() + grace + Duration::from_secs(3600),
            )))),
            ..Options::new(crate::spawn::Direct::shared())
        },
    )?;
    Connection::open(&path)?.execute_batch(
        "INSERT INTO projects(project_id,repo_path,created_at) VALUES('p','/repo','now');
         INSERT INTO specs VALUES('s','p',printf('%064d',1),1);
         INSERT INTO runs(run_id,project_id,spec_id,state,mode,created_at) VALUES('r','p','s','RUNNING','AUTO','now');
         INSERT INTO tasks(task_id,run_id,spec_id,state,role,created_seq) VALUES('t','r','s','RUNNING','developer',1);
         INSERT INTO attempts(attempt_id,task_id,state,role_epoch,host_epoch,config_revision) VALUES('a','t','RUNNING',1,1,1);",
    )?;
    store
        .record_public("a", 1, part("native-body", 0, 0))
        .await?;
    let command_id = "cmd-large-input";
    let input_id = crate::ids::child_id(command_id, "input");
    let text = "accepted input body ".repeat(1000);
    let accepted = store
        .submit_command(SubmitCommand {
            command_id: command_id.into(),
            idempotency_key: command_id.into(),
            kind: "SendInput".into(),
            run_id: "r".into(),
            expected_revision: 0,
            payload: serde_json::json!({"text":text,"input_kind":"STEER","target_role":"developer"}),
            payload_sha256: "b".repeat(64),
            target: RunTarget::Input(Input::Send {
                text: text.clone(),
                target_role: Some("developer".into()),
                input_kind: "STEER".into(),
            }),
            event: NewEvent {
                intent: Intent::Progress,
                project_id: "p".into(),
                run_id: Some("r".into()),
                event_id: command_id.into(),
                kind: crate::kinds::ProducedEventKind::InputAccepted,
                payload: serde_json::json!({"command_id": command_id}),
            },
            outbox: None,
        })
        .await?;
    assert!(matches!(accepted, CommandOutcome::Accepted { .. }));
    // A registered object no root names: the same collection must remove it.
    let orphan = b"registered object without any root".to_vec();
    let orphan_sha = crate::objects::put_checked(dir.path(), &orphan, 0, None)
        .map_err(|e| e.to_string())?
        .as_str()
        .to_owned();
    store
        .debug_register_artifacts(vec![ArtifactRow {
            path: crate::objects::relative_path(&orphan_sha),
            text_kind: None,
            sha256: orphan_sha.clone().into(),
            bytes: orphan.len() as u64,
            mime: "text/plain".into(),
            kind: "fixture".into(),
            name: "orphan".into(),
        }])
        .await?;
    // (block_id, sha256, artifact_id, attempt_id, input_id)
    type Segment = (String, String, String, Option<String>, Option<String>);
    let segments: Vec<Segment> =
        Connection::open(&path)?
            .prepare("SELECT block_id,sha256,artifact_id,attempt_id,input_id FROM public_segments ORDER BY created_seq")?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)))?
            .collect::<Result<_, _>>()?;
    assert!(
        segments.iter().any(|s| s.3.as_deref() == Some("a"))
            && segments
                .iter()
                .any(|s| s.4.as_deref() == Some(input_id.as_str())),
        "both bodies are stored as public segment objects: {segments:?}"
    );
    for round in 0..2 {
        let report = store.collect_objects(dir.path(), grace).await?;
        assert_eq!(
            report.collected,
            if round == 0 {
                vec![orphan_sha.clone()]
            } else {
                Vec::new()
            },
            "round {round}: only the unrooted object is collected: {report:?}"
        );
        assert!(
            report.diagnostics.is_empty(),
            "round {round}: every public root resolves: {:?}",
            report.diagnostics
        );
        let reader = store.reader()?;
        let references = reader.debug_object_references()?;
        for (block, sha, artifact, ..) in &segments {
            assert!(
                dir.path()
                    .join(crate::objects::relative_path(sha))
                    .is_file(),
                "round {round}: public body {sha} kept"
            );
            let info = reader
                .artifact(artifact)?
                .ok_or("public segment artifact")?;
            assert!(!info.collected, "round {round}: {artifact} not tombstoned");
            assert_eq!(info.text_kind.as_deref(), Some("text"));
            assert!(
                references
                    .iter()
                    .any(|(k, id, s)| k == "public_block" && id == block && s == sha),
                "round {round}: {sha} indexed under its public block: {references:?}"
            );
            assert!(
                references
                    .iter()
                    .any(|(k, _, s)| k == "public.message" && s == sha),
                "round {round}: {sha} indexed under its public.message refs: {references:?}"
            );
        }
        assert!(!references.iter().any(|(_, _, s)| *s == orphan_sha));
    }
    assert!(
        !dir.path()
            .join(crate::objects::relative_path(&orphan_sha))
            .exists()
    );
    Ok(())
}

#[cfg(debug_assertions)]
struct LaterClock(std::time::SystemTime);
#[cfg(debug_assertions)]
impl crate::delivery::Clock for LaterClock {
    fn now(&self) -> std::time::SystemTime {
        self.0
    }
}

#[cfg(debug_assertions)]
fn open_aged_public_store(dir: &std::path::Path) -> R<(Store, std::time::Duration)> {
    use std::time::{Duration, SystemTime};
    let path = dir.join(".hoh/state.db");
    let grace = Duration::from_secs(48 * 3600);
    let store = Store::open(
        &path,
        Options {
            wal_probe: Some(selftest::test_probe(None)),
            clock: Some(crate::persistence::StoreClock(std::sync::Arc::new(
                LaterClock(SystemTime::now() + grace + Duration::from_secs(3600)),
            ))),
            ..Options::new(crate::spawn::Direct::shared())
        },
    )?;
    Connection::open(&path)?.execute_batch(
        "INSERT INTO projects(project_id,repo_path,created_at) VALUES('p','/repo','now');
         INSERT INTO specs VALUES('s','p',printf('%064d',1),1);
         INSERT INTO runs(run_id,project_id,spec_id,state,mode,created_at) VALUES('r','p','s','RUNNING','AUTO','now');
         INSERT INTO tasks(task_id,run_id,spec_id,state,role,created_seq) VALUES('t','r','s','RUNNING','developer',1);
         INSERT INTO attempts(attempt_id,task_id,state,role_epoch,host_epoch,config_revision) VALUES('a','t','RUNNING',1,1,1);",
    )?;
    Ok((store, grace))
}

#[cfg(debug_assertions)]
async fn register_unrooted(store: &Store, dir: &std::path::Path, bytes: &[u8]) -> R<String> {
    let sha = {
        let hash = crate::objects::put_checked(dir, bytes, 0, None).map_err(|e| e.to_string())?;
        let sha = hash.as_str().to_owned();
        drop(hash);
        sha
    };
    store
        .debug_register_artifacts(vec![crate::persistence::ArtifactRow {
            path: crate::objects::relative_path(&sha),
            text_kind: None,
            sha256: sha.clone().into(),
            bytes: bytes.len() as u64,
            mime: "text/plain".into(),
            kind: "fixture".into(),
            name: "orphan".into(),
        }])
        .await?;
    Ok(sha)
}

#[cfg(debug_assertions)]
fn message_part(id: &str, text: String) -> PublicPart {
    PublicPart {
        native_stream: "claude".into(),
        native_item_id: id.into(),
        part: 0,
        received_offset: 0,
        block_key: id.into(),
        stream: "text".into(),
        first_offset: 0,
        kind: PublicKind::Message,
        speaker: Some("assistant".into()),
        name: None,
        text,
        activity: None,
        model: None,
        usage: None,
        redacted: false,
        complete: false,
        frame_kind: None,
        count: None,
        withheld_bytes: None,
        input_id: None,
    }
}

// Mark first, then commit the same bytes through record_public. The sweep must refresh roots or the
// already-aged body is collected with the control orphan.
#[cfg(debug_assertions)]
#[tokio::test]
async fn test_064_03_public_body_committed_after_mark_is_kept() -> R {
    let dir = tempfile::tempdir()?;
    let (store, grace) = open_aged_public_store(dir.path())?;
    let late = "late public body ".repeat(1100);
    let late_sha = register_unrooted(&store, dir.path(), late.as_bytes()).await?;
    let control_sha =
        register_unrooted(&store, dir.path(), b"control orphan with no later root").await?;
    let scan = store.object_gc_scan(dir.path(), grace).await?;
    store
        .record_public("a", 1, message_part("late-body", late))
        .await?;
    let report = store.object_gc_sweep(scan).await?;
    assert_eq!(
        report.collected,
        vec![control_sha],
        "sweep refresh keeps the body committed after the mark: {report:?}"
    );
    assert!(
        report.diagnostics.is_empty(),
        "public root resolves: {:?}",
        report.diagnostics
    );
    let path = crate::objects::relative_path(&late_sha);
    assert!(
        dir.path().join(&path).is_file(),
        "late body {late_sha} kept"
    );
    let info = store
        .reader()?
        .artifact(&format!("{late_sha}:{path}"))?
        .ok_or("late artifact")?;
    assert!(!info.collected, "late body is not tombstoned");
    Ok(())
}

// A collected body put again through record_public is a canonical publication: register clears the tombstone.
#[cfg(debug_assertions)]
#[tokio::test]
async fn test_064_03_collected_body_republished_clears_tombstone() -> R {
    let dir = tempfile::tempdir()?;
    let (store, grace) = open_aged_public_store(dir.path())?;
    let text = "republished public body ".repeat(800);
    let sha = register_unrooted(&store, dir.path(), text.as_bytes()).await?;
    let path = crate::objects::relative_path(&sha);
    let artifact = format!("{sha}:{path}");
    let report = store.collect_objects(dir.path(), grace).await?;
    assert_eq!(report.collected, vec![sha.clone()], "{report:?}");
    assert!(
        !dir.path().join(&path).exists(),
        "collected body was unlinked"
    );
    assert!(
        store
            .reader()?
            .artifact(&artifact)?
            .ok_or("artifact")?
            .collected
    );
    store
        .record_public("a", 1, message_part("again", text))
        .await?;
    let info = store.reader()?.artifact(&artifact)?.ok_or("artifact")?;
    assert!(
        !info.collected,
        "register clears the tombstone of a body republished through the public path"
    );
    assert_eq!(info.text_kind.as_deref(), Some("text"));
    assert!(
        dir.path().join(&path).is_file(),
        "public put restores the collected object"
    );
    let again = store.collect_objects(dir.path(), grace).await?;
    assert!(
        again.collected.is_empty(),
        "the republished body is a root: {again:?}"
    );
    assert!(dir.path().join(&path).is_file());
    Ok(())
}

/// TEST-011-05 "旧epoch不更新当前活动" at the writer (docs/adr/ADR-043.md slice S1-g; docs/m4-native-public-streams.md,
/// S1-g): a part of a RUNNING attempt is current only while its run's role binding is still at the attempt's epoch. The
/// binding is moved past it by a direct update here: in the product every epoch change waits while the role has an
/// attempt in flight (staffing's Rebind/Switch, a team change), so this guard is the writer's own, not a path the
/// runner reaches. The part after the move keeps the attempt's epoch and is history (`current` false).
#[tokio::test]
async fn test_011_05_a_running_attempts_part_past_its_bindings_epoch_is_not_current() -> R {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join(".hoh/state.db");
    let store = Store::open(
        &path,
        Options {
            wal_probe: Some(selftest::test_probe(None)),
            ..Options::new(crate::spawn::Direct::shared())
        },
    )?;
    Connection::open(&path)?.execute_batch(SESSION_WORLD)?;
    let now = crate::time::parse_rfc3339("2026-11-07T00:00:00Z").ok_or("time")?;
    let (attempt, epoch) = running_in_session(&store, now).await?;
    let current_of = |id: &str| -> R<serde_json::Value> {
        let payload: String = Connection::open(&path)?.query_row(
            "SELECT payload_json FROM events WHERE kind='public.message' AND json_extract(payload_json,'$.native_item_id')=?1",
            [id],
            |r| r.get(0),
        )?;
        let payload: serde_json::Value = serde_json::from_str(&payload)?;
        Ok(serde_json::json!([
            payload["role_epoch"],
            payload["current"]
        ]))
    };
    store
        .record_public(&attempt, epoch, part("at-its-epoch", 0, 0))
        .await?;
    assert_eq!(
        current_of("at-its-epoch")?,
        serde_json::json!([epoch, true])
    );
    Connection::open(&path)?.execute(
        "UPDATE role_bindings SET role_epoch = role_epoch + 1 WHERE run_id = 'R' AND role = 'developer'",
        [],
    )?;
    store
        .record_public(&attempt, epoch, part("past-its-epoch", 0, 1))
        .await?;
    assert_eq!(
        current_of("past-its-epoch")?,
        serde_json::json!([epoch, false])
    );
    Ok(())
}

/// A held final answer's registration (CR-054 section 3.6): a body-less diagnostic on its block.
fn registration(id: &str, offset: u64) -> PublicPart {
    let mut p = part(
        &format!("withheld/{offset}/final_answer/message/{id}"),
        0,
        0,
    );
    p.native_stream = "codex-app-server".into();
    p.block_key = format!("message/{id}");
    p.received_offset = offset;
    p.kind = PublicKind::Diagnostic;
    p.speaker = None;
    p.text = String::new();
    p.activity = Some(crate::public_output::WITHHELD.into());
    p
}

/// M4-T11 S2-b' fix 1 (review A (c), (f)): at an attempt's end, in that end's transaction, each registered held block
/// that nothing complete and no gap came on gets its one `final_answer_withheld` gap (after its registration, with its
/// identity, history); a block published whole gets none. A registration an aborted drain could not store
/// (`Store::keep_unwritten_public`) is written first, then its gap; one stored already is not stored twice, and what is
/// not a registration is not kept.
#[tokio::test]
async fn test_011_05_s2bp_fix1_c_f_the_attempt_end_gives_each_never_completed_held_block_its_gap()
-> R {
    use crate::persistence::{Ending, Observed};
    let dir = tempfile::tempdir()?;
    let path = dir.path().join(".hoh/state.db");
    let store = Store::open(
        &path,
        Options {
            wal_probe: Some(selftest::test_probe(None)),
            ..Options::new(crate::spawn::Direct::shared())
        },
    )?;
    Connection::open(&path)?.execute_batch(SESSION_WORLD)?;
    let now = crate::time::parse_rfc3339("2026-11-07T00:00:00Z").ok_or("time")?;
    let (attempt, epoch) = running_in_session(&store, now).await?;
    // whole: registered, then published whole; never: registered only; lost: registered in a drain that was aborted.
    store
        .record_public(&attempt, epoch, registration("whole", 1))
        .await?;
    let mut answer = part("item/completed/whole", 0, 0);
    answer.native_stream = "codex-app-server".into();
    answer.block_key = "message/whole".into();
    answer.received_offset = 5;
    answer.text = "the answer\n".into();
    answer.complete = true;
    store.record_public(&attempt, epoch, answer.clone()).await?;
    store
        .record_public(&attempt, epoch, registration("never", 7))
        .await?;
    store.keep_unwritten_public(
        &attempt,
        epoch,
        vec![registration("lost", 9), registration("never", 7), answer],
    );
    assert!(
        store
            .runner_finished(
                &attempt,
                Ending {
                    success: false,
                    detail: "CANCELLED".into(),
                    class: crate::retry::FailureClass::Transient { retry_after: None },
                    at: now + std::time::Duration::from_secs(1),
                    draw: 0,
                    observed: Observed::default(),
                    unknown_effect: false,
                },
            )
            .await?
    );
    let conn = Connection::open(&path)?;
    let rows: Vec<(i64, String, serde_json::Value)> = conn
        .prepare(
            "SELECT seq,kind,payload_json FROM events WHERE kind LIKE 'public.%' ORDER BY seq",
        )?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get::<_, String>(2)?)))?
        .map(|r| {
            let (seq, kind, payload) = r?;
            Ok((
                seq,
                kind,
                serde_json::from_str(&payload).unwrap_or_default(),
            ))
        })
        .collect::<Result<_, rusqlite::Error>>()?;
    let on = |id: &str, kind: &str| -> Vec<(i64, serde_json::Value)> {
        rows.iter()
            .filter(|(_, k, p)| {
                k == kind
                    && p["native_item_id"]
                        .as_str()
                        .is_some_and(|n| n.ends_with(&format!("/message/{id}")))
            })
            .map(|(seq, _, p)| (*seq, p.clone()))
            .collect()
    };
    let all = serde_json::to_string(&rows.iter().map(|(_, k, p)| (k, p)).collect::<Vec<_>>())?;
    assert!(on("whole", "public.gap").is_empty(), "whole: {all}");
    for id in ["never", "lost"] {
        let registered = on(id, "public.diagnostic");
        let gaps = on(id, "public.gap");
        assert_eq!(registered.len(), 1, "{id}: one registration: {all}");
        assert_eq!(gaps.len(), 1, "{id}: one gap: {all}");
        let ((r, registration), (g, gap)) = (&registered[0], &gaps[0]);
        assert!(r < g, "{id}: the gap after its registration: {all}");
        assert_eq!(gap["block_id"], registration["block_id"], "{all}");
        assert_eq!(gap["reason"], crate::public_output::WITHHELD, "{all}");
        assert_eq!(gap["activity"], crate::public_output::WITHHELD, "{all}");
        assert_eq!(gap["complete"], false, "{all}");
        assert_eq!(gap["current"], false, "{all}");
        assert_eq!(gap["attempt_id"], registration["attempt_id"], "{all}");
        assert_eq!(gap["session_id"], registration["session_id"], "{all}");
        assert_eq!(
            gap["native_item_id"], registration["native_item_id"],
            "{all}"
        );
    }
    assert_eq!(
        rows.iter()
            .filter(|(_, k, p)| k == "public.message" && p["complete"] == true)
            .count(),
        1,
        "the published answer once, kept parts not re-stored: {all}"
    );
    Ok(())
}

/// FLAKE-25 / F3-05: the interrupted drain counted a body and a held registration as unrecorded. The end
/// transaction writes the registration, so only the body remains unrecorded. Run both exact and upper-bound
/// counts: an unanswered reconciliation must remain explicit while a body could have committed behind the drain.
#[tokio::test]
async fn test_011_05_flake25_end_count_excludes_the_registration_it_writes() -> R {
    use crate::persistence::{Ending, Observed};
    use crate::public_output::PublicEndGap;
    for upper_bound in [None, Some("reconciliation_deadline_passed".to_owned())] {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join(".hoh/state.db");
        let store = Store::open(
            &path,
            Options {
                wal_probe: Some(selftest::test_probe(None)),
                ..Options::new(crate::spawn::Direct::shared())
            },
        )?;
        Connection::open(&path)?.execute_batch(SESSION_WORLD)?;
        let now = crate::time::parse_rfc3339("2026-11-07T00:00:00Z").ok_or("time")?;
        let (attempt, epoch) = running_in_session(&store, now).await?;
        store.keep_unwritten_public(&attempt, epoch, vec![registration("queued", 9)]);
        store
            .runner_finished(
                &attempt,
                Ending {
                    success: false,
                    detail: "PROTOCOL_INCOMPLETE".into(),
                    class: crate::retry::FailureClass::Decision,
                    at: now + std::time::Duration::from_secs(1),
                    draw: 0,
                    observed: Observed {
                        public_end_gap: Some(PublicEndGap {
                            reason: "public_storage_interrupted_at_process_end".into(),
                            unrecorded_parts: 2,
                            dropped_bytes: 4,
                            first_dropped_offset: Some(8),
                            unrecorded_upper_bound: upper_bound.clone(),
                            ..Default::default()
                        }),
                        ..Default::default()
                    },
                    unknown_effect: false,
                },
            )
            .await?;
        let conn = Connection::open(&path)?;
        let count: i64 = conn.query_row(
            "SELECT count(*) FROM public_native_parts WHERE native_item_id LIKE 'withheld/%'",
            [],
            |r| r.get(0),
        )?;
        assert_eq!(
            count, 2,
            "the end wrote the registration and its withheld gap"
        );
        let raw: String = conn.query_row("SELECT payload_json FROM events WHERE kind='public.gap' AND json_extract(payload_json,'$.reason')='public_storage_interrupted_at_process_end'", [], |r| r.get(0))?;
        let end: serde_json::Value = serde_json::from_str(&raw)?;
        assert_eq!(
            end["unrecorded_parts"], 1,
            "F3-05: the end transaction wrote the queued registration; only the unwritten body remains unrecorded"
        );
        assert_eq!(end["dropped_bytes"], 4);
        assert_eq!(
            end["unrecorded_upper_bound"],
            serde_json::json!(upper_bound)
        );
    }
    Ok(())
}

/// FLAKE-25: a drain commit whose reply was lost and an unwritten gap both reach the end. Every retained fact
/// uses its original identity; a withheld-answer notice prevents a spurious withheld gap. Bodies stay unwritten.
#[tokio::test]
async fn test_011_05_flake25_end_facts_keep_native_identity_and_leave_bodies_unwritten() -> R {
    use crate::persistence::{Ending, Observed};
    use crate::public_output::PublicEndGap;
    let dir = tempfile::tempdir()?;
    let path = dir.path().join(".hoh/state.db");
    let options = || Options {
        wal_probe: Some(selftest::test_probe(None)),
        ..Options::new(crate::spawn::Direct::shared())
    };
    let store = Store::open(&path, options())?;
    Connection::open(&path)?.execute_batch(SESSION_WORLD)?;
    let now = crate::time::parse_rfc3339("2026-11-07T00:00:00Z").ok_or("time")?;
    let (attempt, epoch) = running_in_session(&store, now).await?;
    let mut first = part("gap/first", 0, 1);
    first.text.clear();
    first.kind = PublicKind::Gap;
    first.activity = Some("native_stream_unfinished".into());
    let mut second = first.clone();
    second.native_item_id = "gap/second".into();
    second.received_offset = 2;
    let registered = registration("held", 3);
    let mut notice = registered.clone();
    notice.native_item_id = "notice/held".into();
    notice.kind = PublicKind::Message;
    notice.activity = Some("final_answer_blocked".into());
    notice.complete = true;
    notice.text = "Answer blocked".into();
    let mut activity = first.clone();
    activity.kind = PublicKind::Activity;
    activity.native_item_id = "retry/4".into();
    activity.activity = Some("auto_retry_end".into());
    let mut diagnostic = activity.clone();
    diagnostic.kind = PublicKind::Diagnostic;
    diagnostic.native_item_id = "diagnostic/summary/5".into();
    diagnostic.activity = Some("private_or_unmapped_native_frame".into());
    diagnostic.frame_kind = Some("agent_end".into());
    diagnostic.count = Some(3);
    let facts = vec![
        first.clone(),
        second,
        registered,
        notice,
        activity,
        diagnostic,
    ];
    // A real drain write won the race, but its loss ledger still lists this identity at abort.
    let original_seq = store.record_public(&attempt, epoch, first.clone()).await?;
    let mut body = part("unwritten-body", 0, 6);
    body.text = "body".into();
    let mut kept = facts.clone();
    kept.push(body);
    store.keep_unwritten_public(&attempt, epoch, kept);
    store
        .runner_finished(
            &attempt,
            Ending {
                success: false,
                detail: "PROTOCOL_INCOMPLETE".into(),
                class: crate::retry::FailureClass::Decision,
                at: now + std::time::Duration::from_secs(1),
                draw: 0,
                observed: Observed {
                    public_end_gap: Some(PublicEndGap {
                        reason: "public_storage_interrupted_at_process_end".into(),
                        unrecorded_parts: 7,
                        dropped_bytes: 4 + "Answer blocked".len() as u64,
                        unrecorded_upper_bound: Some("reconciliation_deadline_passed".into()),
                        ..Default::default()
                    }),
                    ..Default::default()
                },
                unknown_effect: false,
            },
        )
        .await?;
    let conn = Connection::open(&path)?;
    let native: i64 = conn.query_row(
        "SELECT count(*) FROM public_native_parts WHERE attempt_id=?1",
        [&attempt],
        |r| r.get(0),
    )?;
    assert_eq!(
        native, 6,
        "FLAKE-25: every end fact once at its original native identity, no body and no extra withheld gap"
    );
    let body_count: i64 = conn.query_row(
        "SELECT count(*) FROM public_native_parts WHERE native_item_id='unwritten-body'",
        [],
        |r| r.get(0),
    )?;
    assert_eq!(body_count, 0);
    for fact in &facts {
        let (event_id, raw): (String, String) = conn.query_row(
            "SELECT e.event_id,e.payload_json FROM public_native_parts p JOIN events e ON e.seq=p.created_seq WHERE p.attempt_id=?1 AND p.native_stream=?2 AND p.native_item_id=?3 AND p.part=?4",
            rusqlite::params![attempt, fact.native_stream, fact.native_item_id, i64::try_from(fact.part)?], |r| Ok((r.get(0)?, r.get(1)?)))?;
        assert_eq!(
            event_id,
            crate::ids::child_id(
                &attempt,
                &format!(
                    "public-part/{}/{}/{}",
                    fact.native_stream, fact.native_item_id, fact.part
                )
            )
        );
        let payload: serde_json::Value = serde_json::from_str(&raw)?;
        assert_eq!(payload["activity"], serde_json::json!(fact.activity));
        if fact.kind == PublicKind::Diagnostic && fact.count.is_some() {
            assert_eq!(payload["count"], 3);
        }
    }
    let raw: String = conn.query_row("SELECT payload_json FROM events WHERE kind='public.gap' AND json_extract(payload_json,'$.reason')='public_storage_interrupted_at_process_end'", [], |r| r.get(0))?;
    let end: serde_json::Value = serde_json::from_str(&raw)?;
    assert_eq!(
        end["unrecorded_parts"], 1,
        "only the body remains unrecorded"
    );
    assert_eq!(end["dropped_bytes"], 4);
    assert_eq!(
        end["unrecorded_upper_bound"],
        "reconciliation_deadline_passed"
    );
    let before: i64 = conn.query_row("SELECT count(*) FROM events", [], |r| r.get(0))?;
    drop((conn, store));
    let store = Store::open(&path, options())?;
    assert_eq!(
        store.record_public(&attempt, epoch, first).await?,
        original_seq
    );
    for fact in facts {
        store.record_public(&attempt, epoch, fact).await?;
    }
    assert_eq!(
        Connection::open(&path)?
            .query_row("SELECT count(*) FROM events", [], |r| r.get::<_, i64>(0))?,
        before,
        "reopening and replaying every original identity adds no events"
    );
    Ok(())
}

/// Fails every write commit while armed (the attempt end's transaction rolls back).
#[derive(Debug, Default)]
struct FailCommits(std::sync::atomic::AtomicBool);
impl crate::persistence::FaultHooks for FailCommits {
    fn before_commit(&self) -> Result<(), crate::persistence::PersistError> {
        if self.0.load(std::sync::atomic::Ordering::SeqCst) {
            Err(crate::persistence::PersistError::Storage(
                "test fault: the commit fails".into(),
            ))
        } else {
            Ok(())
        }
    }
}

/// S2BP-R-304 (review A3): a registration kept for an attempt's end ([`Store::keep_unwritten_public`]) is removed once
/// the attempt-end transaction that wrote it commits, never before: an end whose commit fails keeps it for the next try,
/// which writes it (with its gap) once and then lets it go.
#[tokio::test]
async fn test_011_05_s2bp_fix2_r304_a_kept_registration_goes_once_the_end_that_wrote_it_commits()
-> R {
    use crate::persistence::{Ending, Observed};
    use std::sync::atomic::Ordering;
    let dir = tempfile::tempdir()?;
    let path = dir.path().join(".hoh/state.db");
    let faults = std::sync::Arc::new(FailCommits::default());
    let store = Store::open(
        &path,
        Options {
            wal_probe: Some(selftest::test_probe(None)),
            faults: faults.clone(),
            ..Options::new(crate::spawn::Direct::shared())
        },
    )?;
    Connection::open(&path)?.execute_batch(SESSION_WORLD)?;
    let now = crate::time::parse_rfc3339("2026-11-07T00:00:00Z").ok_or("time")?;
    let (attempt, epoch) = running_in_session(&store, now).await?;
    store.keep_unwritten_public(&attempt, epoch, vec![registration("lost", 9)]);
    assert_eq!(store.unwritten_public(&attempt).len(), 1);
    let ending = Ending {
        success: false,
        detail: "CANCELLED".into(),
        class: crate::retry::FailureClass::Transient { retry_after: None },
        at: now + std::time::Duration::from_secs(1),
        draw: 0,
        observed: Observed::default(),
        unknown_effect: false,
    };
    faults.0.store(true, Ordering::SeqCst);
    assert!(
        store
            .runner_finished(&attempt, ending.clone())
            .await
            .is_err()
    );
    faults.0.store(false, Ordering::SeqCst);
    assert_eq!(
        store.unwritten_public(&attempt).len(),
        1,
        "a rolled-back end keeps it"
    );
    // S2BP-R-502: an unrelated commit between the rolled-back end and the retry must not consume
    // read marks left behind by the failed end (kills mutant MC3: forget_reads emptied).
    assert!(
        store
            .record_public(&attempt, epoch, part("unrelated-between-retries", 0, 1))
            .await?
            .is_some(),
        "unrelated commit between failed end and retry must commit"
    );
    assert_eq!(
        store.unwritten_public(&attempt).len(),
        1,
        "an unrelated commit after a rolled-back end must keep the registration"
    );
    assert!(store.runner_finished(&attempt, ending).await?);
    assert!(
        store.unwritten_public(&attempt).is_empty(),
        "the committed end that wrote it lets it go"
    );
    let conn = Connection::open(&path)?;
    let count = |kind: &str| -> rusqlite::Result<i64> {
        conn.query_row(
            "SELECT count(*) FROM events WHERE kind=?1 AND json_extract(payload_json,'$.native_item_id') LIKE '%/message/lost'",
            [kind],
            |r| r.get(0),
        )
    };
    assert_eq!(count("public.diagnostic")?, 1);
    assert_eq!(count("public.gap")?, 1);
    Ok(())
}

/// S2BP-R-304 (review A3): past [`writer::UNWRITTEN_MAX`] registrations the oldest by insertion go, whatever the order
/// of their attempts' ids: an attempt kept first loses its oldest; one kept later, with an id that sorts first, keeps
/// all of its own.
#[test]
fn test_011_05_s2bp_fix2_r304_unwritten_evicts_the_oldest_by_insertion() {
    let unwritten = super::super::writer::Unwritten::default();
    let max = super::super::writer::UNWRITTEN_MAX;
    let early: Vec<PublicPart> = (0..max as u64)
        .map(|i| registration(&format!("early-{i}"), i))
        .collect();
    unwritten.keep("p/z-kept-first", 1, early);
    let late: Vec<PublicPart> = (0..100u64)
        .map(|i| registration(&format!("late-{i}"), i))
        .collect();
    unwritten.keep("p/a-kept-later", 1, late.clone());
    let kept_late: Vec<PublicPart> = unwritten
        .of("p/a-kept-later")
        .into_iter()
        .map(|(_, p)| p)
        .collect();
    assert_eq!(kept_late, late, "the later attempt keeps all of its own");
    let kept_early = unwritten.of("p/z-kept-first");
    assert_eq!(kept_early.len(), max - 100);
    assert_eq!(
        kept_early.first().map(|(_, p)| p.block_key.clone()),
        Some("message/early-100".to_owned()),
        "its oldest went first"
    );
}

fn open_attempt() -> R<(tempfile::TempDir, Store, std::path::PathBuf)> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join(".hoh/state.db");
    let store = Store::open(
        &path,
        Options {
            wal_probe: Some(selftest::test_probe(None)),
            ..Options::new(crate::spawn::Direct::shared())
        },
    )?;
    Connection::open(&path)?.execute_batch(
        "INSERT INTO projects(project_id,repo_path,created_at) VALUES('p','/repo','now'); \
         INSERT INTO specs VALUES('s','p',printf('%064d',1),1); \
         INSERT INTO runs(run_id,project_id,spec_id,state,mode,created_at) VALUES('r','p','s','RUNNING','AUTO','now'); \
         INSERT INTO tasks(task_id,run_id,spec_id,state,role,created_seq) VALUES('t','r','s','RUNNING','developer',1); \
         INSERT INTO attempts(attempt_id,task_id,state,role_epoch,host_epoch,config_revision) VALUES('a','t','RUNNING',1,1,1);",
    )?;
    Ok((dir, store, path))
}

fn table_count(path: &std::path::Path, table: &str) -> R<i64> {
    let conn = Connection::open(path)?;
    Ok(
        conn.query_row(&format!("SELECT count(*) FROM {table}"), [], |row| {
            row.get(0)
        })?,
    )
}

/// CR-028 §5.1: a group the writer actually writes past 500 rows rolls back before COMMIT.
#[tokio::test]
async fn test_064_05_writer_rejects_a_group_over_500_rows() -> R {
    let (_dir, store, path) = open_attempt()?;
    let parts: Vec<_> = (0..501)
        .map(|i| {
            let mut item = part(&format!("rows{i}"), 0, 0);
            item.text = "x".into();
            item
        })
        .collect();
    let result = store.record_public_group("a", 1, parts).await;
    let rows: i64 = Connection::open(&path)?.query_row(
        "SELECT (SELECT count(*) FROM events) + (SELECT count(*) FROM public_native_parts) + (SELECT count(*) FROM ui_event_index)",
        [],
        |row| row.get(0),
    )?;
    let watermark = *store.watermark().borrow();
    assert!(
        result.is_err(),
        "writer must reject an oversized group, accepted={} rows={rows} watermark={watermark}",
        result.is_ok()
    );
    assert_eq!(rows, 0, "the refused group rolls back, rows={rows}");
    assert_eq!(watermark, 0, "watermark stays until a committed group");
    store
        .record_public("a", 1, part("after-rows", 0, 0))
        .await?;
    Ok(())
}

/// CR-028 §5.1 counts serialized event bytes, not only the body text.
#[tokio::test]
async fn test_064_05_writer_rejects_a_group_over_one_mebibyte() -> R {
    let (_dir, store, path) = open_attempt()?;
    let parts: Vec<_> = (0..8)
        .map(|i| {
            let mut item = part(&format!("bytes{i}"), 0, 0);
            item.text = "x".into();
            item.model = Some("M".repeat(160 * 1024));
            item
        })
        .collect();
    let result = store.record_public_group("a", 1, parts).await;
    let bytes: i64 = Connection::open(&path)?.query_row(
        "SELECT coalesce(sum(length(CAST(payload_json AS BLOB))),0) FROM events",
        [],
        |row| row.get(0),
    )?;
    let watermark = *store.watermark().borrow();
    assert!(
        result.is_err(),
        "writer must bound serialized row bytes, accepted={} event_payload_bytes={bytes} watermark={watermark}",
        result.is_ok()
    );
    assert_eq!(
        bytes, 0,
        "the refused group rolls back, event_payload_bytes={bytes}"
    );
    assert_eq!(watermark, 0, "watermark stays until a committed group");
    Ok(())
}

/// A duplicate inside one group, and a replay after the caller missed COMMIT, stay one row each.
#[tokio::test]
async fn test_011_05_group_prior_lookup_ui_rows_and_replay() -> R {
    let (_dir, store, path) = open_attempt()?;
    let old = part("prior", 0, 0);
    let first = store.record_public("a", 1, old.clone()).await?;
    let new = part("fresh", 0, 0);
    let batch = vec![old.clone(), new.clone(), new, old];
    let got = store.record_public_group("a", 1, batch.clone()).await?;
    assert_eq!(
        got[0], first,
        "the group's prior hit returns the existing seq"
    );
    assert_eq!(
        got[0], got[3],
        "the same part twice in one group is one seq"
    );
    assert_eq!(got[1], got[2], "a new part twice in one group is one seq");
    let before = store.reader()?.events("r")?;
    assert_eq!(before.len(), 2, "one event per distinct part");
    assert_eq!(
        store.record_public_group("a", 1, batch).await?,
        got,
        "a replay after a lost COMMIT result writes nothing new"
    );
    assert_eq!(store.reader()?.events("r")?, before);
    for table in [
        "events",
        "public_native_parts",
        "public_segments",
        "ui_event_index",
    ] {
        let count = table_count(&path, table)?;
        assert_eq!(
            count, 2,
            "each distinct part has one row in {table}, count={count}"
        );
    }
    assert_eq!(*store.watermark().borrow(), 2);
    Ok(())
}

/// An error at any member rolls the whole group back, including rows written earlier in it.
#[tokio::test]
async fn test_011_05_failed_group_leaves_zero_rows() -> R {
    for bad_at in 0..8 {
        let (dir, store, path) = open_attempt()?;
        let parts: Vec<_> = (0..8).map(|i| part(&format!("k{i}"), 0, 0)).collect();
        let mut bad = parts.clone();
        bad[bad_at].received_offset = u64::MAX;
        let result = store.record_public_group("a", 1, bad).await;
        assert!(
            result.is_err(),
            "bad_at={bad_at} must fail, accepted={}",
            result.is_ok()
        );
        for table in [
            "events",
            "public_native_parts",
            "public_segments",
            "artifacts",
            "ui_event_index",
        ] {
            let count = table_count(&path, table)?;
            assert_eq!(
                count, 0,
                "rollback at {bad_at} removes {table} rows, count={count}"
            );
        }
        assert_eq!(
            *store.watermark().borrow(),
            0,
            "bad_at={bad_at} publishes no watermark"
        );
        let sha = super::digest(&parts[0].text);
        let object =
            crate::objects::object_path(dir.path(), &sha).map_err(|err| err.to_string())?;
        assert!(
            object.exists(),
            "bad_at={bad_at} keeps the sealed object for a later part to reuse"
        );
        if bad_at == 0 {
            for item in parts {
                store.record_public("a", 1, item).await?;
            }
            assert_eq!(store.reader()?.events("r")?.len(), 8);
            assert_eq!(
                table_count(&path, "artifacts")?,
                1,
                "the orphan object is reused"
            );
            assert_eq!(table_count(&path, "public_segments")?, 8);
        }
    }
    Ok(())
}

#[derive(Debug)]
struct HoldGroupCommit {
    job: std::sync::Mutex<&'static str>,
    ready: std::sync::atomic::AtomicBool,
    release: std::sync::atomic::AtomicBool,
}

impl crate::persistence::FaultHooks for HoldGroupCommit {
    fn before_job(&self, job: &'static str) {
        *self.job.lock().expect("job") = job;
    }
    fn before_commit(&self) -> Result<(), crate::persistence::PersistError> {
        use std::sync::atomic::Ordering::SeqCst;
        if *self.job.lock().expect("job") == "PublicGroup" && !self.ready.swap(true, SeqCst) {
            let started = std::time::Instant::now();
            while !self.release.load(SeqCst) {
                if started.elapsed() > std::time::Duration::from_secs(10) {
                    return Err(crate::persistence::PersistError::Storage(
                        "group commit hold timed out".into(),
                    ));
                }
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
        }
        Ok(())
    }
}

/// The watermark moves only after COMMIT. A caller that misses the answer replays without a second event.
#[tokio::test]
async fn test_011_05_group_watermark_unpublished_before_commit() -> R {
    use std::sync::atomic::Ordering::SeqCst;
    use std::sync::{Arc, Mutex};
    let dir = tempfile::tempdir()?;
    let path = dir.path().join(".hoh/state.db");
    let hook = Arc::new(HoldGroupCommit {
        job: Mutex::new(""),
        ready: std::sync::atomic::AtomicBool::new(false),
        release: std::sync::atomic::AtomicBool::new(false),
    });
    let store = Arc::new(Store::open(
        &path,
        Options {
            wal_probe: Some(selftest::test_probe(None)),
            faults: hook.clone(),
            ..Options::new(crate::spawn::Direct::shared())
        },
    )?);
    Connection::open(&path)?.execute_batch(
        "INSERT INTO projects(project_id,repo_path,created_at) VALUES('p','/repo','now'); \
         INSERT INTO specs VALUES('s','p',printf('%064d',1),1); \
         INSERT INTO runs(run_id,project_id,spec_id,state,mode,created_at) VALUES('r','p','s','RUNNING','AUTO','now'); \
         INSERT INTO tasks(task_id,run_id,spec_id,state,role,created_seq) VALUES('t','r','s','RUNNING','developer',1); \
         INSERT INTO attempts(attempt_id,task_id,state,role_epoch,host_epoch,config_revision) VALUES('a','t','RUNNING',1,1,1);",
    )?;
    let batch: Vec<_> = (0..8).map(|i| part(&format!("hold{i}"), 0, 0)).collect();
    let owned = store.clone();
    let submitted = batch.clone();
    let task = tokio::spawn(async move { owned.record_public_group("a", 1, submitted).await });
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        while !hook.ready.load(SeqCst) {
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    })
    .await
    .map_err(|_| "group commit did not pause")?;
    let watermark = *store.watermark().borrow();
    let conn = Connection::open(&path)?;
    conn.busy_timeout(std::time::Duration::from_secs(2))?;
    let visible: i64 = conn.query_row("SELECT count(*) FROM public_native_parts", [], |row| {
        row.get(0)
    })?;
    task.abort();
    let _ = task.await;
    hook.release.store(true, SeqCst);
    let replay = store.record_public_group("a", 1, batch).await?;
    assert_eq!(
        watermark, 0,
        "watermark must stay unchanged before COMMIT, watermark={watermark}"
    );
    assert_eq!(
        visible, 0,
        "a second connection sees no uncommitted group, visible={visible}"
    );
    assert_eq!(replay, (1..=8).map(Some).collect::<Vec<_>>());
    assert_eq!(*store.watermark().borrow(), 8);
    assert_eq!(store.reader()?.events("r")?.len(), 8);
    Ok(())
}

// DC-C5SSE-COUNT (C5SSE-R-102, R-300, R-350): the writer counts what a group writes while it writes it.

#[cfg(debug_assertions)]
fn inline_part(id: &str) -> PublicPart {
    message_part(id, "x".into())
}

#[cfg(debug_assertions)]
fn refused(result: &Result<Vec<Option<i64>>, crate::persistence::PersistError>) -> bool {
    matches!(
        result,
        Err(crate::persistence::PersistError::BatchLimit { .. })
    )
}

/// CR-028 §5.1 counts rows changed: an inline part changes four (its event, its UI index row, the UI
/// generation's advance and its native-part row).
#[cfg(debug_assertions)]
#[tokio::test]
async fn test_064_05_group_counts_every_row_change_of_inline_parts() -> R {
    let (_dir, store, path) = open_attempt()?;
    // The UI generation and the run's iteration range exist before the groups.
    store.record_public("a", 1, inline_part("first")).await?;
    let at_bound: Vec<_> = (0..125).map(|i| inline_part(&format!("in{i}"))).collect();
    let within = store.record_public_group("a", 1, at_bound).await;
    assert!(
        within.is_ok(),
        "125 inline parts change 500 rows: within the bound, refused={}",
        within.is_err()
    );
    let events = table_count(&path, "events")?;
    let over = store
        .record_public_group(
            "a",
            1,
            (0..126).map(|i| inline_part(&format!("over{i}"))).collect(),
        )
        .await;
    let after_over = table_count(&path, "events")?;
    // Reviewer A's count: 166 inline parts change 664 rows.
    let reviewers = store
        .record_public_group(
            "a",
            1,
            (0..166).map(|i| inline_part(&format!("rv{i}"))).collect(),
        )
        .await;
    let after_reviewers = table_count(&path, "events")?;
    assert!(
        refused(&over),
        "126 inline parts change 504 rows: refused, accepted={}",
        over.is_ok()
    );
    assert!(
        refused(&reviewers),
        "166 inline parts change 664 rows: refused, accepted={}",
        reviewers.is_ok()
    );
    assert_eq!(
        (after_over, after_reviewers),
        (events, events),
        "a refused group rolls back before COMMIT"
    );
    Ok(())
}

/// Parts sharing one object change seven rows each (after M4T03I-302 removed `public::body()`'s
/// redundant `ui_object_metadata` write): its occurrence and reference rows are new, and the first
/// part registers the object once (+1 row) (CR-028 §5.1).
#[cfg(debug_assertions)]
#[tokio::test]
async fn test_064_05_group_counts_every_row_change_of_shared_object_parts() -> R {
    let (_dir, store, path) = open_attempt()?;
    store.record_public("a", 1, inline_part("first")).await?;
    let body = "s".repeat(20 * 1024);
    let shared = |prefix: &str, n: usize| -> Vec<PublicPart> {
        (0..n)
            .map(|i| message_part(&format!("{prefix}{i}"), body.clone()))
            .collect()
    };
    // Pin the per-part row change in a rolled-back transaction so any future change to the
    // shared-object write count fails loudly instead of silently shifting the 500-row boundary.
    let (first_part_rows, per_part_rows) = {
        let mut conn = Connection::open(&path)?;
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        let ctx = crate::persistence::writer::Ctx::quiet();
        let tx = conn.transaction()?;
        let probe = shared("probe", 2);
        let b0 = tx.total_changes();
        super::native_in(&tx, "a", 1, &probe[0], &ctx)?;
        let b1 = tx.total_changes();
        super::native_in(&tx, "a", 1, &probe[1], &ctx)?;
        let b2 = tx.total_changes();
        tx.rollback()?;
        (b1 - b0, b2 - b1)
    };
    assert_eq!(
        per_part_rows, 7,
        "shared-object per-part row count changed from 7 to {per_part_rows} \
         (first part changed {first_part_rows} rows); recalibrate the 500-row boundary if intentional"
    );
    assert_eq!(
        first_part_rows, 8,
        "shared-object first-part row count changed from 8 (1 registration + 7 per-part) to {first_part_rows}; \
         recalibrate the 500-row boundary if intentional"
    );
    let reg_rows = first_part_rows - per_part_rows;
    let within_parts = ((500 - reg_rows) / per_part_rows) as usize; // (500 - 1) / 7 = 71 -> 498 rows
    let over_parts = (500 / per_part_rows + 1) as usize; // 500 / 7 + 1 = 72 -> 504 rows
    // Reviewer A's count: 100 parts sharing one object change 701 rows (1 registration + 100 * 7).
    let reviewers = store.record_public_group("a", 1, shared("rv", 100)).await;
    // The object's first registration (1) and 71 parts of 7 rows: 498 rows.
    let within = store
        .record_public_group("a", 1, shared("ok", within_parts))
        .await;
    let events = table_count(&path, "events")?;
    // 72 parts of 7 rows (the object is already registered): 504 rows.
    let over = store
        .record_public_group("a", 1, shared("over", over_parts))
        .await;
    let after_over = table_count(&path, "events")?;
    assert!(
        refused(&reviewers),
        "100 shared-object parts change {} rows: refused, accepted={}",
        reg_rows + 100 * per_part_rows,
        reviewers.is_ok()
    );
    assert!(
        within.is_ok(),
        "{within_parts} shared-object parts change {} rows: within the bound, refused={}",
        reg_rows + (within_parts as u64) * per_part_rows,
        within.is_err()
    );
    assert!(
        refused(&over),
        "{over_parts} shared-object parts change {} rows: refused, accepted={}",
        (over_parts as u64) * per_part_rows,
        over.is_ok()
    );
    assert_eq!(
        after_over, events,
        "a refused group rolls back before COMMIT"
    );
    Ok(())
}

/// CR-028 §5.1's 1 MiB counts the serialized bytes of every value the group writes, not only its events'
/// payloads: a native item id is written in the event's payload and again in its native-part row.
#[cfg(debug_assertions)]
#[tokio::test]
async fn test_064_05_group_bytes_count_every_value_written() -> R {
    let (_dir, store, path) = open_attempt()?;
    store.record_public("a", 1, inline_part("first")).await?;
    let wide = |prefix: &str, n: usize| -> Vec<PublicPart> {
        (0..n)
            .map(|i| {
                let mut item = inline_part(&format!("{prefix}{i}{}", "n".repeat(70 * 1024)));
                item.block_key = format!("{prefix}{i}");
                item
            })
            .collect()
    };
    let payload_bytes = || -> R<i64> {
        Ok(Connection::open(&path)?.query_row(
            "SELECT coalesce(sum(length(CAST(payload_json AS BLOB))),0) FROM events",
            [],
            |row| row.get(0),
        )?)
    };
    // Four parts write about 4 x 140 KiB: within the bound.
    let within = store.record_public_group("a", 1, wide("half", 4)).await;
    let before = payload_bytes()?;
    // Eight parts: their payloads are about 570 KiB, everything they write about 1.1 MiB.
    let over = store.record_public_group("a", 1, wide("over", 8)).await;
    let added = payload_bytes()? - before;
    assert!(
        within.is_ok(),
        "four parts are within the bound, refused={}",
        within.is_err()
    );
    assert!(
        refused(&over),
        "eight parts write more than 1 MiB of values: refused, accepted={} added_payload_bytes={added}",
        over.is_ok()
    );
    assert_eq!(added, 0, "a refused group rolls back before COMMIT");
    Ok(())
}

/// A public activity or usage part also writes its run's last-activity fact (the UI baseline's
/// `apply_change`). The meter counts that row as well, so a group holding an activity part commits as one
/// group. An uncounted row would refuse the group (`unmetered_rows`) and send every part down the single path:
/// the product DB_FULL and backpressure fixtures end with a usage part.
#[cfg(debug_assertions)]
#[tokio::test]
async fn test_064_05_group_meters_the_last_activity_fact() -> R {
    let (_dir, store, path) = open_attempt()?;
    store.record_public("a", 1, inline_part("first")).await?;
    let mut activity = message_part("act", String::new());
    activity.kind = PublicKind::Activity;
    activity.stream = "activity".into();
    activity.activity = Some("usage".into());
    let facts = table_count(&path, "ui_run_last_activity_facts")?;
    let group = store
        .record_public_group("a", 1, vec![inline_part("m1"), activity, inline_part("m2")])
        .await;
    let written = table_count(&path, "ui_run_last_activity_facts")? - facts;
    assert!(
        group.is_ok(),
        "a group holding an activity part commits as one group: {:?}",
        group.as_ref().err().map(ToString::to_string)
    );
    assert_eq!(
        written, 1,
        "the activity part wrote its run's last-activity fact"
    );
    Ok(())
}

/// The name of a `fn` (top-level or indented method) declared on `line`, if any.
#[cfg(debug_assertions)]
fn fn_decl(line: &str) -> Option<&str> {
    let trimmed = line.trim_start();
    let rest = [
        "fn ",
        "pub fn ",
        "pub(super) fn ",
        "pub(crate) fn ",
        "async fn ",
        "pub async fn ",
        "pub(super) async fn ",
        "pub(crate) async fn ",
    ]
    .iter()
    .find_map(|head| trimmed.strip_prefix(head))?;
    rest.split(['(', '<']).next()
}

/// DC-C5SSE-COUNT keeps every write of the live UI index path on the meter. A public part's event runs
/// `ui::insert_live`, which writes through the index, the reducer and the baseline facts; a direct
/// `.execute(` or `.execute_batch(` there changes rows the meter does not count, and a group that meets it
/// rolls back for an unmetered row (twice in fix round 2: the reducer's winners, then the baseline's
/// last-activity fact). Only the index's rebuild and recovery functions, which no group runs, execute
/// statements directly.
///
/// Scope & runtime backstop (C5SSE-R-402): this source guard covers top-level functions and indented method
/// bodies in `ui.rs`, `ui/reducer.rs`, and `ui/baseline.rs` for `.execute(` and `.execute_batch(`. Any
/// unmetered write in other modules on the group path (e.g. `public.rs`, `writer.rs`, `runner.rs`) is
/// caught at runtime by `public::native_group`'s `unmetered_rows > 0` check, which rolls back the group
/// before `COMMIT`.
#[cfg(debug_assertions)]
#[test]
fn test_064_05_live_index_writes_go_through_the_meter() -> R {
    let files: [(&str, &str, &[&str]); 3] = [
        (
            "ui.rs",
            include_str!("../ui.rs"),
            &[
                "recover_live_failure",
                "activate",
                "backfill",
                "begin_new_generation",
                "complete_boundaries",
            ],
        ),
        ("ui/reducer.rs", include_str!("../ui/reducer.rs"), &[]),
        ("ui/baseline.rs", include_str!("../ui/baseline.rs"), &[]),
    ];
    let mut direct = Vec::new();
    for (file, source, outside_the_path) in files {
        let product = source
            .split("#[cfg(test)]\nmod tests {")
            .next()
            .ok_or("empty source")?;
        let mut function = "";
        for line in product.lines() {
            if let Some(name) = fn_decl(line) {
                function = name;
            }
            if (line.contains(".execute(") || line.contains(".execute_batch("))
                && !outside_the_path.contains(&function)
            {
                direct.push(format!("{file}: fn {function}"));
            }
        }
    }
    assert!(
        direct.is_empty(),
        "direct writes on the live UI index path: {direct:?}"
    );
    Ok(())
}

/// LOW17-R-154: pins `native_group`'s `unmetered_rows > 0` runtime backstop. A `TEMP` trigger on the
/// test's own connection makes one group-path statement change one extra row outside the write meter;
/// `native_group` must refuse with `PersistError::BatchLimit { unmetered_rows > 0, .. }` and commit nothing.
#[cfg(debug_assertions)]
#[tokio::test]
async fn test_064_05_group_backstop_refuses_unmetered_rows() -> R {
    let (_dir, _store, path) = open_attempt()?;
    let before_parts = table_count(&path, "public_native_parts")?;
    let before_events = table_count(&path, "events")?;
    let mut conn = Connection::open(&path)?;
    conn.busy_timeout(std::time::Duration::from_secs(5))?;
    conn.execute_batch(
        "CREATE TEMP TABLE unmetered_sink(x INTEGER);
         CREATE TEMP TRIGGER unmetered_bump AFTER INSERT ON public_native_parts
         BEGIN
             INSERT INTO unmetered_sink VALUES(1);
         END;",
    )?;
    let ctx = crate::persistence::writer::Ctx::quiet();
    let result = super::native_group(&mut conn, "a", 1, &[inline_part("unmetered-0")], &ctx);
    match result {
        Err(crate::persistence::PersistError::BatchLimit { unmetered_rows, .. }) => {
            assert!(
                unmetered_rows > 0,
                "LOW17-R-154: expected unmetered_rows > 0, got {unmetered_rows}"
            );
        }
        other => {
            return Err(format!(
                "LOW17-R-154: expected BatchLimit with unmetered_rows > 0, got {other:?}"
            )
            .into());
        }
    }
    assert_eq!(
        table_count(&path, "public_native_parts")?,
        before_parts,
        "LOW17-R-154: refused group must not commit public_native_parts"
    );
    assert_eq!(
        table_count(&path, "events")?,
        before_events,
        "LOW17-R-154: refused group must not commit events"
    );
    Ok(())
}

/// Every SQL text literal of a Rust source: what `"..."` holds, escapes kept as written.
#[cfg(debug_assertions)]
fn sql_literals(source: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut chars = source.char_indices().peekable();
    while let Some((at, c)) = chars.next() {
        if c != '"' || source[..at].ends_with('\'') {
            continue;
        }
        let mut text = String::new();
        let mut escaped = false;
        for (_, c) in chars.by_ref() {
            if escaped {
                text.push(c);
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == '"' {
                break;
            } else {
                text.push(c);
            }
        }
        let head = text.trim_start().to_ascii_uppercase();
        if ["SELECT ", "INSERT ", "UPDATE ", "DELETE ", "WITH "]
            .iter()
            .any(|verb| head.starts_with(verb))
        {
            out.push(text);
        }
    }
    out
}

/// The text of `fn <name>(` in `source`, up to the end of its body (a line `}` at column 0).
#[cfg(debug_assertions)]
fn function_text<'a>(source: &'a str, name: &str) -> R<&'a str> {
    let start = source
        .find(&format!("fn {name}("))
        .ok_or_else(|| format!("no fn {name}"))?;
    let rest = &source[start..];
    let end = rest.find("\n}\n").ok_or("unterminated fn")?;
    Ok(&rest[..end])
}

/// The SQL texts a public group runs itself (public.rs before its debug-only helpers), and those of the
/// writer's event insert and of the object registration it calls. The UI index statements are registered
/// statements whose plans their own tests declare (`registered_query_plans_use_declared_identity_and_range_searches`).
#[cfg(debug_assertions)]
fn group_path_sql() -> R<Vec<String>> {
    let public = include_str!("../public.rs");
    let product = public
        .split("#[cfg(debug_assertions)]")
        .next()
        .ok_or("no public.rs")?;
    let mut texts = sql_literals(product);
    texts.extend(sql_literals(function_text(
        include_str!("../runner.rs"),
        "register",
    )?));
    texts.extend(sql_literals(function_text(
        include_str!("../writer.rs"),
        "insert",
    )?));
    // C5SSE-R-400 / LOW17-R-153: also EXPLAIN hold::stopped (called by writer::insert), sharing its exact SQL.
    // `ui::insert_live` runs registered `StmtId` statements only, whose plans are covered by
    // `query_sql::tests::registered_query_plans_use_declared_identity_and_range_searches`.
    texts.push(super::super::hold::stopped_query());
    for id in [
        crate::persistence::query_sql::StmtId::UiIndexSchemaReady,
        crate::persistence::query_sql::StmtId::GenerationCreate,
        crate::persistence::query_sql::StmtId::LiveBoundaryInvalidate,
        crate::persistence::query_sql::StmtId::LiveGenerationAdvance,
    ] {
        assert!(
            crate::persistence::query_sql::REGISTER
                .iter()
                .any(|entry| entry.id == id),
            "ui::insert_live statement {id:?} must be registered in query_sql::REGISTER"
        );
    }
    Ok(texts)
}

/// A history of `n` public messages of about 1 KiB each, written by the group path itself.
#[cfg(debug_assertions)]
fn write_history(
    conn: &mut Connection,
    ctx: &crate::persistence::writer::Ctx<'_>,
    from: usize,
    n: usize,
) -> R {
    let mut at = from;
    while at < from + n {
        let end = (at + 125).min(from + n);
        let parts: Vec<_> = (at..end)
            .map(|i| message_part(&format!("h{i:06}"), format!("{i:06} {}", "h".repeat(1000))))
            .collect();
        super::native_group(conn, "a", 1, &parts, ctx)?;
        at = end;
    }
    Ok(())
}

/// Median wall time of `runs` single-part records (the path a refused group falls back to), printed beside the
/// group's as a control.
#[cfg(debug_assertions)]
fn single_millis(
    conn: &mut Connection,
    ctx: &crate::persistence::writer::Ctx<'_>,
    label: &str,
    runs: usize,
) -> R<f64> {
    let _timing = ProductTiming::start();
    let mut times = Vec::with_capacity(runs);
    for run in 0..runs {
        let part = message_part(&format!("{label}-single{run}"), format!("single {run}"));
        let started = std::time::Instant::now();
        super::native(conn, "a", 1, &part, ctx)?;
        times.push(started.elapsed().as_secs_f64() * 1000.0);
    }
    times.sort_by(f64::total_cmp);
    Ok(times[runs / 2])
}

/// `PRAGMA wal_checkpoint(TRUNCATE)` on `conn`: (busy, log frames, checkpointed frames).
#[cfg(debug_assertions)]
fn checkpoint(conn: &Connection) -> R<(i64, i64, i64)> {
    Ok(
        conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?))
        })?,
    )
}

/// While alive, this thread's commits skip the test build's per-commit invariant oracle, which scans `events` by
/// kind (`writer::TIMING_WITHOUT_TEST_INVARIANTS`): the timings below are the product's write path.
#[cfg(debug_assertions)]
struct ProductTiming;

#[cfg(debug_assertions)]
impl ProductTiming {
    fn start() -> Self {
        super::super::writer::TIMING_WITHOUT_TEST_INVARIANTS.with(|skip| skip.set(true));
        ProductTiming
    }
}

#[cfg(debug_assertions)]
impl Drop for ProductTiming {
    fn drop(&mut self) {
        super::super::writer::TIMING_WITHOUT_TEST_INVARIANTS.with(|skip| skip.set(false));
    }
}

/// Median wall time of `runs` groups of eight new parts (seven inline, one already-sealed object).
#[cfg(debug_assertions)]
fn group_millis(
    conn: &mut Connection,
    ctx: &crate::persistence::writer::Ctx<'_>,
    label: &str,
    runs: usize,
) -> R<f64> {
    let shared = "o".repeat(20 * 1024);
    let _timing = ProductTiming::start();
    let mut times = Vec::with_capacity(runs);
    for run in 0..runs {
        let mut parts: Vec<_> = (0..7)
            .map(|i| message_part(&format!("{label}{run}-{i}"), format!("inline {run} {i}")))
            .collect();
        parts.push(message_part(
            &format!("{label}{run}-object"),
            shared.clone(),
        ));
        let started = std::time::Instant::now();
        super::native_group(conn, "a", 1, &parts, ctx)?;
        times.push(started.elapsed().as_secs_f64() * 1000.0);
    }
    times.sort_by(f64::total_cmp);
    Ok(times[runs / 2])
}

/// C5SSE-R-300 / R-350: a group's statements read no aggregate of the history (no SCAN of any table in
/// their plans on a 50 000-event store) and the group's cost does not grow with the history.
#[cfg(debug_assertions)]
#[tokio::test]
async fn test_064_05_group_cost_does_not_grow_with_the_history() -> R {
    let (_dir, _store, path) = open_attempt()?;
    // The test's own connection, off the store's writer: the history is built fast (no fsync) and the
    // timing below is the statements', not the disk's.
    let mut conn = Connection::open(&path)?;
    conn.busy_timeout(std::time::Duration::from_secs(5))?;
    conn.pragma_update(None, "synchronous", "OFF")?;
    let ctx = crate::persistence::writer::Ctx::quiet();
    write_history(&mut conn, &ctx, 0, 100)?;
    // Seal the shared object once, so the timed groups write rows only.
    super::native_group(
        &mut conn,
        "a",
        1,
        &[message_part("seal", "o".repeat(20 * 1024))],
        &ctx,
    )?;
    // Both timings start from a checkpointed WAL: what is timed is the group's statements, not a WAL the test's
    // synchronous=OFF history left behind (`wal` prints SQLite's busy, log and checkpointed frame counts).
    let wal_small = checkpoint(&conn)?;
    let small = group_millis(&mut conn, &ctx, "small", 9)?;
    let single_small = single_millis(&mut conn, &ctx, "small", 9)?;
    write_history(&mut conn, &ctx, 100, 50_000)?;
    let events: i64 = conn.query_row("SELECT count(*) FROM events", [], |row| row.get(0))?;
    let wal_large = checkpoint(&conn)?;
    let large = group_millis(&mut conn, &ctx, "large", 9)?;
    let single_large = single_millis(&mut conn, &ctx, "large", 9)?;
    let mut scans = Vec::new();
    for sql in group_path_sql()? {
        let mut plan = conn.prepare(&format!("EXPLAIN QUERY PLAN {sql}"))?;
        // The plan of a statement with parameters needs them bound; NULL leaves the plan as it is.
        let nulls = vec![rusqlite::types::Null; plan.parameter_count()];
        let details: Vec<String> = plan
            .query_map(rusqlite::params_from_iter(nulls), |row| {
                row.get::<_, String>(3)
            })?
            .collect::<Result<_, _>>()?;
        for detail in details {
            // SQLite labels a min/max loop over an unindexed table `SEARCH <alias>` with no ` USING `
            // (LOW17-R-150), so flag both unindexed `SCAN ` and bare `SEARCH ` lines.
            let unindexed_scan = detail.starts_with("SCAN ") && detail != "SCAN CONSTANT ROW";
            let unindexed_search = detail.starts_with("SEARCH ") && !detail.contains(" USING ");
            if unindexed_scan || unindexed_search {
                scans.push(format!(
                    "{detail} in {}",
                    sql.split_whitespace().collect::<Vec<_>>().join(" ")
                ));
            }
        }
    }
    println!(
        "GROUP_COST events={events} small_ms={small:.3} large_ms={large:.3} single_small_ms={single_small:.3} single_large_ms={single_large:.3} wal_small={wal_small:?} wal_large={wal_large:?}"
    );
    assert!(events >= 50_000, "the history has {events} events");
    assert!(
        scans.is_empty(),
        "a group's statements scan a table on a {events}-event store: {scans:#?}"
    );
    assert!(
        large <= small * 3.0 + 2.0,
        "a group's cost grows with the history: small_ms={small:.3} large_ms={large:.3} events={events}"
    );
    Ok(())
}

/// The rebase onto S2-b' (DC-C5SSE-COUNT): a held final answer's body-less registration (CR-054 section 3.6) on the
/// group path is metered whole, so a group holding one commits as one group (no `unmetered_rows` refusal) and stores
/// the registration once.
#[cfg(debug_assertions)]
#[tokio::test]
async fn test_064_05_group_meters_a_held_answers_registration() -> R {
    let (_dir, store, path) = open_attempt()?;
    store.record_public("a", 1, inline_part("first")).await?;
    let before = table_count(&path, "public_native_parts")?;
    let group = store
        .record_public_group(
            "a",
            1,
            vec![
                inline_part("m1"),
                registration("held", 7),
                inline_part("m2"),
            ],
        )
        .await;
    let written = table_count(&path, "public_native_parts")? - before;
    assert!(
        group.is_ok(),
        "a group holding a registration commits as one group: {:?}",
        group.as_ref().err().map(ToString::to_string)
    );
    assert_eq!(
        written, 3,
        "the registration and both messages are stored once"
    );
    Ok(())
}

/// The process-end gap event the attempt's end commits through `runner_finished` (the product's path to
/// `public::ended`) for an end gap whose `unrecorded_upper_bound` is `upper_bound`.
async fn committed_end_gap(upper_bound: Option<&str>) -> R<serde_json::Value> {
    use crate::persistence::{Ending, Observed};
    use crate::public_output::PublicEndGap;
    let dir = tempfile::tempdir()?;
    let path = dir.path().join(".hoh/state.db");
    let store = Store::open(
        &path,
        Options {
            wal_probe: Some(selftest::test_probe(None)),
            ..Options::new(crate::spawn::Direct::shared())
        },
    )?;
    Connection::open(&path)?.execute_batch(SESSION_WORLD)?;
    let now = crate::time::parse_rfc3339("2026-11-07T00:00:00Z").ok_or("time")?;
    let (attempt, epoch) = running_in_session(&store, now).await?;
    let mut message = part("m1", 0, 0);
    message.text = "hello\n".into();
    store.record_public(&attempt, epoch, message).await?;
    assert!(
        store
            .runner_finished(
                &attempt,
                Ending {
                    success: false,
                    detail: "FAILED".into(),
                    class: crate::retry::FailureClass::Transient { retry_after: None },
                    at: now + std::time::Duration::from_secs(1),
                    draw: 0,
                    observed: Observed {
                        public_end_gap: Some(PublicEndGap {
                            reason: "public_storage_interrupted_at_process_end".into(),
                            first_dropped_offset: Some(6),
                            unrecorded_parts: 8,
                            dropped_bytes: 32,
                            unrecorded_upper_bound: upper_bound.map(str::to_owned),
                            ..PublicEndGap::default()
                        }),
                        ..Observed::default()
                    },
                    unknown_effect: false,
                },
            )
            .await?
    );
    let raw: String = Connection::open(&path)?.query_row(
        "SELECT payload_json FROM events WHERE kind='public.gap' AND json_extract(payload_json,'$.reason')='public_storage_interrupted_at_process_end'",
        [],
        |r| r.get(0),
    )?;
    Ok(serde_json::from_str(&raw)?)
}

/// C5SSE-R-450 (DC-C5SSE-END): when the end-of-stream reconciliation is not exact, the process-end gap EVENT the
/// attempt's end commits says why its `unrecorded_parts` is only an upper bound (review B3's probe p1, through
/// `runner_finished`); an exact reconciliation leaves the event as it was, with no such field.
#[tokio::test]
async fn test_064_05_the_committed_end_gap_states_its_upper_bound() -> R {
    for why in [
        "reconciliation_deadline_passed",
        "reconciliation_failed: DB_BUSY: writer queue full",
        "reconciliation_unavailable",
    ] {
        let end = committed_end_gap(Some(why)).await?;
        assert_eq!(end["unrecorded_parts"], 8, "{end}");
        assert_eq!(
            end["unrecorded_upper_bound"], why,
            "the committed process-end gap states why its unrecorded count is an upper bound: {end}"
        );
    }
    let exact = committed_end_gap(None).await?;
    assert_eq!(exact["unrecorded_parts"], 8, "{exact}");
    assert!(
        exact.get("unrecorded_upper_bound").is_none(),
        "an exact count's event is unchanged: {exact}"
    );
    Ok(())
}

/// DC-C5SSE-COUNT counts, for each row a write statement changed, the bytes of every value bound to it
/// (C5SSE-R-403): one statement that changes three rows with one 4-byte value is 3 rows and 12 bytes.
#[test]
fn test_064_05_meter_counts_bound_bytes_once_per_changed_row() -> R {
    use crate::persistence::writer;
    let conn = Connection::open_in_memory()?;
    conn.execute_batch("CREATE TABLE t(v TEXT)")?;
    let meter = writer::Meter::start();
    let changed = writer::write_sql(
        &conn,
        "INSERT INTO t(v) SELECT ?1 FROM (SELECT 1 UNION ALL SELECT 2 UNION ALL SELECT 3)",
        rusqlite::params!["abcd"],
    )?;
    let written = meter.written();
    drop(meter);
    assert_eq!(changed, 3, "the statement changed three rows");
    assert_eq!(
        (written.rows, written.bytes),
        (3, 12),
        "three rows, each with the 4 bytes bound to the statement"
    );
    Ok(())
}

/// FLAKE-25: empty tool boundaries are facts too. A failed end commit retains all facts for retry; a wrong
/// epoch is not written and must not be subtracted from the end gap's count.
#[tokio::test]
async fn test_011_05_flake25_empty_facts_survive_rollback_and_fence_epochs() -> R {
    use crate::persistence::{Ending, Observed};
    use crate::public_output::PublicEndGap;
    use std::sync::{Arc, atomic::Ordering};
    for stale in [false, true] {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join(".hoh/state.db");
        let faults = Arc::new(FailCommits::default());
        let store = Store::open(
            &path,
            Options {
                wal_probe: Some(selftest::test_probe(None)),
                faults: faults.clone(),
                ..Options::new(crate::spawn::Direct::shared())
            },
        )?;
        Connection::open(&path)?.execute_batch(SESSION_WORLD)?;
        let now = crate::time::parse_rfc3339("2026-11-07T00:00:00Z").ok_or("time")?;
        let (attempt, epoch) = running_in_session(&store, now).await?;
        let mut start = part("tool/start", 0, 0);
        start.kind = PublicKind::ToolStart;
        start.text.clear();
        start.name = Some("empty-tool".into());
        let mut end = start.clone();
        end.native_item_id = "tool/end".into();
        end.kind = PublicKind::ToolEnd;
        end.complete = true;
        let mut gap = start.clone();
        gap.native_item_id = "gap/unfinished".into();
        gap.kind = PublicKind::Gap;
        gap.activity = Some("native_stream_unfinished".into());
        let mut diagnostic = start.clone();
        diagnostic.kind = PublicKind::Diagnostic;
        diagnostic.native_item_id = "diagnostic/notice".into();
        diagnostic.activity = Some("final_answer_display_unrecognised".into());
        diagnostic.text = "Generated diagnostic, not native body".into();
        let diagnostic_bytes = diagnostic.text.len() as u64;
        let mut native_error = diagnostic.clone();
        native_error.native_item_id = "error/body".into();
        native_error.activity = Some("error".into());
        assert!(
            !native_error.is_end_fact(),
            "native error text is still a body"
        );
        store.keep_unwritten_public(&attempt, epoch, vec![start, end, gap, diagnostic]);
        if stale {
            store.keep_unwritten_public(&attempt, epoch + 1, vec![registration("stale", 5)]);
        }
        let ending = || Ending {
            success: false,
            detail: "PROTOCOL_INCOMPLETE".into(),
            class: crate::retry::FailureClass::Decision,
            at: now + std::time::Duration::from_secs(1),
            draw: 0,
            observed: Observed {
                public_end_gap: Some(PublicEndGap {
                    reason: "public_storage_interrupted_at_process_end".into(),
                    unrecorded_parts: 4 + u64::from(stale),
                    dropped_bytes: diagnostic_bytes,
                    unrecorded_upper_bound: Some("reconciliation_deadline_passed".into()),
                    ..Default::default()
                }),
                ..Default::default()
            },
            unknown_effect: false,
        };
        faults.0.store(true, Ordering::SeqCst);
        assert!(store.runner_finished(&attempt, ending()).await.is_err());
        assert_eq!(
            store.unwritten_public(&attempt).len(),
            4 + usize::from(stale),
            "rollback keeps the facts"
        );
        let conn = Connection::open(&path)?;
        let state: String = conn.query_row(
            "SELECT state FROM attempts WHERE attempt_id=?1",
            [&attempt],
            |r| r.get(0),
        )?;
        assert_eq!(state, "RUNNING");
        let before: i64 = conn.query_row(
            "SELECT count(*) FROM public_native_parts WHERE attempt_id=?1",
            [&attempt],
            |r| r.get(0),
        )?;
        assert_eq!(before, 0, "no part of the failed transaction is visible");
        faults.0.store(false, Ordering::SeqCst);
        assert!(store.runner_finished(&attempt, ending()).await?);
        assert!(store.unwritten_public(&attempt).is_empty());
        let after: i64 = conn.query_row(
            "SELECT count(*) FROM public_native_parts WHERE attempt_id=?1",
            [&attempt],
            |r| r.get(0),
        )?;
        assert_eq!(
            after, 4,
            "the valid empty facts, never the stale registration"
        );
        let raw: String = conn.query_row("SELECT payload_json FROM events WHERE kind='public.gap' AND json_extract(payload_json,'$.reason')='public_storage_interrupted_at_process_end'", [], |r| r.get(0))?;
        let recorded: serde_json::Value = serde_json::from_str(&raw)?;
        assert_eq!(
            recorded["dropped_bytes"], 0,
            "generated diagnostic text was written"
        );
        assert_eq!(
            recorded["unrecorded_parts"],
            u64::from(stale),
            "a refused epoch is not counted as written"
        );
        assert_eq!(
            recorded["unrecorded_upper_bound"],
            if stale {
                serde_json::json!("reconciliation_deadline_passed")
            } else {
                serde_json::Value::Null
            }
        );
    }
    Ok(())
}

/// A later keep may evict an entry while the end transaction runs. Counting uses its read snapshot, and
/// committing removes only what that transaction read, never the newly kept facts.
#[test]
fn test_011_05_flake25_end_snapshot_is_not_changed_by_later_keeps() {
    let kept = super::super::writer::Unwritten::default();
    let first = registration("first", 1);
    kept.keep("a", 1, vec![first.clone()]);
    assert_eq!(kept.read("a"), vec![(1, first.clone())]);
    let later: Vec<_> = (0..super::super::writer::UNWRITTEN_MAX)
        .map(|i| registration(&format!("later-{i}"), i as u64))
        .collect();
    kept.keep("b", 1, later.clone());
    assert!(kept.of("a").is_empty(), "the old kept entry was evicted");
    assert_eq!(kept.read_snapshot("a"), vec![(1, first)]);
    kept.committed();
    assert!(kept.read_snapshot("a").is_empty());
    assert_eq!(
        kept.of("b").into_iter().map(|(_, p)| p).collect::<Vec<_>>(),
        later
    );
}

/// R-100 / review A probe R1: a retained empty completion cannot make an unwritten block complete.
/// Exercise the persistence entry point too, including a generated, nonempty completion notice.
#[tokio::test]
async fn test_011_05_flake25_fix1_end_never_completes_a_block_ahead_of_its_body() -> R {
    use crate::persistence::{Ending, Observed};
    use crate::public_output::PublicEndGap;
    for (kind, notice) in [
        (PublicKind::Message, false),
        (PublicKind::ToolEnd, false),
        (PublicKind::Message, true),
    ] {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join(".hoh/state.db");
        let store = Store::open(
            &path,
            Options {
                wal_probe: Some(selftest::test_probe(None)),
                ..Options::new(crate::spawn::Direct::shared())
            },
        )?;
        Connection::open(&path)?.execute_batch(SESSION_WORLD)?;
        let now = crate::time::parse_rfc3339("2026-11-07T00:00:00Z").ok_or("time")?;
        let (attempt, epoch) = running_in_session(&store, now).await?;
        let mut body = part("message/delta", 0, 0);
        body.block_key = "message".into();
        body.text = "answer line\n".into();
        let mut marker = body.clone();
        marker.native_item_id = "message/end".into();
        marker.text = if notice {
            "Answer blocked".into()
        } else {
            String::new()
        };
        marker.activity = notice.then(|| "final_answer_blocked".into());
        marker.kind = kind;
        marker.first_offset = body.text.len() as u64;
        marker.complete = true;
        let bytes = (body.text.len() + marker.text.len()) as u64;
        assert!(!body.is_end_fact() && marker.is_end_fact());
        store.keep_unwritten_public(&attempt, epoch, vec![body, marker]);
        assert!(
            store
                .runner_finished(
                    &attempt,
                    Ending {
                        success: false,
                        detail: "PROTOCOL_INCOMPLETE".into(),
                        class: crate::retry::FailureClass::Decision,
                        at: now + std::time::Duration::from_secs(1),
                        draw: 0,
                        observed: Observed {
                            public_end_gap: Some(PublicEndGap {
                                reason: "public_storage_interrupted_at_process_end".into(),
                                unrecorded_parts: 2,
                                dropped_bytes: bytes,
                                ..Default::default()
                            }),
                            ..Default::default()
                        },
                        unknown_effect: false,
                    }
                )
                .await?
        );
        let conn = Connection::open(&path)?;
        let block = crate::ids::child_id(&attempt, "public/claude/message");
        let (parts, complete, gaps, bytes_stored): (i64, i64, i64, i64) = conn.query_row(
            "SELECT count(*), coalesce(sum(json_extract(e.payload_json,'$.complete')=1),0), coalesce(sum(json_extract(e.payload_json,'$.reason') IS NOT NULL),0), coalesce(sum(length(json_extract(e.payload_json,'$.text'))),0) FROM public_native_parts p JOIN events e ON e.seq=p.created_seq WHERE p.attempt_id=?1 AND p.block_id=?2",
            rusqlite::params![attempt, block], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?)))?;
        assert_eq!(
            (parts, complete, gaps, bytes_stored),
            (0, 0, 0, 0),
            "FLAKE25-R-100: block parts={parts} complete_parts={complete} block_gaps={gaps} stored_text_bytes={bytes_stored}; kind={kind:?}, notice={notice}"
        );
        let raw: String = conn.query_row("SELECT payload_json FROM events WHERE kind='public.gap' AND json_extract(payload_json,'$.reason')='public_storage_interrupted_at_process_end'", [], |r| r.get(0))?;
        let gap: serde_json::Value = serde_json::from_str(&raw)?;
        assert_eq!(
            gap["unrecorded_parts"], 2,
            "the body AND marker remain unrecorded"
        );
        assert_eq!(gap["dropped_bytes"], bytes);
    }
    Ok(())
}

/// M4T03I-302: `public::body()` must not repeat `INSERT OR REPLACE INTO ui_object_metadata` with
/// `datetime('now')` after `runner::register` already wrote the RFC3339 `validated_at` timestamp.
#[cfg(debug_assertions)]
#[tokio::test]
async fn test_011_05_m4t03i_302_public_body_keeps_register_metadata_timestamp() -> R {
    let (_dir, store, path) = open_attempt()?;
    let big = message_part("m4t03i-302", "x".repeat(65 * 1024));
    store.record_public("a", 1, big).await?;
    let conn = Connection::open(&path)?;
    let validated_at: String = conn.query_row(
        "SELECT validated_at FROM ui_object_metadata LIMIT 1",
        [],
        |r| r.get(0),
    )?;
    assert!(
        validated_at.contains('T') && validated_at.ends_with('Z'),
        "M4T03I-302: validated_at should come from runner::register (RFC3339), got {validated_at:?}"
    );
    Ok(())
}

/// C5SSE-R-501: a group whose parts are all already stored skips `writer::commit` (kills mutant rv-m7).
#[cfg(debug_assertions)]
#[tokio::test]
async fn test_064_05_c5sse_r501_all_stored_group_skips_writer_commit() -> R {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("state.sqlite");
    let faults = std::sync::Arc::new(FailCommits::default());
    let store = Store::open(
        &path,
        Options {
            wal_probe: Some(selftest::test_probe(None)),
            faults: faults.clone(),
            ..Options::new(crate::spawn::Direct::shared())
        },
    )?;
    store.debug_seed_public_attempt(&path).await?;
    let p1 = inline_part("r501-a");
    let p2 = inline_part("r501-b");
    let first = store
        .record_public_group("a", 1, vec![p1.clone(), p2.clone()])
        .await?;
    assert_eq!(first.len(), 2);
    faults.0.store(true, std::sync::atomic::Ordering::SeqCst);
    let replay = store.record_public_group("a", 1, vec![p1, p2]).await?;
    assert_eq!(
        replay, first,
        "C5SSE-R-501: replaying an all-stored group must skip writer::commit and return the stored seqs"
    );
    Ok(())
}

/// FLAKE25-R-102: `public::ended()` must only subtract facts that (1) are still in `unwritten` (not evicted),
/// (2) match the attempt's epoch, and (3) actually landed in `public_native_parts` (kills rm5/rm6/rm7).
#[cfg(debug_assertions)]
#[tokio::test]
async fn test_011_05_flake25_r102_ended_count_guards() -> R {
    let (_dir, _store, path) = open_attempt()?;
    let mut conn = Connection::open(&path)?;
    conn.busy_timeout(std::time::Duration::from_secs(5))?;
    let unwritten = super::super::writer::Unwritten::default();
    // Case 1: same-epoch landed + same-epoch unlanded (in unwritten snapshot, NOT in public_native_parts).
    let landed = registration("landed", 1);
    let unlanded = registration("unlanded", 2);
    let wrong_epoch = registration("wrong-epoch", 3);
    assert!(landed.is_end_fact() && unlanded.is_end_fact() && wrong_epoch.is_end_fact());

    let mut ctx = crate::persistence::writer::Ctx::quiet();
    ctx.unwritten = Some(&unwritten);
    // Commit `landed` and `wrong_epoch` into `public_native_parts` (both exist in DB).
    super::native(&mut conn, "a", 1, &landed, &ctx)?;
    super::native(&mut conn, "a", 1, &wrong_epoch, &ctx)?;
    // Case 1: same-epoch landed + same-epoch unlanded (in unwritten snapshot, NOT in public_native_parts).
    unwritten.keep("a", 1, vec![landed.clone(), unlanded.clone()]);
    let _ = unwritten.read("a");
    let end = crate::public_output::PublicEndGap {
        reason: "public_storage_interrupted_at_process_end".into(),
        unrecorded_parts: 2,
        dropped_bytes: (landed.text.len() + unlanded.text.len()) as u64,
        ..Default::default()
    };
    let tx = conn.transaction()?;
    let ev = super::ended(&tx, "a", &end, &ctx)?.ok_or("missing gap for unlanded fact")?;
    tx.rollback()?;
    // Only `landed` (epoch 1, exists in DB) should be subtracted: 2 - 1 = 1 unrecorded.
    assert_eq!(
        ev.payload["unrecorded_parts"], 1,
        "FLAKE25-R-102: unlanded same-epoch fact must stay unrecorded: {}",
        ev.payload
    );
    assert_eq!(
        ev.payload["dropped_bytes"],
        unlanded.text.len() as u64,
        "FLAKE25-R-102: only landed same-epoch bytes are subtracted: {}",
        ev.payload
    );

    // Case 2: wrong-epoch landed fact (exists in DB, but unwritten epoch != attempt epoch).
    let unwritten_wrong = super::super::writer::Unwritten::default();
    unwritten_wrong.keep("a", 2, vec![wrong_epoch.clone()]);
    let _ = unwritten_wrong.read("a");
    let mut ctx_wrong = crate::persistence::writer::Ctx::quiet();
    ctx_wrong.unwritten = Some(&unwritten_wrong);
    let end_wrong = crate::public_output::PublicEndGap {
        reason: "public_storage_interrupted_at_process_end".into(),
        unrecorded_parts: 1,
        dropped_bytes: wrong_epoch.text.len() as u64,
        ..Default::default()
    };
    let tx = conn.transaction()?;
    let ev_wrong = super::ended(&tx, "a", &end_wrong, &ctx_wrong)?
        .ok_or("missing gap for wrong-epoch fact")?;
    tx.rollback()?;
    assert_eq!(
        ev_wrong.payload["unrecorded_parts"], 1,
        "FLAKE25-R-102: wrong-epoch landed fact must stay unrecorded: {}",
        ev_wrong.payload
    );

    // Case 3: eviction AFTER read("a") (snapshot captured) and BEFORE ended().
    // `public::ended()` must read from `read_snapshot("a")` (which still holds `landed` -> 1 unrecorded),
    // not `of("a")` (which was evicted -> 2 unrecorded, killing rm5).
    let unwritten_ev = super::super::writer::Unwritten::default();
    unwritten_ev.keep("a", 1, vec![landed.clone(), unlanded.clone()]);
    let _ = unwritten_ev.read("a");
    let evict: Vec<_> = (0..super::super::writer::UNWRITTEN_MAX)
        .map(|i| registration(&format!("evict-{i}"), i as u64))
        .collect();
    unwritten_ev.keep("other", 1, evict);
    let mut ctx_ev = crate::persistence::writer::Ctx::quiet();
    ctx_ev.unwritten = Some(&unwritten_ev);
    let tx = conn.transaction()?;
    let ev_evicted =
        super::ended(&tx, "a", &end, &ctx_ev)?.ok_or("missing gap after snapshot eviction")?;
    tx.rollback()?;
    assert_eq!(
        ev_evicted.payload["unrecorded_parts"], 1,
        "FLAKE25-R-102: facts captured in read_snapshot before eviction must still be subtracted: {}",
        ev_evicted.payload
    );
    Ok(())
}

/// REQ-011 TSA-R-101: the writer reply itself must identify the actual row.
#[tokio::test]
async fn test_011_05_writer_returns_the_fresh_row_in_the_reply() -> R {
    use crate::public_output::NativeHit;
    let (_dir, store, _path) = open_attempt()?;
    let first = part("first", 0, 0);
    let reply = store
        .writer
        .record_public("a".into(), 1, first.clone())
        .await?;
    let rows = store
        .committed_public_parts("a", vec![(first.native_stream, first.native_item_id, 0)])
        .await?;
    assert_eq!(rows.len(), 1);
    assert_eq!(reply, NativeHit::Fresh(rows[0].row.clone()));
    Ok(())
}

/// A read-only replay returns Prior for every occurrence, in request order.
#[tokio::test]
async fn test_011_05_writer_returns_prior_rows_when_the_group_stores_nothing() -> R {
    use crate::public_output::NativeHit;
    let (_dir, store, path) = open_attempt()?;
    let a = part("a", 0, 0);
    let b = part("b", 0, 0);
    let first = store.record_public("a", 1, &a).await?;
    let second = store.record_public("a", 1, &b).await?;
    let reply = store
        .writer
        .record_public_group("a".into(), 1, vec![b, a])
        .await?;
    assert_eq!(table_count(&path, "public_native_parts")?, 2);
    assert_eq!(
        reply,
        [
            NativeHit::Prior(second.row().clone()),
            NativeHit::Prior(first.row().clone()),
        ]
    );
    Ok(())
}

/// Neither a prior hit nor a tentative fresh hit escapes a rolled-back group.
#[tokio::test]
async fn test_011_05_batch_limit_returns_no_hits_or_partial_writes() -> R {
    use crate::{persistence::PersistError, public_output::NativeHit};
    let (_dir, store, path) = open_attempt()?;
    let old = part("prior", 0, 0);
    let prior = store.record_public("a", 1, &old).await?;
    let mut batch = vec![old];
    batch.extend((0..501).map(|n| {
        let mut p = part(&format!("new-{n}"), 0, 0);
        p.text = "x".into();
        p
    }));
    let result = store
        .record_public_group("a", 1, batch.iter().collect())
        .await;
    assert!(matches!(result, Err(PersistError::BatchLimit { .. })));
    assert_eq!(table_count(&path, "public_native_parts")?, 1);
    assert_eq!(table_count(&path, "events")?, 1);
    let replay = store
        .record_public_group("a", 1, vec![&batch[0], &batch[1]])
        .await?;
    assert_eq!(replay[0], NativeHit::Prior(prior.row().clone()));
    assert!(matches!(replay[1], NativeHit::Fresh(_)));
    Ok(())
}

/// DC-T05-TSA-COVER C1.1: a gap is visible to the next insert even before this group commits.
/// A replay of that gap is an ordinary Prior hit, in either position.
#[tokio::test]
async fn test_011_05_writer_checks_gap_in_the_transaction_instead_of_rejecting_prior() -> R {
    use crate::public_output::NativeHit;

    let mut errors = Vec::new();
    for order in ["fresh-first", "prior-first", "prior-last", "single"] {
        let (_dir, store, path) = open_attempt()?;
        let mut gap = part("block", 0, 1);
        gap.text.clear();
        gap.kind = PublicKind::Gap;
        gap.stream = "stderr".into();
        let mut end = part("block", 4, 2);
        end.text.clear();
        end.complete = true;
        if order != "fresh-first" {
            store.record_public("a", 1, &gap).await?;
        }
        let result = match order {
            "single" => store.record_public("a", 1, &end).await.map(|h| vec![h]),
            "prior-last" => store.record_public_group("a", 1, vec![&end, &gap]).await,
            _ => store.record_public_group("a", 1, vec![&gap, &end]).await,
        };
        let hits = match result {
            Ok(hits) => hits,
            Err(err) => {
                errors.push(format!("{order}: {err}"));
                continue;
            }
        };
        let at = usize::from(matches!(order, "fresh-first" | "prior-first"));
        assert!(matches!(hits[at], NativeHit::Fresh(_)));
        if order != "single" {
            assert_eq!(
                matches!(hits[1 - at], NativeHit::Prior(_)),
                order != "fresh-first"
            );
        }
        let complete: bool = Connection::open(&path)?.query_row(
            "SELECT json_extract(payload_json,'$.complete') FROM events WHERE seq=?1",
            [hits[at].row().seq],
            |row| row.get(0),
        )?;
        assert_eq!(hits[at].row().complete, complete, "writer reply {order}");
        eprintln!("{order}: complete={complete}");
        if complete {
            errors.push(format!("{order}: stored complete=true"));
        }
        let replay = store.record_public("a", 1, &end).await?;
        assert_eq!(replay, NativeHit::Prior(hits[at].row().clone()));
        assert_eq!(table_count(&path, "public_native_parts")?, 2);
        if order == "single" {
            let conn = Connection::open(&path)?;
            let mut plan = conn.prepare(&format!("EXPLAIN QUERY PLAN {}", super::BLOCK_HAS_GAP))?;
            let details = plan
                .query_map(["r", "public.gap", &hits[at].row().block_id], |r| {
                    r.get::<_, String>(3)
                })?
                .collect::<Result<Vec<_>, _>>()?;
            eprintln!("gap lookup: {details:?}");
            assert!(
                details
                    .iter()
                    .any(|line| line.contains("SEARCH events USING INDEX events_run_kind")),
                "{details:?}"
            );
        }
    }
    assert!(errors.is_empty(), "{errors:?}");
    Ok(())
}

/// S2BP-R-305: `public::withheld` must load ended blocks in one pass rather than scanning
/// `public_native_parts` once per withheld registration inside the attempt-end write transaction,
/// while preserving identical gap semantics (already-complete, already-gapped, duplicate
/// registration on the same block, unended, and idempotent re-run).
#[cfg(debug_assertions)]
#[test]
fn test_011_05_s2bp_r305_withheld_reads_ended_blocks_once() -> R {
    let (_dir, _store, path) = open_attempt()?;
    let mut conn = Connection::open(&path)?;
    conn.busy_timeout(std::time::Duration::from_secs(5))?;
    let ctx = crate::persistence::writer::Ctx::quiet();

    // Seed 20 blocks (21 withheld registrations, with m07 registered twice under distinct offsets):
    // - m00..m03: completed with a complete public.message (no withheld gap)
    // - m04..m06: already have a public.gap (no second gap)
    // - m07: two withheld registrations for the same block_id (exactly 1 withheld gap)
    // - m08..m19: 12 unended registrations (1 withheld gap each -> 13 new withheld gaps total)
    for i in 0..20usize {
        let id = format!("m{i:02}");
        super::native(&mut conn, "a", 1, &registration(&id, i as u64), &ctx)?;
    }
    super::native(&mut conn, "a", 1, &registration("m07", 70), &ctx)?;
    for i in 0..4usize {
        let id = format!("m{i:02}");
        let mut msg = part(&format!("complete-{id}"), 0, 0);
        msg.native_stream = "codex-app-server".into();
        msg.block_key = format!("message/{id}");
        msg.complete = true;
        msg.text = format!("final answer {id}");
        super::native(&mut conn, "a", 1, &msg, &ctx)?;
    }
    for i in 4..7usize {
        let id = format!("m{i:02}");
        let mut g = part(&format!("prior-gap-{id}"), 0, 0);
        g.native_stream = "codex-app-server".into();
        g.block_key = format!("message/{id}");
        g.kind = PublicKind::Gap;
        g.speaker = None;
        g.text = String::new();
        g.activity = Some("prior_gap".into());
        super::native(&mut conn, "a", 1, &g, &ctx)?;
    }

    let trace_key = format!("s2bp-r305-{}", std::process::id());
    let sink = super::super::get_run_trace::install(&mut conn)?;
    let guard = super::super::get_run_trace::observe(&trace_key);
    {
        let recording = sink.record(0, &trace_key);
        let tx = conn.transaction()?;
        super::withheld(&tx, "a", &ctx)?;
        tx.commit()?;
        drop(recording);
    }
    let traces = guard.take();
    assert_eq!(traces.len(), 1, "expected one recorded trace");
    let selects: Vec<&String> = traces[0]
        .statements
        .iter()
        .filter(|sql| {
            let upper = sql.trim_start().to_ascii_uppercase();
            upper.starts_with("SELECT ") && sql.contains("public_native_parts")
        })
        .collect();
    assert!(
        selects.len() <= 2,
        "S2BP-R-305: withheld scanned public_native_parts {} times for 21 registrations (expected <= 2): {selects:?}",
        selects.len()
    );

    let withheld_gaps = |c: &Connection, id: &str| -> rusqlite::Result<i64> {
        let block_id = PublicPart::block_id("a", "codex-app-server", &format!("message/{id}"));
        c.query_row(
            "SELECT count(*) FROM events WHERE kind='public.gap' \
             AND json_extract(payload_json,'$.reason')=?1 \
             AND json_extract(payload_json,'$.block_id')=?2",
            rusqlite::params![crate::public_output::WITHHELD, block_id],
            |r| r.get(0),
        )
    };
    for i in 0..7usize {
        let id = format!("m{i:02}");
        assert_eq!(
            withheld_gaps(&conn, &id)?,
            0,
            "{id}: already ended block must get 0 withheld gaps"
        );
    }
    for i in 7..20usize {
        let id = format!("m{i:02}");
        assert_eq!(
            withheld_gaps(&conn, &id)?,
            1,
            "{id}: unended block must get exactly 1 withheld gap"
        );
    }
    // Idempotent second call emits no duplicate gap.
    {
        let tx = conn.transaction()?;
        super::withheld(&tx, "a", &ctx)?;
        tx.commit()?;
    }
    for i in 7..20usize {
        let id = format!("m{i:02}");
        assert_eq!(withheld_gaps(&conn, &id)?, 1, "{id}: idempotent re-run");
    }
    Ok(())
}

/// LOW17-R-153: `group_path_sql` must EXPLAIN the exact `hold::stopped` statement (`AND EXISTS(...)`)
/// rather than a hand-copied inverted `hold::not_held` (`AND NOT EXISTS(...)`).
#[cfg(debug_assertions)]
#[test]
fn test_064_05_low17_r153_group_path_sql_matches_hold_stopped() -> R {
    let texts = group_path_sql()?;
    let hold_queries: Vec<&String> = texts
        .iter()
        .filter(|sql| sql.starts_with("SELECT state FROM main.runs WHERE run_id = ?1 AND "))
        .collect();
    assert_eq!(
        hold_queries.len(),
        1,
        "expected one hold::stopped statement in group_path_sql: {hold_queries:?}"
    );
    assert!(
        hold_queries[0].starts_with("SELECT state FROM main.runs WHERE run_id = ?1 AND EXISTS("),
        "LOW17-R-153: group_path_sql must EXPLAIN hold::stopped (AND EXISTS), got: {}",
        hold_queries[0]
    );
    assert_eq!(
        hold_queries[0],
        &super::super::hold::stopped_query(),
        "LOW17-R-153: group_path_sql must share hold::stopped_query()"
    );
    Ok(())
}

/// PK3A-R-103: an attempt's end reads the events of the blocks it has a registration on, not the attempt's whole
/// history. Counted, not timed: the statement the end ran (its text from the connection's own trace) does the same
/// work (`QueryStats::vm_steps`) when the events of every other block are gone.
#[cfg(debug_assertions)]
#[test]
fn test_011_05_pk3a_r103_the_end_reads_only_the_registered_blocks_events() -> R {
    use crate::persistence::pages::QueryStats;
    use std::collections::BTreeSet;
    let (_dir, _store, path) = open_attempt()?;
    let mut conn = Connection::open(&path)?;
    conn.busy_timeout(std::time::Duration::from_secs(5))?;
    let ctx = crate::persistence::writer::Ctx::quiet();
    write_history(&mut conn, &ctx, 0, 100)?;
    for (id, offset) in [("open", 1), ("whole", 2), ("open", 3)] {
        super::native(&mut conn, "a", 1, &registration(id, offset), &ctx)?;
    }
    let mut whole = part("whole-answer", 0, 0);
    whole.native_stream = "codex-app-server".into();
    whole.block_key = "message/whole".into();
    whole.complete = true;
    whole.text = "final answer".into();
    super::native(&mut conn, "a", 1, &whole, &ctx)?;

    let key = format!("pk3a-r103-{}", std::process::id());
    let sink = super::super::get_run_trace::install(&mut conn)?;
    let guard = super::super::get_run_trace::observe(&key);
    {
        let recording = sink.record(0, &key);
        let tx = conn.transaction()?;
        super::withheld(&tx, "a", &ctx)?;
        tx.rollback()?;
        drop(recording);
    }
    let sql = guard
        .take()
        .into_iter()
        .flat_map(|trace| trace.statements)
        .find(|sql| sql.starts_with("SELECT p.block_id FROM public_native_parts p JOIN events e "))
        .ok_or("withheld ran no scan of the ended blocks")?;
    let read = |conn: &Connection| -> R<(BTreeSet<String>, QueryStats)> {
        let mut stats = QueryStats::default();
        let mut statement = conn.prepare(&sql)?;
        let ended = statement
            .query_map(["a"], |row| row.get(0))?
            .collect::<Result<_, _>>()?;
        stats.record_stmt(&statement);
        Ok((ended, stats))
    };
    // A temporary `events` stands before the table for the same text: first every event, then the registered blocks'.
    conn.execute_batch(
        "CREATE TEMP TABLE events(seq INTEGER PRIMARY KEY,payload_json TEXT NOT NULL); \
         INSERT INTO temp.events SELECT seq,payload_json FROM main.events;",
    )?;
    let (ended, all) = read(&conn)?;
    let others = conn.execute(
        "DELETE FROM temp.events WHERE seq NOT IN (SELECT p.created_seq FROM public_native_parts p WHERE p.block_id IN \
         (SELECT r.block_id FROM public_native_parts r WHERE substr(r.native_item_id,1,9)='withheld/'))",
        [],
    )?;
    assert!(others >= 100, "the history's events go: {others}");
    let (alone, registered) = read(&conn)?;
    let block = PublicPart::block_id("a", "codex-app-server", "message/whole");
    assert!(ended.contains(&block), "the published block has ended");
    assert_eq!(ended, alone, "the registered blocks decide the result");
    assert_eq!(
        all.vm_steps, registered.vm_steps,
        "PK3A-R-103: the end also reads the events of blocks without a registration: {all:?} against {registered:?}"
    );
    Ok(())
}

/// S2BP-R-305, PK3A-R-103: on random registries `withheld` writes, in order, exactly the gaps main's query per
/// registration asked for (its text below): duplicate registrations, blocks completed or gapped before or after their
/// registration, texts that look like a fact, echoes, and a repeated end.
#[cfg(debug_assertions)]
#[test]
fn test_011_05_pk3a_r103_the_end_writes_the_gaps_of_a_query_per_registration() -> R {
    type Gaps = Vec<(String, String)>;
    const PER_REGISTRATION: &str = "SELECT EXISTS(SELECT 1 FROM public_native_parts p JOIN events e ON e.seq=p.created_seq \
         WHERE p.attempt_id=?1 AND p.block_id=?2 AND (json_extract(e.payload_json,'$.reason') IS NOT NULL \
         OR json_extract(e.payload_json,'$.complete')=1))";
    let (_dir, _store, path) = open_attempt()?;
    let mut conn = Connection::open(&path)?;
    conn.busy_timeout(std::time::Duration::from_secs(5))?;
    conn.pragma_update(None, "synchronous", "OFF")?;
    let ctx = crate::persistence::writer::Ctx::quiet();
    let mut seed = 0x9E37_79B9_7F4A_7C15_u64;
    let mut next = move |n: u64| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed % n
    };
    let (mut gaps, mut ended, mut duplicates) = (0, 0, 0);
    for trial in 0..60 {
        let attempt = format!("x{trial}");
        conn.execute(
            "INSERT INTO tasks(task_id,run_id,spec_id,state,role,created_seq) VALUES(?1,'r','s','RUNNING','developer',2)",
            [&attempt],
        )?;
        conn.execute(
            "INSERT INTO attempts(attempt_id,task_id,state,role_epoch,host_epoch,config_revision) VALUES(?1,?1,'RUNNING',1,1,1)",
            [&attempt],
        )?;
        let blocks = 1 + next(8);
        for op in 0..5 + next(30) {
            let id = format!("m{}", next(blocks));
            let mut fact = part(&format!("fact-{op}"), 0, 0);
            fact.text = "{\"reason\":\"x\",\"complete\":true}".into();
            match next(7) {
                0..=2 => fact = registration(&id, op),
                3 => fact.complete = true,
                4 => {
                    fact.kind = PublicKind::Gap;
                    fact.speaker = None;
                    fact.text = String::new();
                    fact.activity = Some("prior_gap".into());
                }
                5 => fact.input_id = Some(format!("input-{op}")),
                _ => {}
            }
            fact.native_stream =
                ["codex-app-server", "codex-exec"][usize::from(next(4) == 0)].into();
            fact.block_key = format!("message/{id}");
            super::native(&mut conn, &attempt, 1, &fact, &ctx)?;
        }
        let registered: Gaps = conn
            .prepare(
                "SELECT block_id,native_item_id FROM public_native_parts WHERE attempt_id=?1 \
                 AND substr(native_item_id,1,9)='withheld/' ORDER BY created_seq",
            )?
            .query_map([&attempt], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<Result<_, _>>()?;
        let mut expected: Gaps = Vec::new();
        for (block, native) in registered {
            let over: bool = conn.query_row(PER_REGISTRATION, [&attempt, &block], |r| r.get(0))?;
            if over {
                ended += 1;
            } else if expected.iter().any(|(gapped, _)| *gapped == block) {
                duplicates += 1;
            } else {
                expected.push((block, format!("{native}/gap")));
            }
        }
        let before: i64 = conn.query_row("SELECT max(seq) FROM events", [], |r| r.get(0))?;
        let tx = conn.transaction()?;
        super::withheld(&tx, &attempt, &ctx)?;
        super::withheld(&tx, &attempt, &ctx)?;
        tx.commit()?;
        let written: Gaps = conn
            .prepare(
                "SELECT block_id,native_item_id FROM public_native_parts WHERE created_seq>?1 ORDER BY created_seq",
            )?
            .query_map([before], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<Result<_, _>>()?;
        assert_eq!(written, expected, "trial {trial}");
        gaps += written.len();
    }
    println!(
        "PK3A-R-103 gaps={gaps} registrations_on_ended_blocks={ended} duplicates={duplicates}"
    );
    assert!(
        gaps > 50 && ended > 50 && duplicates > 20,
        "the registries cover each case: gaps={gaps} ended={ended} duplicates={duplicates}"
    );
    Ok(())
}

/// LOW17-R-155 / FLAKE25-R-101: the lost part is an empty activity retained by the drain.
/// The writer can decide how much was really lost only after the attempt's terminal transition.
async fn gaps_after_repair(end: crate::public_output::PublicEndGap) -> R<Vec<serde_json::Value>> {
    use crate::persistence::{Ending, Observed};
    let (_dir, store, _path) = open_attempt()?;
    let now = crate::time::parse_rfc3339("2026-12-07T00:00:01Z").ok_or("time")?;
    let mut fact = part("activity", 0, 0);
    fact.kind = PublicKind::Activity;
    fact.text.clear();
    fact.received_offset = 37;
    fact.activity = Some("auto_retry_end".into());
    store.keep_unwritten_public("a", 1, vec![fact]);
    assert!(
        store
            .runner_finished(
                "a",
                Ending {
                    success: false,
                    detail: "PROTOCOL_INCOMPLETE".into(),
                    class: crate::retry::FailureClass::Decision,
                    at: now,
                    draw: 0,
                    observed: Observed {
                        public_end_gap: Some(end),
                        ..Default::default()
                    },
                    unknown_effect: false,
                }
            )
            .await?
    );
    let events = store.reader()?.events("r")?;
    let activity = events
        .iter()
        .filter(|(kind, p)| {
            kind == "public.activity"
                && p["native_item_id"] == "activity"
                && p["received_offset"] == 37
        })
        .count();
    assert_eq!(activity, 1, "the previously missing fact was repaired");
    let gaps: Vec<_> = events
        .into_iter()
        .filter_map(|(kind, p)| (kind == "public.gap").then_some(p))
        .collect();
    assert_eq!(gaps[0]["block_id"], "a/public/interrupted");
    assert_eq!(gaps[0]["reason"], "FAILED");
    assert_eq!(gaps[0]["current"], false);
    assert_eq!(gaps[0]["complete"], false);
    for gap in &gaps[1..] {
        assert_eq!(gap["block_id"], "a/public/end");
    }
    Ok(gaps)
}

fn lost_fact() -> crate::public_output::PublicEndGap {
    crate::public_output::PublicEndGap {
        reason: "public_output_lost".into(),
        first_dropped_offset: Some(37),
        unrecorded_parts: 1,
        ..Default::default()
    }
}

#[tokio::test]
async fn test_011_05_fully_repaired_output_omits_only_the_end_gap() -> R {
    let gaps = gaps_after_repair(lost_fact()).await?;
    assert_eq!(
        gaps.len(),
        1,
        "nothing lost after repair, only the interrupted gap should remain: {gaps:?}"
    );
    Ok(())
}

#[tokio::test]
async fn test_011_05_repair_keeps_each_residual_loss_eviction_and_drain_failure() -> R {
    use crate::public_output::PublicEndGap;
    for end in [
        PublicEndGap {
            unrecorded_parts: 2,
            ..lost_fact()
        },
        PublicEndGap {
            dropped_parts: 1,
            ..lost_fact()
        },
        PublicEndGap {
            dropped_bytes: 4,
            ..lost_fact()
        },
        PublicEndGap {
            frames_after_close: 1,
            ..lost_fact()
        },
        PublicEndGap {
            facts_evicted: 1,
            ..lost_fact()
        },
        PublicEndGap {
            reason: "public_drain_lost".into(),
            ..lost_fact()
        },
        PublicEndGap {
            reason: "public_storage_interrupted_at_process_end".into(),
            ..lost_fact()
        },
    ] {
        let gaps = gaps_after_repair(end.clone()).await?;
        assert_eq!(gaps.len(), 2, "{end:?}");
        let gap = &gaps[1];
        assert_eq!(gap["reason"], end.reason);
        assert_eq!(gap["first_dropped_offset"], 37);
        assert_eq!(gap["unrecorded_parts"], end.unrecorded_parts - 1);
        assert_eq!(gap["dropped_parts"], end.dropped_parts);
        assert_eq!(gap["dropped_bytes"], end.dropped_bytes);
        assert_eq!(gap["frames_after_close"], end.frames_after_close);
        assert_eq!(
            gap.get("facts_evicted").and_then(serde_json::Value::as_u64),
            (end.facts_evicted > 0).then_some(end.facts_evicted)
        );
        assert_eq!(gap["current"], false);
        assert_eq!(gap["complete"], false);
    }
    Ok(())
}
