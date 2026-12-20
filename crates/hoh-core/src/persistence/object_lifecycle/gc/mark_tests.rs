//! IDLERSS-01 (DC-IDLERSS I2): the compact mark names exactly the references, objects and diagnostics the mark named
//! before it was compacted, so a collection deletes the same objects.
//!
//! The expected side is `reference.rs`, the resolver at 1a42e3648 with only the GCDIAG-01 diagnostic index added.
//! The first test pins both versions. This test-only resolver keeps its own sets of Strings and its
//! own table walk and shares with the code under test only what this change does not touch (object paths, the event
//! kinds, sha256). What it would let go is computed here from the rows and files, not by the collection's discovery.
use super::*;
use crate::kinds::ProducedEventKind as Kind;
use crate::persistence::{ArtifactRow, Commit, Intent, NewEvent, NoFaults, Options, selftest};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;
/// `ui_object_references`: (owner kind, owner id, object) and the artifact it names.
type Table = BTreeMap<(String, String, String), Option<String>>;

/// `git show 1a42e3648:crates/hoh-core/src/persistence/object_lifecycle/roots.rs | sha256sum`.
const REFERENCE_SHA256: &str = "ae527fe96f20ace692d4d90cb17fee96c91a5e6b6aa00d1e7a44d5cc10394f8d";

/// Every owner kind the resolver knows: the owner tables, then the events.
const OWNERS: [&str; 30] = [
    "active_attempt",
    "attempt_replay",
    "candidate",
    "effect",
    "evidence",
    "handoff",
    "independent_report",
    "prompt_history",
    "public_block",
    "raw_session",
    "release",
    "attempt.artifacts",
    "bridge.rejected",
    "candidate.frozen",
    "candidate_ready",
    "context.packed",
    "evidence.recorded",
    "handoff.delivered",
    "public.message",
    "public.tool_completed",
    "report.native_sessions",
    "report.rejected",
    "resource.drift",
    "resource.pinned",
    "run.baseline_process",
    "run.baseline_process_ended",
    "run.baseline_tests",
    "spec_review.reported",
    "task_result.rejected",
    "team.binding_blocked",
];

#[test]
fn idlerss_01_the_reference_resolver_is_the_one_before_the_change() {
    let source = include_str!("reference.rs");
    assert_eq!(
        crate::context::sha256_hex(source.as_bytes()),
        "e9fa8648ba124f7556ce1eb0e407665408190811266aebca40dd89830b62bb95"
    );
    // Undo exactly the three GCDIAG-01 edits and still require the original resolver byte for byte.
    let original = source
        .replace("    seen_diagnostics: HashSet<String>,\n", "")
        .replace(
            r#"        let line = format!("object root {kind}/{id}: {why}");
        self.closure.seen_diagnostics.insert(line.clone());
        self.closure.diagnostics.push(line);"#,
            r#"        self.closure
            .diagnostics
            .push(format!("object root {kind}/{id}: {why}"));"#,
        )
        .replace(
            "if self.seen_diagnostics.insert(diagnostic.clone()) {",
            "if !self.diagnostics.contains(&diagnostic) {",
        );
    assert_eq!(
        crate::context::sha256_hex(original.as_bytes()),
        REFERENCE_SHA256
    );
}

fn store(root: &Path) -> R<Store> {
    Ok(Store::open(
        &root.join(".hoh/state.db"),
        Options {
            wal_probe: Some(selftest::test_probe(None)),
            ..Options::new(crate::spawn::Direct::shared())
        },
    )?)
}

/// The reference resolver's own two passes: the mark, then what the sweep adds to it.
struct Reference {
    closure: reference::Closure,
    paths: reference::ArtifactPaths,
    watermark: i64,
}
impl Reference {
    fn mark(conn: &Connection, root: &Path) -> R<Self> {
        let mut paths = reference::ArtifactPaths::default();
        paths.refresh(conn)?;
        Ok(Self {
            closure: reference::resolve_after(conn, root, 0, None, &paths)?,
            paths,
            watermark: watermark(conn)?,
        })
    }
    fn refresh(&mut self, conn: &Connection, root: &Path) -> R {
        self.paths.refresh(conn)?;
        let changed =
            reference::resolve_after(conn, root, self.watermark, Some(&self.closure), &self.paths)?;
        self.closure.extend(changed);
        Ok(())
    }
    /// The registered objects still in the managed tree that no root names: none when a root is in doubt.
    fn lets_go(&self, conn: &Connection, root: &Path) -> R<BTreeSet<String>> {
        if !self.closure.diagnostics.is_empty() {
            return Ok(BTreeSet::new());
        }
        let rows = conn
            .prepare("SELECT sha256,path,bytes FROM artifacts")?
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, i64>(2)?,
                ))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows
            .into_iter()
            .filter(|(sha, path, bytes)| {
                *path == objects::relative_path(sha)
                    && std::fs::metadata(root.join(path)).is_ok_and(|m| m.len() as i64 == *bytes)
                    && !self.closure.hashes.contains(sha)
            })
            .map(|(sha, _, _)| sha)
            .collect())
    }
    /// The index rows its references make: for one object named through several registrations, the last by id.
    fn table(&self) -> Table {
        let mut table = Table::new();
        for (kind, id, sha, artifact) in &self.closure.refs {
            let row = table
                .entry((kind.clone(), id.clone(), sha.clone()))
                .or_default();
            if artifact.is_some() {
                row.clone_from(artifact);
            }
        }
        table
    }
}

fn watermark(conn: &Connection) -> R<i64> {
    Ok(conn.query_row("SELECT coalesce(max(seq),0) FROM events", [], |r| r.get(0))?)
}

fn table(conn: &Connection) -> R<Table> {
    Ok(conn
        .prepare("SELECT owner_kind,owner_id,object_sha256,artifact_id FROM ui_object_references")?
        .query_map([], |r| Ok(((r.get(0)?, r.get(1)?, r.get(2)?), r.get(3)?)))?
        .collect::<Result<_, _>>()?)
}

/// The compact mark of the store now, through the collection's own entry.
fn marked(store: &Store, root: &Path) -> R<Mark> {
    Ok(mark(
        store.reader()?,
        root,
        Duration::ZERO,
        SystemTime::now(),
        &NoFaults,
    )?)
}

fn candidates(entries: &[Entry]) -> BTreeSet<String> {
    entries.iter().filter_map(|e| e.sha.clone()).collect()
}

/// The differences of two large sets, a few of each side.
fn assert_same<T: Ord + std::fmt::Debug>(new: &BTreeSet<T>, old: &BTreeSet<T>, what: &str) {
    let missing = old.difference(new).take(5).collect::<Vec<_>>();
    let added = new.difference(old).take(5).collect::<Vec<_>>();
    assert!(
        missing.is_empty() && added.is_empty(),
        "{what}: {} now, {} before; missing {missing:?}, added {added:?}",
        new.len(),
        old.len()
    );
}

/// The compact closure against the reference's: each reference, each object kept, each diagnostic in its order.
fn assert_closure(conn: &Connection, new: &roots::Closure, old: &reference::Closure) -> R {
    assert_same(&new.facts(conn)?, &old.refs, "references");
    assert_same(
        &new.kept(),
        &old.hashes.iter().cloned().collect(),
        "objects kept",
    );
    assert_eq!(new.diagnostics, old.diagnostics);
    Ok(())
}

/// An object file registered at its own path and at `aliases`, the aliases first.
async fn put(store: &Store, root: &Path, body: &str, aliases: &[&str]) -> R<String> {
    let sha = objects::put_checked(root, body.as_bytes(), 0, None).map_err(|e| e.to_string())?;
    let own = objects::relative_path(&sha);
    register(store, body, &sha, aliases.iter().copied().chain([&*own])).await?;
    Ok(sha.to_string())
}
async fn register<'a>(
    store: &Store,
    body: &str,
    sha: &str,
    paths: impl Iterator<Item = &'a str>,
) -> R {
    store
        .debug_register_artifacts(
            paths
                .map(|path| ArtifactRow {
                    path: path.into(),
                    text_kind: None,
                    sha256: sha.to_owned().into(),
                    bytes: body.len() as u64,
                    mime: "text/plain".into(),
                    kind: "fixture".into(),
                    name: "mark".into(),
                })
                .collect(),
        )
        .await?;
    Ok(())
}
async fn record(store: &Store, events: Vec<(&str, Kind, Value)>) -> R {
    store
        .commit(Commit {
            events: events
                .into_iter()
                .map(|(id, kind, payload)| NewEvent {
                    intent: Intent::Progress,
                    project_id: "p".into(),
                    run_id: None,
                    event_id: id.into(),
                    kind,
                    payload,
                })
                .collect(),
            ..Commit::default()
        })
        .await?;
    Ok(())
}
fn file_ref(sha: &str, path: &str) -> Value {
    json!({"sha256":sha,"path":path})
}
/// `sha` with the hex digit at `at` changed: another object, one digit away.
fn twin(sha: &str, at: usize) -> String {
    let other = if sha.as_bytes()[at] == b'0' { "1" } else { "0" };
    format!("{}{other}{}", &sha[..at], &sha[at + 1..])
}

/// Objects of the synthetic store no root names at the mark.
struct Loose {
    orphan: String,
    named_after_mark: String,
    logged_after_mark: String,
}

/// A store with every owner table, every event that names objects and every kind of registered path.
async fn every_root(root: &Path) -> R<(Store, Loose)> {
    let store = store(root)?;
    let outside = Connection::open(root.join(".hoh/state.db"))?;
    outside.execute_batch(
        "INSERT INTO projects(project_id,repo_path,created_at) VALUES('p','/repo','now');
         INSERT INTO specs(spec_id,project_id,sha256,revision) VALUES('gc-spec','p',printf('%064d',0),1);
         INSERT INTO runs(run_id,project_id,spec_id,state,mode,created_at) VALUES('gc-run','p','gc-spec','RUNNING','AUTO','now');
         INSERT INTO tasks(task_id,run_id,spec_id,state,role,created_seq) VALUES('gc-task','gc-run','gc-spec','RUNNING','developer',0);
         INSERT INTO sessions(session_id,agent,role,agent_version,capabilities_json) VALUES('gc-session','codex','reviewer','fixture','{}');
         INSERT INTO attempts(attempt_id,task_id,session_id,state,role_epoch,host_epoch,config_revision) VALUES('gc-attempt','gc-task','gc-session','RUNNING',1,1,0);
         INSERT INTO attempts(attempt_id,task_id,state,role_epoch,host_epoch,config_revision) VALUES('gc-ended','gc-task','SETTLED',1,1,0);",
    )?;
    store.debug_seed_object_roots().await?;
    // No root names these. One digit away from the first, in its first, middle and last byte, are objects roots do name.
    let orphan = put(&store, root, "no root names this", &[]).await?;
    let near = [0, 31, 62, 63].map(|at| twin(&orphan, at));
    let named_after_mark = put(&store, root, "named after the mark", &[]).await?;
    let logged_after_mark = put(&store, root, "logged after the mark", &[".hoh/late.log"]).await?;
    // One object registered at three paths, the last by id registered before its own path.
    let aliased = put(
        &store,
        root,
        "registered three times",
        &[".hoh/z.log", ".hoh/a.log"],
    )
    .await?;
    // Two objects registered at one path.
    let first = put(&store, root, "the first at one path", &[".hoh/one.log"]).await?;
    let second = put(&store, root, "the second at one path", &[".hoh/one.log"]).await?;
    // A managed path nothing registered, and an ended attempt's log.
    let loose = objects::relative_path(&"d".repeat(64));
    let ended = put(&store, root, "an ended attempt's log", &[]).await?;
    outside.execute(
        "UPDATE attempts SET raw_log_path=?1 WHERE attempt_id='gc-ended'",
        [objects::relative_path(&ended)],
    )?;
    let own = objects::relative_path(&aliased);
    record(
        &store,
        vec![
            (
                "near",
                Kind::AttemptArtifacts,
                json!({"items":near.iter().map(|sha|file_ref(sha,"elsewhere")).collect::<Vec<_>>(),"failed":[{"sha256":near[0]}]}),
            ),
            (
                "aliased",
                Kind::AttemptArtifacts,
                json!({"items":[file_ref(&aliased,&own),file_ref(&aliased,".hoh/z.log"),file_ref(&aliased,".hoh/a.log")]}),
            ),
            (
                "one path",
                Kind::RunBaselineTests,
                json!({"commands":[{"log":".hoh/one.log"},{"log":loose},{"log":".hoh/not-registered.log"}]}),
            ),
            ("aliased path", Kind::RunBaselineProcess, json!({"log":".hoh/a.log"})),
            (
                "rejected",
                Kind::TaskResultRejected,
                json!({"task_result_json":json!({"evidence":[file_ref(&first,".hoh/one.log")]}).to_string()}),
            ),
        ],
    )
    .await?;
    assert_ne!(first, second);
    Ok((
        store,
        Loose {
            orphan,
            named_after_mark,
            logged_after_mark,
        },
    ))
}

#[tokio::test]
async fn idlerss_01_mark_equals_the_reference_on_every_owner_and_path() -> R {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let (store, loose) = every_root(root).await?;
    let reader = store.reader()?;
    let old = Reference::mark(&reader.conn, root)?;
    assert_eq!(old.closure.diagnostics, Vec::<String>::new());
    let owners = old.closure.refs.iter().map(|r| r.0.as_str()).collect();
    assert_same(
        &owners,
        &OWNERS.into(),
        "owner kinds of the synthetic store",
    );
    let new = marked(&store, root)?;
    assert_closure(&reader.conn, &new.closure, &old.closure)?;
    let goes = old.lets_go(&reader.conn, root)?;
    for sha in [
        &loose.orphan,
        &loose.named_after_mark,
        &loose.logged_after_mark,
    ] {
        assert!(goes.contains(sha), "{sha} is loose at the mark");
    }
    assert_same(
        &candidates(&new.files.candidates),
        &goes,
        "objects to delete",
    );
    Ok(())
}

// Roots committed between the mark and the sweep: an object named again, a path registered before the mark that is
// looked up for the first time, and an object and path registered since.
#[tokio::test]
async fn idlerss_01_sweep_deletes_what_the_reference_lets_go() -> R {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let (store, loose) = every_root(root).await?;
    let reader = store.reader()?;
    let mut old = Reference::mark(&reader.conn, root)?;
    let scan = store.object_gc_scan(root, Duration::ZERO).await?;
    assert_same(
        &candidates(&scan.candidates),
        &old.lets_go(&reader.conn, root)?,
        "objects to delete at the mark",
    );
    let since = put(&store, root, "registered since", &[".hoh/since.log"]).await?;
    let report = json!({"schema_version":"1.0","findings":[{"evidence":[file_ref(&since,".hoh/since.log")]}]});
    let report = put(&store, root, &report.to_string(), &[]).await?;
    record(
        &store,
        vec![
            (
                "named",
                Kind::AttemptArtifacts,
                json!({"items":[file_ref(&loose.named_after_mark,&objects::relative_path(&loose.named_after_mark))]}),
            ),
            (
                "logged",
                Kind::BridgeRejected,
                json!({"evidence":".hoh/late.log","sha256":loose.logged_after_mark}),
            ),
            (
                "logged by path only",
                Kind::RunBaselineProcessEnded,
                json!({"log":".hoh/late.log"}),
            ),
            (
                "since",
                Kind::RunBaselineTests,
                json!({"commands":[{"log":".hoh/since.log"}]}),
            ),
            (
                "report",
                Kind::ReportRejected,
                json!({"report":file_ref(&report,&objects::relative_path(&report))}),
            ),
        ],
    )
    .await?;
    old.refresh(&reader.conn, root)?;
    let goes = old.lets_go(&reader.conn, root)?;
    let swept = store.object_gc_sweep(scan).await?;
    assert_eq!(swept.diagnostics, old.closure.diagnostics);
    assert_same(
        &swept.collected.into_iter().collect(),
        &goes,
        "objects deleted",
    );
    assert!(goes.contains(&loose.orphan));
    assert!(!goes.contains(&loose.named_after_mark) && !goes.contains(&loose.logged_after_mark));
    assert_eq!(table(&reader.conn)?, old.table());
    Ok(())
}

// Roots the resolver cannot read keep every object: the same diagnostics, in the same order.
#[tokio::test]
async fn idlerss_01_unreadable_roots_are_diagnosed_as_before() -> R {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let (store, _) = every_root(root).await?;
    let gone = put(&store, root, "no manifest at all", &[]).await?;
    let upper = "A".repeat(64);
    register(&store, "x", &upper, [".hoh/upper.log"].into_iter()).await?;
    record(
        &store,
        vec![
            (
                "upper path",
                Kind::RunBaselineTests,
                json!({"commands":[{"log":".hoh/upper.log"},{}]}),
            ),
            (
                "upper digest",
                Kind::AttemptArtifacts,
                json!({"items":[file_ref(&upper,"x"),{"sha256":1}]}),
            ),
            (
                "short digest",
                Kind::ResourcePinned,
                json!({"bundle_sha256":"abc"}),
            ),
            ("no log", Kind::RunBaselineProcess, json!({})),
            (
                "not a manifest",
                Kind::ReportRejected,
                json!({"report":file_ref(&gone,&objects::relative_path(&gone))}),
            ),
        ],
    )
    .await?;
    Connection::open(root.join(".hoh/state.db"))?.execute(
        "INSERT INTO candidates(candidate_id,run_id,git_commit,git_tree,spec_sha256,environment_sha256,test_plan_sha256,source_path,state,created_at) \
         VALUES('unread','gc-run',printf('%040d',0),printf('%040d',0),printf('%064d',0),printf('%064d',0),printf('%064d',0),'nowhere.json','STALE','now')",
        [],
    )?;
    let reader = store.reader()?;
    let mut old = Reference::mark(&reader.conn, root)?;
    assert!(
        old.closure.diagnostics.len() >= 7,
        "{:?}",
        old.closure.diagnostics
    );
    let new = marked(&store, root)?;
    assert_closure(&reader.conn, &new.closure, &old.closure)?;
    assert_eq!(candidates(&new.files.candidates), BTreeSet::new());
    let scan = store.object_gc_scan(root, Duration::ZERO).await?;
    old.refresh(&reader.conn, root)?;
    let swept = store.object_gc_sweep(scan).await?;
    assert_eq!(swept.collected, Vec::<String>::new());
    assert_eq!(swept.diagnostics, old.closure.diagnostics);
    assert_eq!(table(&reader.conn)?, old.table());
    Ok(())
}

// LOW9-R-104: two individually legal reports arrive after the scan. Only the second names a
// deletion candidate. At the byte boundary resolve it now; one byte over, defer the whole sweep.
#[tokio::test]
async fn late_reports_share_one_byte_budget_and_overflow_defers_until_a_fresh_mark() -> R {
    const HALF: usize = 8 * 1024 * 1024;
    for extra in [0, 1] {
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        let store = store(root)?;
        let conn = Connection::open(root.join(".hoh/state.db"))?;
        conn.execute(
            "INSERT INTO projects(project_id,repo_path,created_at) VALUES('p','/repo','now')",
            [],
        )?;
        let named = put(&store, root, "late evidence", &[]).await?;
        let loose = put(&store, root, "unrelated orphan", &[]).await?;
        let scan = store.object_gc_scan(root, Duration::ZERO).await?;
        assert_eq!(
            candidates(&scan.candidates),
            BTreeSet::from([named.clone(), loose.clone()])
        );

        let evidence = file_ref(&named, &objects::relative_path(&named));
        let mut events = Vec::new();
        for (id, findings, size) in [
            ("first", json!([]), HALF),
            ("last", json!([{"evidence":[evidence]}]), HALF + extra),
        ] {
            let mut body = json!({"schema_version":"1.0","findings":findings}).to_string();
            body.extend(std::iter::repeat_n(' ', size - body.len()));
            let sha = put(&store, root, &body, &[]).await?;
            events.push((
                id,
                Kind::ReportRejected,
                json!({"report":file_ref(&sha,&objects::relative_path(&sha))}),
            ));
        }
        record(&store, events).await?;
        let mut swept = store.object_gc_sweep(scan).await?;
        let key = ("report.rejected".into(), "last".into(), named.clone());
        if extra == 1 {
            assert!(swept.collected.is_empty(), "over budget: {swept:?}");
            assert!(
                swept.diagnostics.iter().any(
                    |line| line.contains("report.rejected/last") && line.contains("fresh scan")
                ),
                "{swept:?}"
            );
            assert!(
                !table(&conn)?.contains_key(&key),
                "overflow document was parsed"
            );
            assert!(objects::object_path(root, &loose)?.exists());
            swept = store.collect_objects(root, Duration::ZERO).await?;
        }
        assert!(swept.diagnostics.is_empty(), "{swept:?}");
        assert_eq!(swept.collected, [loose]);
        assert!(table(&conn)?.contains_key(&key));
        assert_eq!(
            std::fs::read(objects::object_path(root, &named)?)?,
            b"late evidence"
        );
    }
    Ok(())
}

// FLAKE-98: force the long replay to land between mark and sweep. Only time the sweep, whose writer
// transaction refreshes the mark with every event committed since its snapshot.
#[tokio::test]
async fn gcdiag_01_sweep_refreshes_200000_unknown_events_within_ten_seconds() -> R {
    const EVENTS: usize = 200_000;
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let store = store(root)?;
    let mut conn = Connection::open(root.join(".hoh/state.db"))?;
    conn.execute(
        "INSERT INTO projects(project_id,repo_path,created_at) VALUES('p','/repo','now')",
        [],
    )?;
    let scan = store.object_gc_scan(root, Duration::ZERO).await?;
    let tx = conn.transaction()?;
    tx.execute(
        "WITH RECURSIVE fill(i) AS (VALUES(0) UNION ALL SELECT i+1 FROM fill WHERE i+1<?1)
         INSERT INTO events(project_id,event_id,kind,payload_json,created_at)
         SELECT 'p','fill-'||i,'test.fill','{}','now' FROM fill ORDER BY i",
        [i64::try_from(EVENTS)?],
    )?;
    tx.commit()?;

    let started = std::time::Instant::now();
    let report = store.object_gc_sweep(scan).await?;
    let elapsed = started.elapsed();
    assert_eq!(report.diagnostics.len(), EVENTS);
    for (i, line) in report.diagnostics.iter().enumerate() {
        assert_eq!(
            line,
            &format!("object root test.fill/fill-{i}: missing event resolver")
        );
    }
    assert!(
        elapsed <= Duration::from_secs(10),
        "sweep refresh of {EVENTS} unknown events took {elapsed:?}, limit 10 s"
    );
    Ok(())
}

// IDLERSS-R-100: a path the walk never looked up may protect any object, and the closure cannot name which. Its
// diagnostic alone keeps them: no object is offered, deleted or dropped from the index, not even one no root names.
#[tokio::test]
async fn idlerss_r100_a_path_not_looked_up_stops_the_collection() -> R {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let (store, _) = every_root(root).await?;
    let reader = store.reader()?;
    // The paths are looked up before two roots are there: a row of an owner table and an event. Each names its object
    // by a path other than the object's own, and by nothing else.
    let mut paths = roots::ArtifactPaths::default();
    paths.refresh(&reader.conn, 0)?;
    let (row_path, event_path) = (".hoh/unseen-row.log", ".hoh/unseen-event.log");
    let row = put(&store, root, "named by a row's path", &[row_path]).await?;
    let event = put(&store, root, "named by an event's path", &[event_path]).await?;
    Connection::open(root.join(".hoh/state.db"))?.execute(
        "INSERT INTO attempts(attempt_id,task_id,state,role_epoch,host_epoch,config_revision,raw_log_path) \
         VALUES('unseen-row','gc-task','RUNNING',1,1,0,?1)",
        [row_path],
    )?;
    let ended = json!({"log":event_path});
    record(
        &store,
        vec![("unseen-event", Kind::RunBaselineProcessEnded, ended)],
    )
    .await?;
    // A collection that looks every path up keeps both objects for these roots, and lets go what no root names.
    let whole = store.collect_objects(root, Duration::ZERO).await?;
    assert_eq!(whole.diagnostics, Vec::<String>::new());
    let before = table(&reader.conn)?;
    for (kind, id, sha) in [
        ("active_attempt", "unseen-row", &row),
        ("run.baseline_process_ended", "unseen-event", &event),
    ] {
        let reference = (kind.into(), id.into(), sha.clone());
        assert!(before.contains_key(&reference), "{reference:?}");
    }
    let orphan = put(&store, root, "no root names this either", &[]).await?;
    assert_eq!(
        candidates(&marked(&store, root)?.files.candidates),
        BTreeSet::from([orphan.clone()])
    );

    let project = same_project(&reader.conn, root)?;
    let closure = roots::resolve(&reader.conn, &project, &paths)?;
    let unseen = [
        format!("object root active_attempt/unseen-row: path {row_path} was not looked up"),
        format!(
            "object root run.baseline_process_ended/unseen-event: path {event_path} was not looked up"
        ),
    ];
    assert_eq!(closure.diagnostics, unseen);
    let (grace, now) = (Duration::ZERO, SystemTime::now());
    let files = discover(&reader.conn, &project, &closure, grace, now, &NoFaults)?;
    assert_eq!(candidates(&files.candidates), BTreeSet::new());
    let mark = Mark {
        closure,
        watermark: watermark(&reader.conn)?,
        files,
        paths,
    };
    let scan = store.writer.object_gc_scan(project, grace, mark).await?;
    let swept = store.object_gc_sweep(scan).await?;
    assert_eq!(swept.collected, Vec::<String>::new());
    for sha in [&row, &event, &orphan] {
        assert!(root.join(objects::relative_path(sha)).is_file(), "{sha}");
    }
    assert_eq!(table(&reader.conn)?, before);
    assert_eq!(swept.diagnostics, unseen);
    Ok(())
}

/// I2 on real history: `HOH_IDLERSS_COPY` is a private, writable copy of a reference fixture's project (never the
/// fixture itself). Its history names every object, most of them from an attempt and again from a handoff package: the
/// test first empties every second `attempt.artifacts` event and lets an eighth of the handoffs carry one same package.
#[tokio::test]
#[ignore = "needs HOH_IDLERSS_COPY, a private copy of the reference fixture's project"]
async fn idlerss_01_fixture_copy_mark_equals_the_reference() -> R {
    let root = PathBuf::from(std::env::var_os("HOH_IDLERSS_COPY").ok_or("HOH_IDLERSS_COPY")?);
    let store = store(&root)?;
    Connection::open(root.join(".hoh/state.db"))?.execute_batch(
        "UPDATE events SET payload_json=json_set(payload_json,'$.items',json('[]')) WHERE kind='attempt.artifacts' AND seq%2=0;
         UPDATE events SET payload_json=json_set(payload_json,'$.package',json((SELECT json_extract(payload_json,'$.package') FROM events WHERE kind='handoff.delivered' ORDER BY seq DESC LIMIT 1)))
          WHERE kind='handoff.delivered' AND json_extract(payload_json,'$.handoff_id')<'CAND-2';
         UPDATE handoffs SET package_artifact_id=(SELECT json_extract(payload_json,'$.package.artifact_id') FROM events WHERE kind='handoff.delivered' ORDER BY seq DESC LIMIT 1)
          WHERE handoff_id<'CAND-2';",
    )?;
    let reader = store.reader()?;
    let mut old = Reference::mark(&reader.conn, &root)?;
    let new = marked(&store, &root)?;
    assert_closure(&reader.conn, &new.closure, &old.closure)?;
    let goes = old.lets_go(&reader.conn, &root)?;
    assert_same(
        &candidates(&new.files.candidates),
        &goes,
        "objects to delete",
    );
    println!(
        "references {}, objects kept {}, objects to delete {}, diagnostics {}",
        old.closure.refs.len(),
        old.closure.hashes.len(),
        goes.len(),
        old.closure.diagnostics.len()
    );
    assert!(old.closure.refs.len() > 50_000 && !goes.is_empty());
    let scan = store.object_gc_scan(&root, Duration::ZERO).await?;
    old.refresh(&reader.conn, &root)?;
    let began = std::time::Instant::now();
    let swept = store.object_gc_sweep(scan).await?;
    println!(
        "sweep {:.2} s, {} deleted",
        began.elapsed().as_secs_f64(),
        swept.collected.len()
    );
    assert_same(
        &swept.collected.into_iter().collect(),
        &goes,
        "objects deleted",
    );
    assert_eq!(table(&reader.conn)?, old.table());
    Ok(())
}
