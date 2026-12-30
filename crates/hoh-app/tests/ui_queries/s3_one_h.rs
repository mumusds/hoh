//! DC-M4T02S3a / M4T02S3-200, DC-M4T02S3b / M4T02S3-300: behavioural one-H proof, product +
//! synthetic SQL fixture. Every barrier write changes the answer at the SAME H, and the read
//! connection's statement trace shows every named read inside the one read transaction H opened
//! (CR046I-100, CR046I-300: DC-CR046c, DC-CR046d; CR-047).
use super::s3_projection_ui::{s3_candidate_events, s3_seed_candidate_tasks};
use super::*;
use hoh_core::ids::child_id;
use hoh_core::persistence::{
    Change, DebugGetRunTrace, DebugUiProjectionReadPoint, Entity, StateCas, debug_get_run_sql,
    debug_get_run_sql_names, debug_install_ui_projection_read_barrier_at,
    debug_install_ui_projection_read_barrier_each, debug_observe_get_run_trace,
    debug_registered_sql,
};
use std::sync::{Arc, Mutex, mpsc};

/// How a read's input behaves while H stays fixed (DC-M4T02S3b Part 1 item 1).
enum Input {
    /// The value can change at the same H. The text names the barrier write that changes it.
    Mutable(&'static str),
    /// Append-only events with seq <= H, or rows that never change once a generation covers H.
    Immutable(&'static str),
}

/// One named read of the getRun transaction, in execution order from the H read to the last
/// projection.ui read, callees included: the projection.ui reads and, since the M4-T06 S2
/// integration, S2's evidence links (snapshot.rs); every other getRun read is listed in
/// `OUTSIDE_INVENTORY`. Made by reading the code; the anchor test below keeps
/// it in step with the source, and the scratch mutant generator splits before every `at`.
struct Read {
    key: &'static str,
    file: &'static str,
    /// Unique source text the read starts at.
    at: &'static str,
    stmt: &'static str,
    rows: &'static str,
    input: Input,
    /// Its parameters as the measured getRun of the hugging test binds them (fix7 per-read self-check).
    params: &'static [P],
    /// What B-post writes in place so that this read's own rows at those parameters differ on a
    /// snapshot taken after B-post (CR046F6-01).
    post: &'static str,
}

/// A parameter of a named read at the measured getRun of the hugging test.
#[derive(Clone, Copy, Debug)]
enum P {
    Run,
    Project,
    /// The serving generation G.
    G,
    H,
    /// The winner Task.
    Task,
    /// `child_id(run, ..)`.
    Child(&'static str),
    Text(&'static str),
    Zero,
}

const INVENTORY: &[Read] = &[
    Read {
        key: "H",
        file: "commands.rs",
        at: "    let watermark = max_seq(tx)?;\n",
        stmt: "H",
        rows: "events: max(seq), fixes H (first read of the transaction)",
        input: Input::Mutable("not a key: every later read is bounded by this H"),
        params: &[],
        post: "the sentinel event committed last at B-pre (seq H) deleted: max(seq) is H-1",
    },
    Read {
        key: "team_revision",
        file: "team.rs",
        at: "    let latest: Option<(i64, String)> = conn\n",
        stmt: "TeamLatest",
        rows: "team_revisions(project_id, state='APPLIED'): revision, config_json, newest first",
        input: Input::Mutable("insert an APPLIED revision 1"),
        params: &[P::Project],
        post: "an APPLIED team revision 2 inserted",
    },
    Read {
        key: "acceptance",
        file: "snapshot.rs",
        at: "            let links = evidence_links(conn, acs.iter().flat_map(|a| &a.rows))?;\n",
        stmt: "EvidenceLinks",
        rows: "evidence(evidence_id in the ids the latest candidate's AC rows cite) left-joined to \
               candidates and artifacts: evidence_id, candidate_id, the candidate's state, outcome, \
               whether the artifact row exists; no H bound (M4-T06 S2, DC-T06S2d item 3)",
        input: Input::Mutable("delete the artifact row of the run's evidence"),
        params: &[P::Text(MEASURED_EVIDENCE)],
        post: "the measured candidate VERIFYING and its evidence's artifact row deleted",
    },
    Read {
        key: "index_status",
        file: "ui_projection.rs",
        at: "    let max: i64 = stats.read_row(db, RouteSql::Watermark, [], |r| r.get(0))?;\n",
        stmt: "Watermark",
        rows: "events: max(seq), only the check H == max of the read snapshot (CR046-012)",
        input: Input::Mutable("events appended after H; the answer only needs H == max"),
        params: &[],
        post: "as H: max(seq) is H-1, not H",
    },
    Read {
        key: "spec",
        file: "ui_projection.rs",
        at: "    let spec = read_spec(db, run_id, stats)?;\n",
        stmt: "UiRunSpec",
        rows: "runs(run_id).spec_id joined to specs(spec_id): spec_id, revision, sha256; no H bound",
        input: Input::Mutable("bind spec-b (revision 2) to the run: UPDATE runs.spec_id"),
        params: &[P::Run],
        post: "spec-c (revision 3) bound to the run",
    },
    Read {
        key: "index_status",
        file: "ui_projection.rs",
        at: "    let mut serving = super::ui::status_counted(db, stats)?;\n",
        stmt: "ServingGeneration",
        rows: "ui_index_generations(active=1, index_ready=1, access_version=5): generation G, \
               indexed_through, target_watermark, index_ready; G also selects the fact rows that \
               baseline, run_baseline and last_activity read (CR-046)",
        input: Input::Mutable("commit after H (indexed_through advances), then deactivate G"),
        params: &[],
        post: "G's indexed_through and target_watermark set to H-1: G no longer covers H",
    },
    Read {
        key: "baseline",
        file: "ui_projection.rs",
        at: "    let found: Option<BaselineFactRow> = stats.read_row_optional(\n",
        stmt: "UiProjectBaselineAtH",
        rows: "ui_project_baseline_facts(generation=G, project_id, seq<=H): run_id, candidate_id, \
               git_commit, accepted_seq; runs.state and candidates.state are not read (CR-046 D3)",
        input: Input::Immutable(
            "derived rows of G with seq <= indexed_through are never rewritten",
        ),
        params: &[P::G, P::Project, P::H],
        post: "G's baseline fact rows' git_commit rewritten",
    },
    Read {
        key: "run_baseline",
        file: "ui_projection.rs",
        at: "    let raw: Option<String> = stats.read_row_optional(\n",
        stmt: "UiEventPayloadAtH",
        rows: "events(event_id=<run>/baseline, seq<=H): payload_json",
        input: Input::Immutable("append-only event with seq <= H"),
        params: &[P::Child("baseline"), P::H],
        post: "the <run>/baseline event's head rewritten (B-pre rewrote it too)",
    },
    Read {
        key: "run_baseline",
        file: "ui_projection.rs",
        at: "    let tested_raw: Option<String> = stats.read_row_optional(\n",
        stmt: "UiEventPayloadAtH",
        rows: "events(event_id=<run>/baseline/commands, seq<=H): payload_json",
        input: Input::Immutable("append-only event with seq <= H"),
        params: &[P::Child("baseline/commands"), P::H],
        post: "a B-pre decoy event renamed <run>/baseline/commands, its payload a commands record",
    },
    Read {
        key: "run_baseline",
        file: "ui_projection.rs",
        at: "    let unsettled: Option<i64> = stats.read_row_optional(\n",
        stmt: "UiRunBaselineUnsettledAtH",
        rows: "ui_run_baseline_process_facts(generation=G, run_id, seq<=H): unsettled_count",
        input: Input::Immutable(
            "derived rows of G with seq <= indexed_through are never rewritten",
        ),
        params: &[P::G, P::Run, P::H],
        post: "G's process fact rows of the run: unsettled_count + 1",
    },
    Read {
        key: "run_baseline",
        file: "ui_projection.rs",
        at: "            let asked: Option<String> = stats.read_row_optional(\n",
        stmt: "UiEventPayloadAtH",
        rows: "events(event_id=<run>/baseline_tests/question, seq<=H): payload_json",
        input: Input::Immutable("append-only event with seq <= H"),
        params: &[P::Child("baseline_tests/question"), P::H],
        post: "a B-pre decoy event renamed <run>/baseline_tests/question",
    },
    Read {
        key: "last_activity",
        file: "ui_projection.rs",
        at: "    let latest: Option<(i64, String, String, String)> = stats.read_row_optional(\n",
        stmt: "UiRunLastActivityAtH",
        rows: "ui_run_last_activity_facts(generation=G, run_id, current=1, seq<=H) joined to \
               events(seq): seq, kind, payload_json, created_at",
        input: Input::Immutable(
            "derived rows of G with seq <= indexed_through are never rewritten",
        ),
        params: &[P::G, P::Run, P::H],
        post: "B-pre's current activity event's text rewritten",
    },
    Read {
        key: "task",
        file: "ui_task.rs",
        at: "    let current_max: i64 = stats.read_row(db, RouteSql::Watermark, [], |r| r.get(0))?;\n",
        stmt: "Watermark",
        rows: "events: max(seq), only the bound check H <= max",
        input: Input::Mutable("events appended after H; the answer only needs H <= max"),
        params: &[],
        post: "as H: max(seq) is H-1 < H",
    },
    Read {
        key: "task",
        file: "ui_task.rs",
        at: "    let serving = super::ui::status_counted(db, stats)?;\n    stats.rows_read += usize::from(serving.generation != 0);\n",
        stmt: "ServingGeneration",
        rows: "ui_index_generations active ready v5: generation G, indexed_through, index_ready",
        input: Input::Mutable("deactivate G: a reader that sees it answers Busy (503)"),
        params: &[],
        post: "as read 6: indexed_through H-1 < H",
    },
    Read {
        key: "task",
        file: "ui_task.rs",
        at: "    let winner: Option<Option<String>> = stats.read_row_optional(\n",
        stmt: "TaskWinnerAtH",
        rows: "ui_run_winner_facts(generation=G, run_id, seq<=H): task_id",
        input: Input::Immutable(
            "derived rows of G with seq <= indexed_through are never rewritten",
        ),
        params: &[P::G, P::Run, P::H],
        post: "G's winner fact rows of the run: task_id NULL",
    },
    Read {
        key: "task",
        file: "ui_task.rs",
        at: "    let state: Option<String> = stats.read_row_optional(\n",
        stmt: "TaskStateAtH",
        rows: "ui_task_facts(generation=G, task_id, seq<=H): state",
        input: Input::Immutable(
            "derived rows of G with seq <= indexed_through are never rewritten",
        ),
        params: &[P::G, P::Task, P::H],
        post: "G's fact rows of the Task: state COMPLETED",
    },
    Read {
        key: "task",
        file: "ui_task.rs",
        at: "    let task: Option<(String, TaskMeta)> =\n",
        stmt: "ImmutableTaskMeta",
        rows: "tasks(task_id): run_id, role, writer, kind, created_seq (birth columns only)",
        input: Input::Immutable("birth columns are written once; tasks.state is not read"),
        params: &[P::Task],
        post: "the Task's role reviewer",
    },
    Read {
        key: "task",
        file: "ui_task.rs",
        at: "    let serving = super::ui::status_counted(db, stats)?;\n    if !serving.index_ready || serving.indexed_through < watermark {\n        return Err(PersistError::Busy(\"index_rebuilding\".to_owned()));\n",
        stmt: "ServingGeneration",
        rows: "ui_index_generations active ready v5, re-read for the phase",
        input: Input::Mutable("deactivate G: a reader that sees it answers Busy (503)"),
        params: &[],
        post: "as read 6",
    },
    Read {
        key: "task",
        file: "ui_task.rs",
        at: "    let work: Option<String> = stats.read_row_optional(\n",
        stmt: "TaskWorkOf",
        rows: "ui_event_index(generation=G, task_id, kind=spec_review.opened, seq<=H) joined to events",
        input: Input::Immutable(
            "derived rows of G with seq <= indexed_through are never rewritten",
        ),
        params: &[P::G, P::Task, P::Text("spec_review.opened"), P::Zero, P::H],
        post: "a B-pre decoy's G index row moved to the Task as spec_review.opened, its payload a work record",
    },
    Read {
        key: "task",
        file: "ui_task.rs",
        at: "    let rework: Option<i64> = stats.read_row_optional(\n",
        stmt: "TaskRework",
        rows: "ui_event_index(generation=G, task_id, kind=task.rework, seq<=H) joined to events",
        input: Input::Immutable(
            "derived rows of G with seq <= indexed_through are never rewritten",
        ),
        params: &[P::G, P::Task, P::Text("task.rework"), P::Zero, P::H],
        post: "B-pre's task.rework index row of the Task moved to another kind",
    },
];

// input_states reads nothing: read_in_tx builds {run_id, watermark: H, limit: 100, cursor: null}.

fn persistence_source(file: &str) -> R<String> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../hoh-core/src/persistence")
        .join(file);
    Ok(std::fs::read_to_string(path)?)
}

fn between<'a>(text: &'a str, from: &str, to: &str) -> R<&'a str> {
    let start = text.find(from).ok_or_else(|| format!("missing {from}"))?;
    let rest = &text[start..];
    let end = rest
        .find(to)
        .ok_or_else(|| format!("missing {to} after {from}"))?;
    Ok(&rest[..end])
}

/// The inventory's source rules over the sources `source` gives: each anchor is a real read, unique in its file, in
/// execution order within the file; every registered statement the projection.ui assembly and its callees use is in
/// the inventory (team::view's inline SQL and max_seq are listed by name).
fn inventory_problems(reads: &[&Read], source: &dyn Fn(&str) -> R<String>) -> R<Vec<String>> {
    let mut out = Vec::new();
    let mut last: Option<(&str, usize)> = None;
    for read in reads {
        let text = source(read.file)?;
        let found = text.matches(read.at).count();
        if found != 1 {
            out.push(format!(
                "{} {}: {:?} is in the file {found} times, not once",
                read.key, read.file, read.at
            ));
            continue;
        }
        let at = text.find(read.at).ok_or("anchor")?;
        if let Some((file, previous)) = last
            && file == read.file
            && previous >= at
        {
            out.push(format!(
                "{} {}: out of execution order",
                read.key, read.file
            ));
        }
        last = Some((read.file, at));
    }
    let ui_projection = source("ui_projection.rs")?;
    let ui_task = source("ui_task.rs")?;
    let ui = source("ui.rs")?;
    let bodies = [
        between(
            &ui_projection,
            "pub(super) fn read_in_tx(",
            "#[cfg(debug_assertions)]\nmod debug_barrier",
        )?,
        between(
            &ui_task,
            "fn ui_task_in_counted(",
            "#[cfg(test)]\nfn task_phase(",
        )?,
        between(&ui, "pub(super) fn status_counted(", "fn exact_one(")?,
    ];
    // ADR-044 D7 item 6 (CR-053 §3.6, S1): a `RouteSql::X` names `StmtId::X` (D2's same-name rule), so it counts
    // as one; the statement argument of `.registered(` and `read_row*` must be such a path, else this rule would
    // pass over a body it cannot read.
    let used: BTreeSet<&str> = bodies
        .iter()
        .flat_map(|body| {
            body.split("StmtId::")
                .skip(1)
                .chain(body.split("RouteSql::").skip(1))
        })
        .map(|tail| {
            tail.split(|c: char| !c.is_ascii_alphanumeric())
                .next()
                .unwrap_or("")
        })
        .collect();
    let path = |arg: &str| {
        arg.strip_prefix("RouteSql::").is_some_and(|name| {
            name.starts_with(|c: char| c.is_ascii_uppercase())
                && name.chars().all(|c| c.is_ascii_alphanumeric())
        })
    };
    for body in &bodies {
        let compact: String = body.chars().filter(|c| !c.is_whitespace()).collect();
        for (call, at) in [
            (".registered(", 0),
            (".read_row(", 1),
            (".read_row_optional(", 1),
        ] {
            for tail in compact.split(call).skip(1) {
                let mut depth = 0usize;
                let mut args = vec![String::new()];
                for c in tail.chars() {
                    match c {
                        '(' | '[' | '{' => depth += 1,
                        ')' if depth == 0 => break,
                        ')' | ']' | '}' => depth -= 1,
                        ',' if depth == 0 => {
                            args.push(String::new());
                            continue;
                        }
                        _ => {}
                    }
                    if let Some(last) = args.last_mut() {
                        last.push(c);
                    }
                }
                let arg = args.get(at).map(String::as_str).unwrap_or("");
                if !path(arg) {
                    out.push(format!(
                        "`{call}`: the statement argument `{arg}` is not a RouteSql::<variant>"
                    ));
                }
            }
        }
    }
    let listed: BTreeSet<&str> = INVENTORY.iter().map(|read| read.stmt).collect();
    let missing: Vec<_> = used.difference(&listed).collect();
    if !missing.is_empty() {
        out.push(format!(
            "registered reads missing from the inventory: {missing:?}"
        ));
    }
    Ok(out)
}

#[test]
fn s3_m4t02s3_300_inventory_names_every_registered_ui_read() -> R {
    let reads: Vec<&Read> = INVENTORY.iter().collect();
    let problems = inventory_problems(&reads, &persistence_source)?;
    assert!(problems.is_empty(), "{problems:#?}");
    for read in INVENTORY {
        // Fix7: each read says what B-post writes and binds one parameter per `?N` of its SQL.
        assert!(
            !read.post.is_empty(),
            "{}: say what B-post writes",
            read.key
        );
        let sql = inventory_sql(read)?;
        let placeholders = (1..=9).filter(|i| sql.contains(&format!("?{i}"))).count();
        assert_eq!(
            read.params.len(),
            placeholders,
            "{} {}: one parameter per placeholder",
            read.key,
            read.stmt
        );
        match read.input {
            Input::Mutable(why) | Input::Immutable(why) => {
                assert!(
                    !why.is_empty() && !read.rows.is_empty(),
                    "{}: say what is read and why",
                    read.key
                );
            }
        }
    }
    Ok(())
}

/// ADR-044 D7 item 6 (CR-053 §3.6, S1): a `RouteSql::X` in one of the three route bodies that the inventory does
/// not name, a statement argument that is not a `RouteSql::<variant>` path, an anchor found twice and two anchors out
/// of execution order are each reported (mutations of the real sources, or of the inventory's order).
#[test]
fn s3_cr053_s1_item6_inventory_negatives() -> R {
    type Source = Box<dyn Fn(&str) -> R<String>>;
    fn edited(file: &'static str, from: &'static str, to: String) -> Source {
        Box::new(move |f: &str| {
            let text = persistence_source(f)?;
            if f != file {
                return Ok(text);
            }
            assert_eq!(text.matches(from).count(), 1, "mutation anchor {from:?}");
            Ok(text.replacen(from, &to, 1))
        })
    }
    let reads: Vec<&Read> = INVENTORY.iter().collect();
    let mut swapped = reads.clone();
    let first = swapped
        .iter()
        .position(|r| r.file == "ui_task.rs")
        .ok_or("a ui_task read")?;
    swapped.swap(first, first + 1);
    let spec = "stats.read_row_optional(db, RouteSql::UiRunSpec, params![run_id], |r| {";
    let anchor = "    let spec = read_spec(db, run_id, stats)?;\n";
    let cases: Vec<(&str, Vec<&Read>, Source, &str)> = vec![
        (
            "a RouteSql the inventory does not name",
            reads.clone(),
            edited(
                "ui.rs",
                "RouteSql::ServingGeneration",
                "RouteSql::BuildStatus".into(),
            ),
            "missing from the inventory: [\"BuildStatus\"]",
        ),
        (
            "a variable as the statement",
            reads.clone(),
            edited(
                "ui_projection.rs",
                spec,
                format!(
                    "let variant = RouteSql::UiRunSpec;\n    {}",
                    spec.replace("RouteSql::UiRunSpec", "variant")
                ),
            ),
            "`variant` is not a RouteSql::<variant>",
        ),
        (
            "an anchor found twice",
            reads.clone(),
            edited("ui_projection.rs", anchor, format!("{anchor}{anchor}")),
            "2 times, not once",
        ),
        (
            "two anchors out of execution order",
            swapped,
            Box::new(persistence_source),
            "out of execution order",
        ),
    ];
    let mut wrong = Vec::new();
    for (name, reads, source, expected) in &cases {
        let problems = inventory_problems(reads, source.as_ref())?;
        let hit = problems.iter().any(|p| p.contains(expected));
        println!("CR053-S1-ITEM6 {name}: expected {expected:?} reported={hit} {problems:?}");
        if !hit {
            wrong.push(*name);
        }
    }
    assert!(wrong.is_empty(), "not reported: {wrong:?}");
    Ok(())
}

// Dropping this on either success or error unblocks the reader before joining it.
struct ReleaseRead(Option<mpsc::Sender<()>>);
impl Drop for ReleaseRead {
    fn drop(&mut self) {
        if let Some(sender) = self.0.take() {
            let _ = sender.send(());
        }
    }
}

fn sql_json(db: &Path, sql: &str) -> R<Value> {
    let output = std::process::Command::new("python3")
        .arg("-c")
        .arg("import json,sqlite3,sys\nc=sqlite3.connect(sys.argv[1],timeout=10.0)\nprint(json.dumps(c.execute(sys.argv[2]).fetchall()))\nc.close()\n")
        .arg(db)
        .arg(sql)
        .output()?;
    if !output.status.success() {
        return Err(format!(
            "sql_json failed: {}",
            String::from_utf8_lossy(&output.stderr)
        )
        .into());
    }
    Ok(serde_json::from_slice(&output.stdout)?)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn s3_m4t02s3_200_every_named_read_keeps_the_fixture_answer_at_h() -> R {
    // Do not stop at the first seam: mutation output identifies every seam that detects it.
    let mut failures = Vec::new();
    for point in DebugUiProjectionReadPoint::ALL {
        match at_point(point).await {
            Ok(()) => eprintln!("one-H {point:?}: PASS"),
            Err(error) => {
                eprintln!("one-H {point:?}: FAIL {error}");
                failures.push(format!("{point:?}: {error}"));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    Ok(())
}

fn event(
    host: &Host,
    run: &str,
    event_id: String,
    kind: ProducedEventKind,
    payload: Value,
) -> NewEvent {
    NewEvent {
        project_id: host.project_id.clone(),
        run_id: Some(run.to_owned()),
        event_id,
        kind,
        payload,
        intent: Intent::Progress,
    }
}

const SPEC_A: &str = "s3fix3-spec-a";
const SPEC_B: &str = "s3fix3-spec-b";
const CAND_DONE: &str = "s3fix3-cand-done";
const CAND_LIVE: &str = "s3fix3-cand-live";
const TASK: &str = "s3fix3-task";
/// The run's own candidate at H with one PASS row of spec-a's one AC, its evidence and the
/// evidence's artifact: getRun's acceptance reads them (M4-T06 S2's evidence links among them).
const CAND_ONE_H: &str = "s3fix3-cand-run";
const AC_ONE_H: &str = "AC-901-01";
const EVIDENCE_ONE_H: &str = "s3fix3-evidence";
const ARTIFACT_ONE_H: &str = "s3fix3-artifact";

/// The one-H fixture at H: every key of projection.ui has a value read through all of its reads.
struct OneH {
    run: String,
    live: String,
    h: i64,
    generation: i64,
    expected: Value,
}

async fn one_h_fixture(host: &Host, db: &Path) -> R<OneH> {
    let run = start_run_cmd(host, "s3fix3-current", "one-H fixture").await?;
    let done = start_run_cmd(host, "s3fix3-done", "COMPLETED at H, candidate ACCEPTED").await?;
    let live = start_run_cmd(host, "s3fix3-live", "accepted before H, completes after H").await?;
    let (sha_a, sha) = ("a".repeat(64), "f".repeat(64));
    let (commit_done, commit_live, head) = ("d".repeat(40), "e".repeat(40), "c".repeat(40));
    // The fixture at H: every key has a value read through all of its reads.
    seed_sql(db, &format!(
        "INSERT INTO specs(spec_id,project_id,sha256,revision) VALUES('{SPEC_A}','{project}','{sha_a}',1);
         UPDATE runs SET spec_id='{SPEC_A}',state='RUNNING' WHERE run_id='{run}';
         UPDATE runs SET state='COMPLETED' WHERE run_id='{done}';
         UPDATE runs SET state='RUNNING' WHERE run_id='{live}';
         INSERT INTO candidates(candidate_id,run_id,git_commit,git_tree,spec_sha256,environment_sha256,test_plan_sha256,source_path,state,created_at)
           VALUES('{CAND_DONE}','{done}','{commit_done}','{commit_done}','{sha}','{sha}','{sha}','/repo','ACCEPTED','2026-11-30T00:00:00Z');
         INSERT INTO candidates(candidate_id,run_id,git_commit,git_tree,spec_sha256,environment_sha256,test_plan_sha256,source_path,state,created_at)
           VALUES('{CAND_LIVE}','{live}','{commit_live}','{commit_live}','{sha}','{sha}','{sha}','/repo','ACCEPTED','2026-11-30T00:00:01Z');
         INSERT INTO tasks(task_id,run_id,spec_id,state,role,writer,created_seq)
           VALUES('{TASK}','{run}','{SPEC_A}','RUNNING','developer',1,1);
         INSERT INTO attempts(attempt_id,task_id,state,role_epoch,host_epoch,config_revision,started_at)
           VALUES('s3fix3-att','{TASK}','RUNNING',1,1,1,'2026-11-30T01:00:00Z');
         INSERT INTO requirements(requirement_id,spec_id,title,required_release,release_class)
           VALUES('REQ-901','{SPEC_A}','one-H',1,'required');
         INSERT INTO acceptance_criteria(ac_id,requirement_id,spec_id,body,check_id)
           VALUES('{AC_ONE_H}','REQ-901','{SPEC_A}','{{\"test_id\":\"TEST-901-01\"}}','s3fix3-check');
         INSERT INTO candidates(candidate_id,run_id,git_commit,git_tree,spec_sha256,environment_sha256,test_plan_sha256,source_path,state,created_at)
           VALUES('{CAND_ONE_H}','{run}','{commit_run}','{commit_run}','{sha_a}','{sha_a}','{sha_a}','/repo','FROZEN','2026-11-30T00:00:02Z');
         INSERT INTO artifacts(artifact_id,sha256,path,bytes,mime)
           VALUES('{ARTIFACT_ONE_H}','{sha_a}','evidence/s3fix3.json',2,'application/json');
         INSERT INTO evidence(evidence_id,candidate_id,attempt_id,artifact_id,check_id,kind,outcome,mode,created_at)
           VALUES('{EVIDENCE_ONE_H}','{CAND_ONE_H}','s3fix3-att','{ARTIFACT_ONE_H}','s3fix3-check','check','PASS','product','2026-11-30T01:00:01Z');
         INSERT INTO acceptance_results(ac_id,spec_id,candidate_id,evidence_id,status,reason)
           VALUES('{AC_ONE_H}','{SPEC_A}','{CAND_ONE_H}','{EVIDENCE_ONE_H}','PASS',NULL);",
        project = host.project_id,
        commit_run = "5".repeat(40)
    ))?;
    // CR-046 D3: the baseline at H comes from the events the writer commits with these rows:
    // frozen, round opened, accepted and the done run's run.result COMPLETED (Touch below).
    for (r, c) in [(&done, CAND_DONE), (&live, CAND_LIVE)] {
        s3_seed_candidate_tasks(db, r, c, SPEC_A)?;
    }
    let done_revision = sql_json(
        db,
        &format!("SELECT revision FROM runs WHERE run_id='{done}'"),
    )?[0][0]
        .as_i64()
        .ok_or("done revision")?;
    let process = child_id(&run, "baseline/process/0/s3fix3");
    let events = s3_candidate_events(host, &done, CAND_DONE).into_iter().chain(s3_candidate_events(host, &live, CAND_LIVE)).chain([
        event(host, &done, child_id(CAND_DONE, "accepted"), ProducedEventKind::CandidateAccepted,
            json!({"candidate_id": CAND_DONE, "git_commit": commit_done})),
        event(host, &live, child_id(CAND_LIVE, "accepted"), ProducedEventKind::CandidateAccepted,
            json!({"candidate_id": CAND_LIVE, "git_commit": commit_live})),
        event(host, &run, child_id(&run, "baseline"), ProducedEventKind::RunBaseline,
            json!({"run_id": run, "head": head, "dirty": [], "untracked": []})),
        event(host, &run, process.clone(), ProducedEventKind::RunBaselineProcess,
            json!({"run_id": run, "index": 0, "nonce": "s3fix3", "command": "cargo test"})),
        event(host, &run, child_id(&process, "ended"), ProducedEventKind::RunBaselineProcessEnded,
            json!({"run_id": run, "process": process, "exit_code": 0})),
        event(host, &run, format!("{TASK}/created"), ProducedEventKind::PlanImported,
            json!({"run_id": run, "tasks": [{"task_id": TASK, "title": "one-H", "state": "RUNNING", "role": "developer", "writer": true}]})),
        event(host, &run, "s3fix3-att/running".to_owned(), ProducedEventKind::AttemptMoved,
            json!({"attempt_id": "s3fix3-att", "task_id": TASK, "from": "STARTING", "to": "RUNNING", "role": "developer", "role_epoch": 1})),
        // CR-046: last_activity reads G's facts, so it has a value at H that rebuilding hides.
        event(host, &run, "s3fix3-activity-at-h".to_owned(), ProducedEventKind::PublicActivity,
            json!({"run_id": run, "role": "developer", "role_epoch": 1, "attempt_id": "s3fix3-att", "activity": "planning", "current": true})),
    ]).collect();
    let cas = vec![StateCas {
        id: done.clone(),
        expected_revision: done_revision,
        change: Change::Touch(Entity::Run),
    }];
    host.store()
        .commit(Commit {
            cas,
            events,
            ..Commit::default()
        })
        .await?;
    let ready = host.store().ui_backfill().await?;
    assert!(ready.index_ready);
    let h = *host.store().watermark().borrow();
    assert_eq!(ready.indexed_through, h);
    let done_seq = sql_json(
        db,
        &format!(
            "SELECT seq FROM events WHERE event_id='{}'",
            child_id(CAND_DONE, "accepted")
        ),
    )?[0][0]
        .clone();
    let activity = sql_json(
        db,
        "SELECT seq,created_at FROM events WHERE event_id='s3fix3-activity-at-h'",
    )?[0]
        .clone();
    // Independent oracle: the answer at H built from the fixture above, never from
    // getRun/read_in_tx. phase "implement": a writer developer's work task without rework
    // (skills::phase); baseline_complete: its one process ended and no tests were asked.
    let expected = json!({
        "spec": {"id": SPEC_A, "revision": 1, "sha256": sha_a},
        "baseline": {"commit": commit_done, "source": format!("run:{done}/candidate:{CAND_DONE}/seq:{done_seq}")},
        "run_baseline": {"run_id": run, "head": head, "dirty": [], "untracked": [], "baseline_complete": true, "baseline_tests": null},
        "task": {"task_id": TASK, "phase": "implement"},
        "last_activity": {"seq": activity[0], "kind": "public.activity", "activity": "planning", "role": "developer", "role_epoch": 1, "attempt_id": "s3fix3-att", "session_id": null, "observed_at": activity[1]},
        "input_states": [{"run_id": run, "watermark": h, "limit": 100, "cursor": null}],
        "team_revision": 0,
        "index_status": {"state": "ready", "generation": ready.generation, "indexed_through": h}
    });
    Ok(OneH {
        run,
        live,
        h,
        generation: ready.generation,
        expected,
    })
}

async fn at_point(point: DebugUiProjectionReadPoint) -> R {
    let dir = tempfile::Builder::new()
        .prefix("m4t02-s3fix3-one-h-")
        .tempdir()?;
    let host = start_host(dir.path()).await?;
    let db = dir.path().join(".hoh/state.db");
    let outcome = async {
        let OneH { run, live, h, generation, expected } = one_h_fixture(&host, &db).await?;
        // DC-CR046f item 3: the whole answer at H, by a quiescent getRun before the barrier.
        let path = format!("/v1/runs/{run}");
        let at_h = body_of(get(&host, &path).await?)?;
        let (entered_tx, entered_rx) = tokio::sync::oneshot::channel();
        let entered_tx = Mutex::new(Some(entered_tx));
        let (release_tx, release_rx) = mpsc::channel();
        let release_rx = Arc::new(Mutex::new(release_rx));
        let barrier = debug_install_ui_projection_read_barrier_at(run.clone(), point, move || {
            if let Some(sender) = entered_tx.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take() {
                let _ = sender.send(());
                let released = release_rx.lock().unwrap_or_else(std::sync::PoisonError::into_inner).recv_timeout(Duration::from_secs(20));
                assert!(released.is_ok(), "reader release: {released:?}");
            }
        });
        // CR046I-300: every statement the getRun's read connection runs, as SQLite reported it
        // (a runtime observation of the execution stream, not the source text or a sample).
        let traced = debug_observe_get_run_trace(run.clone());
        let reader = get(&host, &path);
        let writer = async {
            let release = ReleaseRead(Some(release_tx));
            tokio::time::timeout(Duration::from_secs(20), entered_rx).await??;
            // A second connection changes the mutable state every later read joins (inventory
            // above); no event at or below H is edited and no answer comes from a mock reader.
            let live_revision = sql_json(&db, &format!("SELECT revision FROM runs WHERE run_id='{live}'"))?[0][0].as_i64().ok_or("live revision")?;
            same_h_writer(&db, &host.project_id, &run, &live)?;
            // Events after H for the immutable keys; the host's real commit path also advances
            // the serving generation's indexed_through past H.
            let events = vec![
                event(&host, &run, "s3fix3-activity".to_owned(), ProducedEventKind::PublicActivity,
                    json!({"run_id": run, "role": "developer", "role_epoch": 1, "activity": "working", "current": true})),
                event(&host, &run, child_id(&run, "baseline/commands"), ProducedEventKind::RunBaselineTests,
                    json!({"run_id": run, "commands": [{"command": "cargo test", "incomplete": true}]})),
                event(&host, &run, "s3fix3-team".to_owned(), ProducedEventKind::TeamConfigured,
                    json!({"team_revision": 1})),
                // A change of mode asked for after H (the writer's attempt runs on, so it waits).
                event(&host, &run, "s3fix3-mode".to_owned(), ProducedEventKind::RunModeChangePending,
                    json!({"from": "BUILD", "to": "PLAN", "command_id": "s3fix3-mode"})),
            ];
            // The live run turns COMPLETED after H through the writer's own run.result, so the
            // baseline of every later H names it (CR-046 D3); getRun at H must not see it.
            let cas = vec![StateCas { id: live.clone(), expected_revision: live_revision, change: Change::Touch(Entity::Run) }];
            host.store().commit(Commit { cas, events, ..Commit::default() }).await?;
            // Deactivating the serving generation is the first statement of a rebuild's
            // activation; getRun at H must stay 200 with the ready answer.
            deactivate_serving(&db, generation)?;
            same_h_self_check(&host, &db, &run, h, &expected)?;
            drop(release);
            R::Ok(())
        };
        let (reply, wrote) = tokio::join!(reader, writer);
        drop(barrier);
        let traces = traced.take();
        drop(traced);
        wrote?;
        let reply = reply?;
        if reply.status != 200 { return Err(format!("HTTP {}: {:?}", reply.status, String::from_utf8_lossy(&reply.body)).into()); }
        let body: Option<Value> = serde_json::from_slice(&reply.body).ok();
        let ownership = one_read_transaction(&traces).and_then(|()| whole_stream(&traces));
        // Verify the writer actually changed EVERY key's answer in a subsequent snapshot.
        let after = get(&host, &path).await?;
        assert_eq!(after.status, 200);
        let after = after.json()?;
        assert!(at(&after, "/watermark").and_then(Value::as_i64).ok_or("new snapshot watermark")? > h);
        for (key, value) in expected.as_object().ok_or("fixture UI object")? {
            assert_ne!(at(&after, &format!("/projection/ui/{key}")), Some(value), "fixture must change {key} at {point:?}: {after}");
        }
        assert_eq!(at(&at_h, "/projection/mode_pending"), Some(&Value::Null), "nothing waits at H: {at_h}");
        assert_eq!(at(&after, "/projection/mode_pending/to"), Some(&json!("PLAN")), "the change waits after H: {after}");
        // Exact equality (DC-CR046f item 3): the whole answer is the quiescent answer at H, as the
        // hugging oracle judges it; its watermark and projection.ui are the independent oracle's.
        let mut failures = Vec::new();
        if !same_answer(&at_h, reply.status, body.as_ref()) {
            let mut wrong = Vec::new();
            match &body {
                Some(body) => differing(&at_h, body, "", &mut wrong),
                None => wrong.push(format!("the body is not JSON: {:?}", String::from_utf8_lossy(&reply.body))),
            }
            failures.push(format!("not the whole answer at H: {}", wrong.join("; ")));
        }
        let (observed_h, observed_ui) = body.as_ref().map_or((None, None), |body| (at(body, "/watermark"), at(body, "/projection/ui")));
        if observed_h != Some(&json!(h)) || observed_ui != Some(&expected) {
            failures.push(format!("expected H={h} ui={expected}; observed H={} ui={}", shown(observed_h), shown(observed_ui)));
        }
        if let Err(error) = ownership {
            failures.push(error);
        }
        if failures.is_empty() { Ok(()) } else { Err(failures.join("; ").into()) }
    }.await;
    host.shutdown().await;
    outcome
}

/// The H read's SQL (commands.rs `max_seq`), team_revision's (team.rs `team::view`) and the
/// evidence links' (snapshot.rs), as the statement trace reports them; the anchor test keeps them
/// in step with the source.
const H_SQL: &str = "SELECT coalesce(max(seq), 0) FROM events";
const TEAM_REVISION_SQL: &str = "SELECT revision, config_json FROM team_revisions WHERE project_id = ?1 AND state = 'APPLIED' ORDER BY revision DESC LIMIT 1";
/// M4-T06 S2's evidence links (snapshot.rs `evidence_links`), registered in the inventory at the S2
/// integration; inline SQL like team::view's.
const EVIDENCE_LINKS_SQL: &str = "SELECT e.evidence_id, e.candidate_id, c.state, e.outcome, a.artifact_id IS NOT NULL FROM evidence e LEFT JOIN candidates c ON c.candidate_id = e.candidate_id LEFT JOIN artifacts a ON a.artifact_id = e.artifact_id WHERE e.evidence_id IN (SELECT value FROM json_each(?1))";

/// ADR-044 D6: independent expected text, compared byte-for-byte with both registers by G3.
const READ_SQL_SNAPSHOT: &[(&str, &str)] = &[
    ("H", H_SQL),
    (
        "SnapshotRunSpec",
        "SELECT r.spec_id, s.revision FROM runs r LEFT JOIN specs s ON s.spec_id = r.spec_id WHERE r.run_id = ?1",
    ),
    (
        "SnapshotScope",
        "SELECT a.ac_id,a.requirement_id,q.release_class='degradable',CASE WHEN json_valid(a.body) THEN json_extract(a.body,'$.test_id') END FROM acceptance_criteria a JOIN requirements q ON q.requirement_id=a.requirement_id AND q.spec_id=a.spec_id WHERE a.spec_id=?1 ORDER BY a.ac_id",
    ),
    (
        "SnapshotCandidates",
        "SELECT c.candidate_id, c.state, coalesce((SELECT max(e.seq) FROM events e WHERE e.run_id = c.run_id AND e.kind = 'candidate.frozen' AND json_extract(e.payload_json, '$.candidate_id') = c.candidate_id), 0) AS frozen, c.rowid, c.spec_sha256 FROM candidates c WHERE c.run_id = ?1 ORDER BY frozen DESC, c.rowid DESC",
    ),
    (
        "SnapshotStanding",
        "SELECT EXISTS(SELECT 1 FROM evidence WHERE candidate_id = ?1 AND outcome = 'INVALID')",
    ),
    (
        "SnapshotRows",
        "SELECT status, evidence_id, reason FROM acceptance_results WHERE candidate_id = ?1 AND ac_id = ?2 AND spec_id = ?3 ORDER BY rowid",
    ),
    (
        "SnapshotClaimed",
        "SELECT EXISTS(SELECT 1 FROM independent_reports r JOIN attempts a ON a.attempt_id = r.attempt_id WHERE a.task_id = ?1 AND r.role = 'qa' AND r.state <> 'REJECTED'), (SELECT json_group_array(DISTINCT check_id) FROM evidence WHERE attempt_id IN (SELECT value FROM json_each(?2))), (SELECT json_group_array(DISTINCT ar.ac_id) FROM acceptance_results ar JOIN evidence ev ON ev.evidence_id = ar.evidence_id WHERE ar.candidate_id = ?3 AND ev.attempt_id IN (SELECT value FROM json_each(?2)))",
    ),
    (
        "ScenarioChecks",
        "SELECT ac_id, check_id FROM acceptance_criteria WHERE spec_id = ?1",
    ),
    ("EvidenceLinks", EVIDENCE_LINKS_SQL),
    (
        "SnapshotTaskState",
        "SELECT state FROM tasks WHERE task_id = ?1",
    ),
    (
        "SnapshotSpecDigest",
        "SELECT sha256 FROM specs WHERE spec_id=?1",
    ),
    (
        "ResultRun",
        "SELECT r.state, r.blocked_reason, r.spec_id, s.revision FROM runs r LEFT JOIN specs s ON s.spec_id = r.spec_id WHERE r.run_id = ?1",
    ),
    (
        "ResultRequirements",
        "SELECT requirement_id FROM requirements WHERE spec_id = ?1 ORDER BY requirement_id",
    ),
    (
        "ResultAcceptedCandidates",
        "SELECT candidate_id FROM candidates WHERE run_id = ?1 AND state = 'ACCEPTED' ORDER BY candidate_id",
    ),
    (
        "ClosingRounds",
        "SELECT seq, payload_json FROM events WHERE kind = ?1 AND run_id = ?2 ORDER BY seq",
    ),
    (
        "ClosingClosed",
        "SELECT json_extract(payload_json, '$.round_id'), json_extract(payload_json, '$.verdict') FROM events WHERE kind = ?1 AND run_id = ?2",
    ),
    (
        "ClosingAttempts",
        "SELECT attempt_id FROM attempts WHERE task_id IN (?1, ?2) ORDER BY rowid",
    ),
    (
        "CandidateEvidence",
        "SELECT ev.evidence_id, ev.check_id, ev.outcome, (SELECT payload_json FROM events WHERE event_id = ev.evidence_id || '/evidence') FROM evidence ev WHERE ev.candidate_id = ?1 AND ev.kind = 'check' ORDER BY ev.rowid",
    ),
    (
        "CriteriaCandidate",
        "SELECT c.state, c.spec_sha256 = s.sha256, EXISTS(SELECT 1 FROM evidence e WHERE e.candidate_id = c.candidate_id AND e.outcome = 'INVALID') FROM candidates c JOIN specs s ON s.spec_id = ?2 WHERE c.candidate_id = ?3 AND c.run_id = ?1",
    ),
    (
        "CriteriaScope",
        "SELECT q.requirement_id, q.release_class = 'degradable', a.ac_id, a.check_id FROM requirements q JOIN acceptance_criteria a ON a.requirement_id = q.requirement_id AND a.spec_id = q.spec_id WHERE q.spec_id = ?1 ORDER BY q.requirement_id, a.ac_id",
    ),
    (
        "CriteriaRows",
        "SELECT x.status, e.candidate_id = x.candidate_id AND e.check_id = ?4 AND e.outcome = x.status FROM acceptance_results x LEFT JOIN evidence e ON e.evidence_id = x.evidence_id WHERE x.ac_id = ?1 AND x.spec_id = ?2 AND x.candidate_id = ?3",
    ),
    (
        "TaskRound",
        "SELECT json_extract(payload_json, '$.round_id'), coalesce(json_extract(payload_json, '$.chain_root'), json_extract(payload_json, '$.round_id')) FROM events WHERE kind = ?1 AND run_id = ?2 AND ?3 IN (json_extract(payload_json, '$.tasks.qa'), json_extract(payload_json, '$.tasks.reviewer'))",
    ),
    (
        "RefusedTasks",
        "SELECT DISTINCT json_extract(n.payload_json, '$.task_id') FROM events n WHERE n.kind = 'need_decision' AND n.run_id = ?1 AND json_extract(n.payload_json, '$.reason') IN ('local_repairs_exhausted', 'protocol_repairs_exhausted', 'reverify_exhausted') AND n.seq > coalesce((SELECT max(c.seq) FROM events c WHERE c.kind = 'repair.refusal_cleared' AND c.run_id = ?1 AND json_extract(c.payload_json, '$.task_id') = json_extract(n.payload_json, '$.task_id')), 0)",
    ),
    (
        "ReportStatus",
        "SELECT r.status, (SELECT json_extract(e.payload_json, '$.findings') FROM events e WHERE e.run_id = r.run_id AND e.kind = 'verification.report' AND json_extract(e.payload_json, '$.attempt_id') = r.attempt_id ORDER BY e.seq DESC LIMIT 1) FROM independent_reports r WHERE r.attempt_id = ?1 AND r.role = ?2 AND r.state = 'CURRENT' ORDER BY r.rowid DESC LIMIT 1",
    ),
    (
        "RunPriceKnown",
        "SELECT price_known FROM budgets WHERE scope_kind = 'run' AND scope_id = ?1 AND kind = 'usd'",
    ),
    (
        "RunCost",
        "SELECT count(*) FILTER (WHERE a.cost_usd IS NULL), COALESCE(sum(a.cost_usd), 0) FROM attempts a JOIN tasks t ON t.task_id = a.task_id WHERE t.run_id = ?1",
    ),
    (
        "QuestionBlockedTasks",
        "SELECT task_id FROM tasks WHERE run_id = ?1 AND state = 'BLOCKED' AND blocked_reason = 'NEED_DECISION' ORDER BY created_seq, task_id",
    ),
    (
        "QuestionDecision",
        "SELECT payload_json, state FROM decisions WHERE decision_id = ?1 AND run_id = ?2",
    ),
    (
        "QuestionAskedSeq",
        "SELECT min(seq) FROM events WHERE run_id = ?1 AND kind = ?2 AND json_extract(payload_json, '$.question_id') = ?3",
    ),
    (
        "QuestionClaimSeq",
        "SELECT coalesce(max(seq), 0) FROM events WHERE run_id = ?1 AND kind = 'run.blocker_claimed' AND json_extract(payload_json, '$.source') = ?2",
    ),
    (
        "RuntimeQuestion",
        "SELECT seq, event_id, payload_json FROM events WHERE run_id = ?1 AND kind = ?2 AND json_extract(payload_json, '$.reason') = ?3 ORDER BY seq DESC LIMIT 1",
    ),
    (
        "TaskRefusalQuestion",
        "SELECT seq, event_id, payload_json FROM events n WHERE run_id = ?1 AND kind = 'need_decision' AND json_extract(payload_json, '$.task_id') = ?2 AND json_extract(payload_json, '$.reason') IN ('local_repairs_exhausted', 'protocol_repairs_exhausted', 'reverify_exhausted') AND seq > coalesce((SELECT max(c.seq) FROM events c WHERE c.kind = 'repair.refusal_cleared' AND c.run_id = ?1 AND json_extract(c.payload_json, '$.task_id') = ?2), 0) ORDER BY seq DESC LIMIT 1",
    ),
    (
        "TaskQuestion",
        "SELECT seq, event_id, payload_json FROM events n WHERE run_id = ?1 AND kind = 'need_decision' AND json_extract(payload_json, '$.task_id') = ?2 AND json_extract(payload_json, '$.reason') <> 'repair_refused' ORDER BY seq DESC LIMIT 1",
    ),
    (
        "QuestionCandidateState",
        "SELECT state FROM candidates WHERE candidate_id = ?1",
    ),
    (
        "ClaimsRunState",
        "SELECT blocked_reasons_json FROM runs WHERE run_id = ?1",
    ),
    (
        "ClaimsSnapshot",
        "SELECT seq, payload_json FROM events WHERE run_id = ?1 AND kind = ?2 ORDER BY seq DESC LIMIT 1",
    ),
    (
        "ClaimsEvents",
        "SELECT kind, payload_json FROM events WHERE run_id = ?1 AND kind IN (?2, ?3) ORDER BY seq",
    ),
    (
        "PendingFirstInput",
        "SELECT EXISTS(SELECT 1 FROM outbox WHERE message_id = ?1 AND state <> 'ACKED')",
    ),
    (
        "TeamAtRevision",
        "SELECT config_json FROM team_revisions WHERE project_id = ?1 AND revision = ?2",
    ),
    (
        "TeamBindings",
        "SELECT role, agent, model, role_epoch, config_revision, session_id FROM role_bindings WHERE run_id = ?1 AND (?2 IS NULL OR role = ?2)",
    ),
    (
        "TeamVerdictCount",
        "SELECT count(*) FROM events WHERE run_id = ?1 AND kind IN (?4, ?5) AND json_extract(payload_json, '$.role') = ?2 AND json_extract(payload_json, '$.config_revision') = ?3",
    ),
    (
        "TeamLastVerdict",
        "SELECT kind, json_extract(payload_json, '$.reason'), json_extract(payload_json, '$.detail') FROM events WHERE run_id = ?1 AND kind IN (?4, ?5) AND json_extract(payload_json, '$.role') = ?2 AND json_extract(payload_json, '$.config_revision') = ?3 ORDER BY seq DESC LIMIT 1",
    ),
    (
        "ResourceLagProject",
        "SELECT project_id FROM runs WHERE run_id = ?1",
    ),
    ("TeamLatest", TEAM_REVISION_SQL),
    (
        "TeamViewBindings",
        "SELECT role, agent, model, role_epoch, config_revision, session_id, state, blocked_reason, missing_json FROM role_bindings WHERE run_id = ?1",
    ),
    (
        "SeriesLatest",
        "SELECT kind, payload_json FROM events WHERE event_id >= ?1 AND event_id < ?2 AND length(event_id) > ?3 AND substr(event_id, ?3 + 1) NOT GLOB '*[^0-9]*' ORDER BY seq DESC LIMIT 1",
    ),
    (
        "ResourceLatest",
        "SELECT payload_json FROM events WHERE run_id = ?1 AND kind = 'resource.pinned' AND json_extract(payload_json, '$.role') = ?2 AND (?3 IS NULL OR json_extract(payload_json, '$.resource_bundle_version') = ?3) ORDER BY seq DESC LIMIT 1",
    ),
    (
        "SpecAuthors",
        "WITH roles(run_id, role) AS (SELECT ?1, 'commander' UNION SELECT t.run_id, t.role FROM tasks t WHERE t.task_id IN (SELECT json_extract(payload_json, '$.task_id') FROM events INDEXED BY events_kind_seq WHERE project_id = ?2 AND kind IN ('spec.draft_completed','spec.drafting') AND json_extract(payload_json, '$.spec_sha256') = ?3)) SELECT b.session_id FROM role_bindings b JOIN roles r ON r.run_id = b.run_id AND r.role = b.role WHERE b.session_id IS NOT NULL UNION SELECT a.session_id FROM attempts a JOIN tasks t ON t.task_id = a.task_id JOIN roles r ON r.run_id = t.run_id AND r.role = t.role WHERE a.session_id IS NOT NULL UNION SELECT s.session_id FROM events e JOIN sessions s ON s.session_id = json_extract(e.payload_json, '$.session_id') JOIN roles r ON r.run_id = e.run_id AND r.role = s.role WHERE e.kind = 'session.native'",
    ),
    (
        "SpecIdentities",
        "SELECT s.agent, s.native_id FROM sessions s WHERE s.session_id = ?1 AND s.native_id IS NOT NULL UNION SELECT s.agent, json_extract(e.payload_json, '$.native_id') FROM events e JOIN sessions s ON s.session_id = json_extract(e.payload_json, '$.session_id') WHERE s.session_id = ?1 AND e.kind = 'session.native' AND json_extract(e.payload_json, '$.native_id') IS NOT NULL",
    ),
    (
        "SpecQuestions",
        "SELECT payload_json FROM events WHERE event_id = ?1 AND kind = ?2",
    ),
    ("RunSpecId", "SELECT spec_id FROM runs WHERE run_id = ?1"),
    (
        "ReadinessRevision",
        "SELECT revision, sha256 FROM specs WHERE spec_id = ?1",
    ),
    (
        "RevisionRequirements",
        "SELECT requirement_id, release_class FROM requirements WHERE spec_id = ?1 ORDER BY requirement_id",
    ),
    (
        "RevisionCriteria",
        "SELECT ac_id, body, check_id FROM acceptance_criteria WHERE spec_id = ?1 AND requirement_id = ?2 ORDER BY ac_id",
    ),
    (
        "PlanRequirements",
        "SELECT requirement_id FROM task_requirements WHERE task_id = ?1 AND spec_id = ?2 ORDER BY requirement_id",
    ),
    (
        "PlanDependencies",
        "SELECT depends_on FROM task_dependencies WHERE task_id = ?1 ORDER BY depends_on",
    ),
    (
        "PlanTaskIds",
        "SELECT DISTINCT json_extract(j.value, '$.task_id') FROM events e, json_each(json_extract(e.payload_json, '$.tasks')) j WHERE e.run_id = ?1 AND e.kind = 'plan.imported' AND json_extract(j.value, '$.task_id') IN (SELECT task_id FROM tasks WHERE run_id = ?1)",
    ),
    (
        "SpecReviewOpened",
        "SELECT project_id, payload_json FROM events WHERE kind = ?1 AND json_extract(payload_json, '$.spec_id') = ?2 ORDER BY json_extract(payload_json, '$.state') = 'CURRENT' DESC, seq DESC LIMIT 1",
    ),
    (
        "ReviewSpecDigest",
        "SELECT sha256 FROM specs WHERE spec_id = ?1",
    ),
    (
        "SpecReviewRun",
        "SELECT json_extract(payload_json, '$.run_id') FROM events WHERE event_id = ?1 AND kind = ?2",
    ),
    (
        "IndexedRequirements",
        "SELECT requirement_id,title,release_class FROM requirements WHERE spec_id=?1 ORDER BY requirement_id",
    ),
    (
        "IndexedCriteria",
        "SELECT ac_id,body,check_id FROM acceptance_criteria WHERE spec_id=?1 AND requirement_id=?2 ORDER BY ac_id",
    ),
    (
        "TraceRun",
        "SELECT r.spec_id, s.revision, s.sha256 FROM runs r LEFT JOIN specs s ON s.spec_id = r.spec_id WHERE r.run_id = ?1",
    ),
    (
        "TraceLatestCandidate",
        "SELECT c.candidate_id, c.spec_sha256, coalesce((SELECT max(e.seq) FROM events e WHERE e.run_id = c.run_id AND e.kind = 'candidate.frozen' AND json_extract(e.payload_json, '$.candidate_id') = c.candidate_id), 0) AS frozen FROM candidates c WHERE c.run_id = ?1 ORDER BY frozen DESC, c.rowid DESC LIMIT 1",
    ),
    (
        "TraceCandidates",
        "SELECT candidate_id, state FROM candidates WHERE run_id = ?1 ORDER BY rowid",
    ),
    (
        "TraceEvidence",
        "SELECT e.evidence_id, e.candidate_id, e.check_id, e.outcome FROM evidence e LEFT JOIN candidates c ON c.candidate_id = e.candidate_id LEFT JOIN attempts p ON p.attempt_id = e.attempt_id LEFT JOIN tasks t ON t.task_id = p.task_id WHERE c.run_id = ?1 OR (c.candidate_id IS NULL AND t.run_id = ?1) ORDER BY e.rowid",
    ),
    (
        "TraceResults",
        "SELECT a.ac_id, s.revision, a.candidate_id, a.evidence_id, a.status FROM acceptance_results a JOIN specs s ON s.spec_id = a.spec_id LEFT JOIN candidates c ON c.candidate_id = a.candidate_id LEFT JOIN evidence e ON e.evidence_id = a.evidence_id LEFT JOIN attempts p ON p.attempt_id = e.attempt_id LEFT JOIN tasks t ON t.task_id = p.task_id WHERE c.run_id = ?1 OR (c.candidate_id IS NULL AND t.run_id = ?1) ORDER BY a.rowid",
    ),
    (
        "TraceTasks",
        "SELECT t.task_id, (SELECT json_group_array(requirement_id) FROM (SELECT DISTINCT requirement_id FROM task_requirements q WHERE q.task_id = t.task_id ORDER BY requirement_id)) FROM tasks t WHERE t.run_id = ?1 ORDER BY t.created_seq, t.task_id",
    ),
    (
        "BaselineUnsettled",
        "SELECT e.run_id, e.event_id, json_extract(e.payload_json, '$.pid'), json_extract(e.payload_json, '$.boot_id'), json_extract(e.payload_json, '$.process_start_id'), json_extract(e.payload_json, '$.log') FROM events e WHERE e.kind = ?1 AND (?2 IS NULL OR e.project_id = ?2) AND (?3 IS NULL OR e.run_id = ?3) AND NOT EXISTS (SELECT 1 FROM events x WHERE x.kind = ?4 AND x.run_id = e.run_id AND json_extract(x.payload_json, '$.process') = e.event_id) ORDER BY e.seq",
    ),
    (
        "BaselineTestsAsked",
        "SELECT EXISTS (SELECT 1 FROM events WHERE run_id = ?1 AND (event_id = ?2 OR (kind = 'question.answered' AND json_extract(payload_json, '$.question_id') = ?2)))",
    ),
    (
        "BaselineTestEvent",
        "SELECT payload_json FROM events WHERE event_id = ?1",
    ),
    (
        "BaselineCandidate",
        "SELECT c.candidate_id FROM candidates c WHERE c.run_id = ?1 ORDER BY coalesce((SELECT max(e.seq) FROM events e WHERE e.run_id = c.run_id AND e.kind = 'candidate.frozen' AND json_extract(e.payload_json, '$.candidate_id') = c.candidate_id), 0) DESC, c.rowid DESC LIMIT 1",
    ),
    (
        "BaselineEvidence",
        "SELECT a.path FROM evidence e JOIN artifacts a ON a.artifact_id = e.artifact_id WHERE e.candidate_id = ?1 ORDER BY e.rowid",
    ),
    (
        "RunSnapshot",
        "SELECT run_id, project_id, state, mode, revision, resume_state, blocked_reason FROM runs WHERE run_id = ?1",
    ),
    (
        "DegradedTracking",
        "SELECT json_extract(payload_json, '$.attempt_id'), coalesce(json_extract(payload_json, '$.reason'), '') FROM events WHERE run_id = ?1 AND kind = 'attempt.tracking' AND json_extract(payload_json, '$.tracking') = 'proc' ORDER BY seq",
    ),
    (
        "RunLiveAttempts",
        "SELECT a.attempt_id FROM attempts a JOIN tasks t ON t.task_id = a.task_id WHERE t.run_id = ?1 AND a.state IN ('PREPARED', 'STARTING', 'RUNNING') ORDER BY a.attempt_id",
    ),
    (
        "ActivityLatestRoundWaited",
        "SELECT r.seq, r.created_at, t.role FROM (SELECT seq, payload_json, created_at FROM events WHERE run_id = ?1 AND kind = 'schedule.round' AND seq <= ?2 ORDER BY seq DESC LIMIT 1) r, json_each(r.payload_json, '$.waited') JOIN tasks t ON t.task_id = json_each.value",
    ),
    (
        "ActivityLatestRunWaiting",
        "SELECT r.seq, r.created_at, t.role FROM (SELECT seq, payload_json, created_at FROM events WHERE run_id = ?1 AND kind = 'run.waiting' AND seq <= ?2 ORDER BY seq DESC LIMIT 1) r, json_each(r.payload_json, '$.waiting') JOIN tasks t ON t.task_id = json_each.value",
    ),
    (
        "ActivityBindingWindow",
        "SELECT w.seq, e.kind, e.payload_json, e.created_at FROM (SELECT i.seq FROM ui_event_index i INDEXED BY ui_events_binding_seq WHERE i.generation = ?1 AND i.run_id = ?4 AND i.role = ?2 AND i.role_epoch = ?5 AND i.seq <= ?3 ORDER BY i.seq DESC LIMIT 256) w JOIN events e ON e.seq = w.seq ORDER BY w.seq",
    ),
    (
        "ActivityInFlight",
        "SELECT t.role, a.role_epoch, a.state, a.pid, a.resolved_model, a.attempt_id FROM tasks t JOIN attempts a ON a.task_id = t.task_id WHERE t.run_id = ?1 AND t.state IN ('LEASED', 'RUNNING') AND a.state IN ('PREPARED', 'STARTING', 'RUNNING')",
    ),
    (
        "ActivityLatestSessionModel",
        "WITH matched AS MATERIALIZED (SELECT w.role_epoch, w.resolved_model, w.attempt_id FROM (SELECT role_epoch, resolved_model, attempt_id FROM attempts WHERE session_id = ?4 ORDER BY rowid DESC LIMIT 1) w JOIN attempt_bindings s ON s.attempt_id=w.attempt_id WHERE s.run_id=?1 AND s.role=?2 AND w.role_epoch = ?3) SELECT * FROM matched UNION ALL SELECT * FROM (SELECT a.role_epoch, a.resolved_model, a.attempt_id FROM attempt_bindings b JOIN attempts a ON a.attempt_id=b.attempt_id WHERE b.run_id=?1 AND b.role=?2 AND b.role_epoch=?3 ORDER BY b.seq DESC LIMIT 1) fallback WHERE NOT EXISTS (SELECT 1 FROM matched)",
    ),
    (
        "IssueCandidateOrder",
        "SELECT json_extract(payload_json, '$.candidate_id'), min(seq) FROM events WHERE run_id = ?1 AND kind = 'candidate.frozen' GROUP BY 1",
    ),
    (
        "IssueVetoes",
        "SELECT DISTINCT ev.candidate_id FROM evidence ev JOIN candidates c ON c.candidate_id = ev.candidate_id WHERE c.run_id = ?1 AND ev.outcome = 'INVALID'",
    ),
    (
        "IssueObservations",
        "SELECT event_id, kind, payload_json FROM events WHERE run_id = ?1 AND (kind = ?2 OR (kind = 'issue.opened' AND json_extract(payload_json, '$.source') = 'change_request')) ORDER BY seq",
    ),
    (
        "IssueAcceptanceRows",
        "SELECT ar.ac_id, ar.candidate_id, ar.status, ar.reason, coalesce(s.sha256 = c.spec_sha256, 0), coalesce((SELECT r.release_class FROM acceptance_criteria a JOIN requirements r ON r.requirement_id = a.requirement_id AND r.spec_id = a.spec_id WHERE a.ac_id = ar.ac_id AND a.spec_id = ar.spec_id), '') = 'degradable', (SELECT payload_json FROM events WHERE event_id = ar.evidence_id || '/evidence') FROM acceptance_results ar JOIN candidates c ON c.candidate_id = ar.candidate_id LEFT JOIN specs s ON s.spec_id = ar.spec_id WHERE c.run_id = ?1 ORDER BY ar.rowid",
    ),
    (
        "RunIssues",
        "SELECT i.issue_id, coalesce(i.candidate_id, ''), i.fingerprint, i.state, (SELECT e.payload_json FROM events e WHERE e.run_id = i.run_id AND e.kind = 'issue.opened' AND json_extract(e.payload_json, '$.issue_id') = i.issue_id ORDER BY e.seq LIMIT 1) FROM issues i WHERE i.run_id = ?1 ORDER BY i.issue_id",
    ),
    (
        "ProgressTaskRequirements",
        "SELECT DISTINCT q.requirement_id FROM task_requirements q JOIN tasks t ON t.task_id = q.task_id WHERE t.run_id = ?1",
    ),
    (
        "PreviousSpec",
        "SELECT spec_id FROM specs WHERE project_id = ?1 AND revision < ?2 ORDER BY revision DESC LIMIT 1",
    ),
    (
        "StatusBlockedTasks",
        "SELECT count(*) FROM tasks WHERE run_id = ?1 AND state = 'BLOCKED'",
    ),
    (
        "StatusRunTimes",
        "SELECT created_at, deadline_at FROM runs WHERE run_id = ?1",
    ),
    (
        "StatusBudgetRisks",
        "SELECT seq, payload_json, created_at FROM events WHERE run_id = ?1 AND kind = 'budget.risk' AND seq <= ?2 ORDER BY seq DESC LIMIT 8",
    ),
    (
        "StatusProjectRepo",
        "SELECT repo_path FROM projects WHERE project_id = ?1",
    ),
    (
        "StatusLastAcceptedCandidate",
        "SELECT c.candidate_id, c.spec_sha256 FROM events e JOIN candidates c ON c.candidate_id = json_extract(e.payload_json, '$.candidate_id') AND c.run_id = e.run_id WHERE e.run_id = ?1 AND e.kind = 'candidate.accepted' AND e.seq <= ?2 ORDER BY e.seq DESC LIMIT 1",
    ),
    (
        "StatusSpecBySha",
        "SELECT spec_id, revision FROM specs WHERE project_id = ?1 AND sha256 = ?2 ORDER BY revision DESC LIMIT 1",
    ),
    (
        "StatusSpecTaskRequirements",
        "SELECT DISTINCT q.requirement_id FROM task_requirements q JOIN tasks t ON t.task_id = q.task_id WHERE t.run_id = ?1 AND q.spec_id = ?2",
    ),
    (
        "StatusCandidateAcRows",
        "SELECT ar.ac_id, ar.status, e.candidate_id = ar.candidate_id AND e.outcome = ar.status AND a.artifact_id IS NOT NULL FROM acceptance_results ar LEFT JOIN evidence e ON e.evidence_id = ar.evidence_id LEFT JOIN artifacts a ON a.artifact_id = e.artifact_id WHERE ar.candidate_id = ?1 AND ar.spec_id = ?2 ORDER BY ar.rowid",
    ),
    (
        "BudgetAmounts",
        "SELECT kind,limit_value,used_value,reserved_value,price_known FROM budgets WHERE scope_kind=?1 AND scope_id=?2 ORDER BY kind",
    ),
    (
        "BaselineUnsettledOfRun",
        "SELECT e.run_id, e.event_id, json_extract(e.payload_json, '$.pid'), json_extract(e.payload_json, '$.boot_id'), json_extract(e.payload_json, '$.process_start_id'), json_extract(e.payload_json, '$.log') FROM events e WHERE e.run_id = ?1 AND e.kind = ?2 AND NOT EXISTS (SELECT 1 FROM events x WHERE x.kind = ?3 AND x.run_id = e.run_id AND json_extract(x.payload_json, '$.process') = e.event_id) ORDER BY e.seq",
    ),
    (
        "Watermark",
        "SELECT coalesce((SELECT seq FROM events WHERE seq <= 9223372036854775807 ORDER BY seq DESC LIMIT 1),0)",
    ),
    (
        "UiRunSpec",
        "SELECT s.spec_id, s.revision, s.sha256 FROM runs r JOIN specs s ON s.spec_id = r.spec_id WHERE r.run_id = ?1",
    ),
    (
        "UiProjectBaselineAtH",
        "SELECT run_id, candidate_id, git_commit, accepted_seq FROM ui_project_baseline_facts WHERE generation = ?1 AND project_id = ?2 AND seq <= ?3 ORDER BY seq DESC LIMIT 1",
    ),
    (
        "UiRunBaselineUnsettledAtH",
        "SELECT unsettled_count FROM ui_run_baseline_process_facts WHERE generation = ?1 AND run_id = ?2 AND seq <= ?3 ORDER BY seq DESC LIMIT 1",
    ),
    (
        "UiRunLastActivityAtH",
        "SELECT f.seq, e.kind, e.payload_json, e.created_at FROM ui_run_last_activity_facts f JOIN events e ON e.seq = f.seq WHERE f.generation = ?1 AND f.run_id = ?2 AND f.current = 1 AND f.seq <= ?3 ORDER BY f.seq DESC LIMIT 1",
    ),
    (
        "UiEventPayloadAtH",
        "SELECT payload_json FROM events WHERE event_id = ?1 AND seq <= ?2",
    ),
    (
        "TaskRework",
        "SELECT i.seq,e.event_id,e.run_id,e.kind,e.payload_json FROM ui_event_index i INDEXED BY ui_events_task_kind_h JOIN events e ON e.seq=i.seq WHERE i.generation=?1 AND i.task_id=?2 AND i.kind=?3 AND i.seq>?4 AND i.seq<=?5 ORDER BY i.seq DESC LIMIT 1",
    ),
    (
        "TaskWorkOf",
        "SELECT i.seq,e.event_id,e.run_id,e.kind,e.payload_json FROM ui_event_index i INDEXED BY ui_events_task_kind_h JOIN events e ON e.seq=i.seq WHERE i.generation=?1 AND i.task_id=?2 AND i.kind=?3 AND i.seq>?4 AND i.seq<=?5 ORDER BY i.seq ASC LIMIT 1",
    ),
    (
        "TaskStateAtH",
        "SELECT task_id,state,running_count,running_attempt_id,rank_known,started_sec,started_ns FROM ui_task_facts WHERE generation=?1 AND task_id=?2 AND seq<=?3 ORDER BY seq DESC LIMIT 1",
    ),
    (
        "TaskWinnerAtH",
        "SELECT task_id FROM ui_run_winner_facts WHERE generation=?1 AND run_id=?2 AND seq<=?3 ORDER BY seq DESC LIMIT 1",
    ),
    (
        "ImmutableTaskMeta",
        "SELECT run_id,role,writer,kind,created_seq FROM tasks WHERE task_id=?1",
    ),
    (
        "ModePending",
        "SELECT seq, payload_json FROM events INDEXED BY events_run_kind WHERE run_id = ?1 AND kind = 'run.mode_change_pending' AND seq > (SELECT coalesce(max(seq), 0) FROM events INDEXED BY events_run_kind WHERE run_id = ?1 AND kind = 'run.mode_changed') ORDER BY seq DESC LIMIT 1",
    ),
    (
        "ServingGeneration",
        "SELECT generation,indexed_through,target_watermark,index_ready FROM ui_index_generations INDEXED BY ui_one_active_generation WHERE active=1 AND index_ready=1 AND access_version=5",
    ),
    (
        "ActiveRoles",
        "SELECT t.role, a.role_epoch, a.attempt_id FROM tasks t JOIN attempts a ON a.task_id=t.task_id JOIN role_bindings b ON b.run_id=t.run_id AND b.role=t.role AND b.role_epoch=a.role_epoch WHERE t.run_id=?1 AND t.state='RUNNING' AND a.state='RUNNING' ORDER BY t.role, a.attempt_id",
    ),
];

fn first_keyword(sql: &str) -> String {
    sql.split(|c: char| !c.is_ascii_alphabetic())
        .find(|word| !word.is_empty())
        .unwrap_or("")
        .to_ascii_uppercase()
}

/// Independent expected text: neither the named inventory nor the stream oracle reads product SQL.
fn snapshot_sql(name: &str) -> Result<String, String> {
    READ_SQL_SNAPSHOT
        .iter()
        .find(|(key, _)| *key == name)
        .map(|(_, text)| (*text).to_owned())
        .ok_or_else(|| format!("{name}: snapshot lookup failed"))
}

fn inventory_sql(read: &Read) -> Result<String, String> {
    snapshot_sql(read.stmt)
}

#[test]
fn cr046_typed_lists_are_the_read_registry() {
    let names = debug_get_run_sql_names();
    let inventory: Vec<&str> = INVENTORY.iter().map(|read| read.stmt).collect();
    let wrong = super::s3_registry::registry_problems(
        &names,
        debug_get_run_sql,
        &inventory,
        OUTSIDE_INVENTORY,
        CONDITIONAL_READS,
        READ_SQL_SNAPSHOT,
    );
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// CR046I-300 (DC-CR046c, DC-CR046d item 2): the statement trace of the one getRun on its read
/// connection, from just before its read transaction began until just after it ended.
/// - exactly one transaction: the first statement is `BEGIN`, the last ends it (`COMMIT`, `END`
///   or `ROLLBACK`), and no other statement is transaction control;
/// - the H read is the first statement inside it;
/// - every other statement inside it is a read: it starts with `SELECT` (or a `WITH` without a
///   write), so no `PRAGMA`/`ATTACH`/`DETACH`/`VACUUM`, no `SAVEPOINT`/`RELEASE` and no write;
/// - every named read of the inventory runs inside it, in inventory order (its exact text);
///   other getRun SELECTs may come in between;
/// - every registered statement prepared during the getRun was prepared, and so runs, on this
///   connection: a named read that also runs on another connection is not in this trace.
fn one_read_transaction(traces: &[DebugGetRunTrace]) -> Result<(), String> {
    let [trace] = traces else {
        // DCF35-INT-1: the host traces each read its getRun makes, so a read outside the
        // projection's transaction is a trace of its own.
        return Err(format!(
            "expected one observed getRun, got {} reads: {:?}",
            traces.len(),
            traces
                .iter()
                .map(|trace| &trace.statements)
                .collect::<Vec<_>>()
        ));
    };
    let mut wrong = transaction_shape(trace);
    let statements: &[String] = &trace.statements;
    let inner = statements
        .get(1..statements.len().saturating_sub(1))
        .unwrap_or(&[]);
    let mut at = 0;
    for read in INVENTORY {
        let sql = inventory_sql(read)?;
        match inner[at..].iter().position(|statement| *statement == sql) {
            Some(found) => at += found + 1,
            None => wrong.push(format!(
                "{} {} does not run inside the transaction after the reads before it",
                read.key, read.stmt
            )),
        }
    }
    let registered: Vec<&str> = INVENTORY
        .iter()
        .filter(|read| debug_registered_sql(read.stmt).is_some())
        .map(|read| read.stmt)
        .collect();
    let prepared: Vec<&str> = trace
        .prepared
        .iter()
        .map(|(name, _)| name.as_str())
        .collect();
    let mut from = 0;
    for name in &registered {
        match prepared[from..].iter().position(|seen| seen == name) {
            Some(found) => from += found + 1,
            None => wrong.push(format!("{name} was not prepared during the getRun")),
        }
    }
    for (name, connection) in &trace.prepared {
        if *connection != trace.connection {
            wrong.push(format!(
                "{name} prepared on connection {connection:#x}, not the traced {:#x}",
                trace.connection
            ));
        }
    }
    if wrong.is_empty() {
        Ok(())
    } else {
        Err(format!("trace: {}", wrong.join("; ")))
    }
}

/// The first four items of [`one_read_transaction`] on one trace, for a getRun whose state
/// skips some named reads (DC-CR046e matrix variants): one read transaction, H first, reads
/// only. The problems found, empty when none.
fn transaction_shape(trace: &DebugGetRunTrace) -> Vec<String> {
    // Exact text (DC-CR046f item 3): no statement is normalised before it is compared.
    let statements: &[String] = &trace.statements;
    let mut wrong = Vec::new();
    let control = |sql: &str| {
        matches!(
            first_keyword(sql).as_str(),
            "BEGIN" | "COMMIT" | "END" | "ROLLBACK" | "SAVEPOINT" | "RELEASE"
        )
    };
    let controls: Vec<(usize, &String)> = statements
        .iter()
        .enumerate()
        .filter(|(_, sql)| control(sql))
        .collect();
    let ends = statements.last().map(|sql| first_keyword(sql));
    if statements.len() < 3
        || first_keyword(&statements[0]) != "BEGIN"
        || !matches!(ends.as_deref(), Some("COMMIT" | "END" | "ROLLBACK"))
        || controls.len() != 2
    {
        wrong.push(format!(
            "not exactly one read transaction: transaction control {controls:?} in {} statements",
            statements.len()
        ));
    }
    let inner = statements
        .get(1..statements.len().saturating_sub(1))
        .unwrap_or(&[]);
    if inner.first().map(String::as_str) != Some(H_SQL) {
        wrong.push(format!(
            "the first statement inside the transaction is not H: {:?}",
            inner.first()
        ));
    }
    for sql in inner {
        let keyword = first_keyword(sql);
        let write = sql.split(|c: char| !c.is_ascii_alphabetic()).any(|word| {
            matches!(
                word.to_ascii_uppercase().as_str(),
                "INSERT" | "UPDATE" | "DELETE" | "REPLACE"
            )
        });
        if !(keyword == "SELECT" || (keyword == "WITH" && !write)) {
            wrong.push(format!("not a read inside the transaction: {sql}"));
        }
    }
    wrong
}

/// getRun's reads outside the inventory, by variant name resolved through the snapshot, with
/// the function that runs each. `whole_stream` checks set membership: every statement in the
/// one-H read transaction is a named inventory read or one of these SQL texts, and each listed
/// text runs at least once (M4T06S2-701). It does not compare order, and it does not compare how
/// many times a text runs. One getRun repeats some of these statements (once per binding, role or
/// event); those repeats share one `(function, variant)` pair, which the list records once.
/// Entries that share one SQL text are not distinguished. Coverage is still per component, not
/// per statement's own inputs (ADR-041 C46-10 limit 5, CR046F7-01): B-post changes the component
/// values these reads feed, and there is no per-statement S1/S2 row self-check and no
/// per-statement proof that that statement's rows reach the output. A same-text statement moved
/// to another connection, while this connection still runs the listed text, stays green.
/// `variant_stream` is the same set membership, plus "that variant's conditional read runs at
/// least once". Made from the trace of the one-H fixture's getRun.
const OUTSIDE_INVENTORY: &[(&str, &str)] = &[
    (
        "activity_projection.rs binding_window",
        "ActivityBindingWindow",
    ),
    ("activity_projection.rs in_flight", "ActivityInFlight"),
    (
        "activity_projection.rs latest_session_model",
        "ActivityLatestSessionModel",
    ),
    (
        "activity_projection.rs load (latest run.waiting)",
        "ActivityLatestRunWaiting",
    ),
    (
        "activity_projection.rs load (latest schedule.round)",
        "ActivityLatestRoundWaited",
    ),
    ("baseline.rs record_tests", "ResourceLagProject"),
    ("team.rs bind_session", "ResourceLagProject"),
    ("team.rs lag_scope", "ResourceLagProject"),
    ("baseline.rs regression", "BaselineEvidence"),
    ("baseline.rs regression", "BaselineCandidate"),
    ("baseline.rs regression", "BaselineTestEvent"),
    ("baseline.rs tests_waiting", "BaselineTestEvent"),
    ("baseline.rs uncommitted", "BaselineTestEvent"),
    ("closing.rs row_of_evidence", "BaselineTestEvent"),
    ("baseline.rs tests_asked", "BaselineTestsAsked"),
    ("baseline.rs unsettled", "BaselineUnsettledOfRun"),
    ("blockers.rs load", "ClaimsSnapshot"),
    ("blockers.rs load", "ClaimsRunState"),
    ("blockers.rs recorded", "ClaimsRunState"),
    ("budget_view.rs rows", "BudgetAmounts"),
    ("closing.rs closed", "ClosingClosed"),
    ("closing.rs evidence_where", "CandidateEvidence"),
    ("closing.rs rounds", "ClosingRounds"),
    ("commands.rs attempt_event", "SpecQuestions"),
    ("readiness.rs spec_questions", "SpecQuestions"),
    ("commands.rs degraded_tracking", "DegradedTracking"),
    (
        "commands.rs run_live_attempts (batch1 DCF35-INT-1: base and every matrix variant; which held proofs proof_held keeps)",
        "RunLiveAttempts",
    ),
    ("commands.rs run_projection", "ActiveRoles"),
    ("commands.rs snapshot_rows", "RunSnapshot"),
    ("context.rs reverification", "ResourceLatest"),
    ("decide.rs answered", "ResourceLatest"),
    ("modes.rs pending", "ModePending"),
    ("modes.rs pending", "ResourceLatest"),
    ("resources.rs latest", "ResourceLatest"),
    ("staffing.rs exclusions_of", "ResourceLatest"),
    ("handover.rs first_input_pending", "PendingFirstInput"),
    ("issues.rs issues", "RunIssues"),
    ("issues.rs world", "IssueVetoes"),
    ("issues.rs world", "IssueObservations"),
    ("issues.rs world", "IssueCandidateOrder"),
    ("questions.rs open", "QuestionBlockedTasks"),
    ("questions.rs runtime", "RuntimeQuestion"),
    ("readiness.rs plan", "PlanDependencies"),
    ("readiness.rs plan", "PlanRequirements"),
    ("readiness.rs plan_ids", "PlanTaskIds"),
    ("readiness.rs review", "SpecReviewOpened"),
    ("readiness.rs revision", "RevisionCriteria"),
    ("readiness.rs revision", "RevisionRequirements"),
    ("readiness.rs revision", "ReadinessRevision"),
    ("readiness.rs run_questions", "RunSpecId"),
    ("readiness.rs run_readiness", "RunSpecId"),
    (
        "requirement_progress.rs previous_requirement_ids",
        "PreviousSpec",
    ),
    (
        "requirement_progress.rs task_requirement_ids",
        "ProgressTaskRequirements",
    ),
    ("results.rs view", "ResultRun"),
    ("results.rs view", "ResultRequirements"),
    ("results.rs view", "ResultAcceptedCandidates"),
    ("stall.rs recovery_owed", "ResultAcceptedCandidates"),
    ("retry.rs run_cost", "RunCost"),
    ("retry.rs run_cost", "RunPriceKnown"),
    ("series.rs latest", "SeriesLatest"),
    ("snapshot.rs candidates", "SnapshotCandidates"),
    ("snapshot.rs rows", "SnapshotRows"),
    ("snapshot.rs run_spec", "SnapshotRunSpec"),
    ("snapshot.rs scenario_checks", "ScenarioChecks"),
    ("snapshot.rs scope", "SnapshotScope"),
    ("snapshot.rs standing", "SnapshotStanding"),
    ("snapshot.rs view_in", "SnapshotSpecDigest"),
    ("spec.rs indexed", "IndexedCriteria"),
    ("spec.rs indexed", "IndexedRequirements"),
    ("stall.rs progress", "TraceCandidates"),
    ("trace.rs export", "TraceCandidates"),
    ("status_projection.rs blocked_tasks", "StatusBlockedTasks"),
    ("status_projection.rs budget_risks", "StatusBudgetRisks"),
    (
        "status_projection.rs last_accepted",
        "StatusLastAcceptedCandidate",
    ),
    ("status_projection.rs project_repo", "StatusProjectRepo"),
    ("status_projection.rs run_times", "StatusRunTimes"),
    ("team.rs at_revision", "TeamAtRevision"),
    ("team.rs bound", "TeamBindings"),
    ("team.rs view", "TeamViewBindings"),
    ("trace.rs export", "TraceResults"),
    ("trace.rs export", "TraceLatestCandidate"),
    ("trace.rs export", "TraceEvidence"),
    ("trace.rs export", "TraceRun"),
    ("trace.rs tasks", "TraceTasks"),
];

/// The whole statement stream of the one observed getRun (already `one_read_transaction`): inside
/// its read transaction every statement is a named read of the inventory or listed in
/// `OUTSIDE_INVENTORY`, and every listed text runs at least once. Order is not compared, and a
/// listed text run again still passes (M4T06S2-701): one getRun repeats some listed statements,
/// and a repeated run shares one `(function, variant)` pair. Shared SQL texts are not attributed
/// to one function. `variant_stream` uses the same set membership.
fn whole_stream(traces: &[DebugGetRunTrace]) -> Result<(), String> {
    let [trace] = traces else {
        return Err(format!(
            "expected one observed getRun, got {}",
            traces.len()
        ));
    };
    let statements = &trace.statements;
    let inner = statements
        .get(1..statements.len().saturating_sub(1))
        .unwrap_or(&[]);
    let named: BTreeSet<String> = INVENTORY
        .iter()
        .map(inventory_sql)
        .collect::<Result<_, _>>()?;
    let listed: BTreeSet<String> = OUTSIDE_INVENTORY
        .iter()
        .map(|(_, name)| snapshot_sql(name))
        .collect::<Result<_, _>>()?;
    let mut wrong = Vec::new();
    if super::s3_registry::outside_duplicates(OUTSIDE_INVENTORY) {
        wrong.push("a (function, variant) is listed twice outside the inventory".to_owned());
    }
    for (function, name) in OUTSIDE_INVENTORY {
        let sql = snapshot_sql(name)?;
        if named.contains(&sql) {
            wrong.push(format!(
                "{function}: listed outside the inventory but named in it: {sql:?}"
            ));
        }
        if !inner.iter().any(|ran| ran == &sql) {
            wrong.push(format!(
                "{function}: listed but not run by this getRun: {sql:?}"
            ));
        }
    }
    let unlisted: BTreeSet<&str> = inner
        .iter()
        .map(String::as_str)
        .filter(|sql| !named.contains(*sql) && !listed.contains(*sql))
        .collect();
    for sql in unlisted {
        wrong.push(format!(
            "a statement in getRun's read transaction neither named in the inventory nor listed: {sql:?}"
        ));
    }
    if wrong.is_empty() {
        Ok(())
    } else {
        Err(format!("whole stream: {}", wrong.join("; ")))
    }
}

/// DC-CR046e item 2: the conditional branches of getRun's read path (function and condition, with
/// the file:line of the read) and the matrix variant that enters each. Made by reading the getRun
/// call graph from `commands::run_projection`; a reviewer checks it against the code. hoh-core's
/// `cr046e_get_run_statement_texts_are_listed` fails on a statement text of the chain in no list
/// (DC-CR046e amendments); a new condition around an existing read is not detected statically
/// (ADR-041, M4-T06 S3 fix1 limit). Every branch has a variant: no `none:` entry is left (fix3,
/// M4T06S3-302: the producers reach each in a fixture).
const BRANCHES: &[(&str, &str, &str)] = &[
    (
        "issues.rs:713 world acceptance rows",
        "issues.rs:795-798 judged: an Issue whose issue.opened names source acceptance",
        "issue",
    ),
    (
        "decide.rs:1167/1189/1203 criteria_satisfied",
        "results.rs:569-577 view: each ACCEPTED candidate of the Run",
        "accepted",
    ),
    (
        "closing.rs:165 attempts, reports.rs:573 report_status, snapshot.rs:316 claimed, snapshot.rs:506 reports",
        "snapshot.rs:306, 503-527: a verification round on the current candidate",
        "round",
    ),
    (
        "requirement_progress.rs:23-31 load early return",
        "the Run has no approved spec",
        "no_spec",
    ),
    (
        "requirement_progress.rs:139 previous_requirement_ids requirements",
        "the spec has an earlier revision in the project",
        "rev2",
    ),
    (
        "snapshot.rs view_in (None, _) and standing",
        "no current candidate of the spec digest; an INVALID evidence",
        "stale",
    ),
    (
        "questions.rs:261-270 open -> verification.rs:656 refused, questions.rs:492 task_question (latest need_decision), verification.rs:578 round_of_task",
        "a task BLOCKED NEED_DECISION",
        "question",
    ),
    (
        "questions.rs:482 task_question (latest refusal)",
        "questions.rs:476, 480: the task is in verification::refused (an exhausted-repair need_decision, no later repair.refusal_cleared)",
        "refused",
    ),
    (
        "questions.rs:528 task_question candidate state",
        "questions.rs:516-525: a Source reason and closing::current finds a round naming the task",
        "source_round",
    ),
    (
        "blockers.rs:142-150 load replay",
        "blockers.rs:85-140: no claim event of the Run carries its open-claims snapshot (every matrix Run but the base)",
        "no_spec",
    ),
    (
        "ui_projection.rs read_in_tx rebuilding, activity_projection.rs load rebuilding",
        "no serving generation covers H",
        "rebuild",
    ),
    (
        "team.rs:465/474 verdicts",
        "team.rs:1378: a member at an older config revision whose config changed",
        "team_change",
    ),
    (
        "questions.rs:345 commander, questions.rs:397/407 asked_seq",
        "questions.rs:237: a Run claim commander:<decision> NEED_DECISION (asked_seq's second read: a request without its question.asked)",
        "commander",
    ),
    (
        "readiness.rs:264/310 review, spec_review.rs:775/804 authors, identities_of",
        "readiness.rs:248-258: a spec review report of the Run's revision",
        "spec_review",
    ),
    (
        "status_projection.rs last_accepted (spec_by_sha, spec_task_requirements, candidate_ac_rows)",
        "status_projection.rs: a candidate.accepted event at seq <= H",
        "accepted",
    ),
];

/// Statements that only a matrix variant runs: the function, the variant and the exact text the
/// statement trace reports. `OUTSIDE_INVENTORY` stays the base fixture's stream. A `none: ` variant
/// is a statement no variant runs, with the reason (DC-CR046e amendment (b)); hoh-core's
/// `cr046e_get_run_statement_texts_are_listed` keeps every getRun statement text in one of the lists.
const CONDITIONAL_READS: &[(&str, &str, &str)] = &[
    ("blockers.rs load (replay)", "no_spec", "ClaimsEvents"),
    ("closing.rs attempts", "round", "ClosingAttempts"),
    (
        "decide.rs criteria_satisfied",
        "accepted",
        "CriteriaCandidate",
    ),
    ("decide.rs criteria_satisfied", "accepted", "CriteriaScope"),
    ("decide.rs criteria_satisfied", "accepted", "CriteriaRows"),
    (
        "issues.rs world (acceptance rows, M4T06S3-101)",
        "issue",
        "IssueAcceptanceRows",
    ),
    (
        "questions.rs asked_seq (a Commander question's ask)",
        "commander",
        "QuestionAskedSeq",
    ),
    (
        "questions.rs asked_seq (its claim)",
        "commander",
        "QuestionClaimSeq",
    ),
    ("questions.rs commander", "commander", "QuestionDecision"),
    (
        "questions.rs task_question (candidate state, M4T06S3-201)",
        "source_round",
        "QuestionCandidateState",
    ),
    ("questions.rs task_question", "question", "TaskQuestion"),
    (
        "questions.rs task_question (latest refusal, M4T06S3-202)",
        "refused",
        "TaskRefusalQuestion",
    ),
    (
        "readiness.rs review (its revision's digest)",
        "spec_review",
        "ReviewSpecDigest",
    ),
    (
        "readiness.rs review (the review's Run)",
        "spec_review",
        "SpecReviewRun",
    ),
    ("reports.rs report_status", "round", "ReportStatus"),
    ("snapshot.rs claimed", "round", "SnapshotClaimed"),
    ("snapshot.rs reports", "round", "SnapshotTaskState"),
    ("spec_review.rs authors", "spec_review", "SpecAuthors"),
    (
        "spec_review.rs identities_of",
        "spec_review",
        "SpecIdentities",
    ),
    (
        "status_projection.rs candidate_ac_rows",
        "accepted",
        "StatusCandidateAcRows",
    ),
    (
        "status_projection.rs spec_by_sha",
        "accepted",
        "StatusSpecBySha",
    ),
    (
        "status_projection.rs spec_task_requirements",
        "accepted",
        "StatusSpecTaskRequirements",
    ),
    (
        "team.rs verdicts (count)",
        "team_change",
        "TeamVerdictCount",
    ),
    ("team.rs verdicts (last)", "team_change", "TeamLastVerdict"),
    ("verification.rs refused", "question", "RefusedTasks"),
    ("verification.rs round_of_task", "question", "TaskRound"),
];

/// One DC-CR046e matrix variant's getRun stream: nothing in it neither named nor listed (base,
/// outside or conditional), and every conditional read of this variant runs in it. Same bound as
/// `whole_stream` (M4T06S2-701): set membership plus "that variant's conditional read runs at
/// least once". Order and repeat counts are not compared.
fn variant_stream(variant: &str, trace: &DebugGetRunTrace) -> Result<Vec<String>, String> {
    let inner = trace
        .statements
        .get(1..trace.statements.len().saturating_sub(1))
        .unwrap_or(&[]);
    let names: Vec<&str> = INVENTORY.iter().map(|read| read.stmt).collect();
    let named = super::s3_registry::variant_inventory(&names, snapshot_sql)?;
    let listed: BTreeSet<String> = OUTSIDE_INVENTORY
        .iter()
        .map(|(_, name)| *name)
        .chain(CONDITIONAL_READS.iter().map(|(_, _, name)| *name))
        .map(snapshot_sql)
        .collect::<Result<_, _>>()?;
    let mut wrong = Vec::new();
    for (function, of, name) in CONDITIONAL_READS {
        let sql = snapshot_sql(name)?;
        if *of == variant && !inner.iter().any(|ran| ran == &sql) {
            wrong.push(format!(
                "{variant}: {function}: listed for this variant but not run: {sql:?}"
            ));
        }
    }
    let unlisted: BTreeSet<&str> = inner
        .iter()
        .map(String::as_str)
        .filter(|sql| !named.contains(*sql) && !listed.contains(*sql))
        .collect();
    for sql in unlisted {
        wrong.push(format!(
            "{variant}: a statement in getRun's read transaction neither named in the inventory nor listed: {sql:?}"
        ));
    }
    Ok(wrong)
}

/// A Run of the matrix: StartRun through the host, on spec-a when `spec` is set, with one RUNNING
/// developer task and attempt (as the one-H fixture's) for its evidence.
async fn matrix_run(host: &Host, db: &Path, key: &str, spec: Option<&str>) -> R<String> {
    let run = start_run_cmd(host, key, "DC-CR046e matrix variant").await?;
    let spec_sql = spec.map_or_else(String::new, |spec| {
        format!("UPDATE runs SET spec_id='{spec}' WHERE run_id='{run}';")
    });
    seed_sql(
        db,
        &format!(
            "UPDATE runs SET state='RUNNING' WHERE run_id='{run}'; {spec_sql}
             INSERT INTO tasks(task_id,run_id,spec_id,state,role,writer,created_seq)
               VALUES('{run}/task','{run}',{spec_value},'RUNNING','developer',1,1);
             INSERT INTO attempts(attempt_id,task_id,state,role_epoch,host_epoch,config_revision,started_at)
               VALUES('{run}/att','{run}/task','RUNNING',1,1,1,'2026-11-30T01:00:00Z');",
            spec_value = spec.map_or_else(|| "NULL".to_owned(), |s| format!("'{s}'")),
        ),
    )?;
    Ok(run)
}

/// The candidate `{run}/cand` of `run` in `state` on digest `sha`, with one evidence of `outcome`
/// for the one-H check, its artefact, and (when `row` is set) spec-a's acceptance row of that
/// status with the reason text the producers write ('' when none, closing.rs:541).
fn matrix_candidate(
    db: &Path,
    run: &str,
    (state, sha): (&str, &str),
    outcome: &str,
    row: Option<&str>,
    n: u32,
) -> R {
    let digest = format!("{n:064}");
    let row_sql = row.map_or_else(String::new, |status| {
        format!(
            "INSERT INTO acceptance_results(ac_id,spec_id,candidate_id,evidence_id,status,reason)
               VALUES('{AC_ONE_H}','{SPEC_A}','{run}/cand','{run}/evidence','{status}','');"
        )
    });
    seed_sql(
        db,
        &format!(
            "INSERT INTO candidates(candidate_id,run_id,git_commit,git_tree,spec_sha256,environment_sha256,test_plan_sha256,source_path,state,created_at)
               VALUES('{run}/cand','{run}','{commit}','{commit}','{sha}','{sha}','{sha}','/repo','{state}','2026-11-30T00:00:03Z');
             INSERT INTO artifacts(artifact_id,sha256,path,bytes,mime)
               VALUES('{run}/artifact','{digest}','evidence/matrix-{n}.json',2,'application/json');
             INSERT INTO evidence(evidence_id,candidate_id,attempt_id,artifact_id,check_id,kind,outcome,mode,created_at)
               VALUES('{run}/evidence','{run}/cand','{run}/att','{run}/artifact','s3fix3-check','check','{outcome}','product','2026-11-30T01:00:01Z');
             {row_sql}",
            commit = format!("{n:040}"),
        ),
    )
}

/// One quiescent getRun of `run` with its statement trace.
async fn traced_get(host: &Host, run: &str) -> R<(Value, DebugGetRunTrace)> {
    let traced = debug_observe_get_run_trace(run.to_owned());
    let reply = get(host, &format!("/v1/runs/{run}")).await?;
    let mut traces = traced.take();
    drop(traced);
    if reply.status != 200 {
        return Err(format!(
            "HTTP {}: {:?}",
            reply.status,
            String::from_utf8_lossy(&reply.body)
        )
        .into());
    }
    if traces.len() != 1 {
        return Err(format!(
            "expected one observed getRun of {run}, got {}",
            traces.len()
        )
        .into());
    }
    Ok((reply.json()?, traces.remove(0)))
}

async fn matrix_commit(host: &Host, events: Vec<NewEvent>) -> R {
    host.store()
        .commit(Commit {
            events,
            ..Commit::default()
        })
        .await?;
    Ok(())
}

/// DC-CR046e (M4T06S3-101): the whole statement stream of getRun over the one-H fixture AND one
/// variant per conditional read path of its call graph (`BRANCHES`), each on its own Run of one
/// host. The assertion is over the union: no variant runs a statement neither named nor listed,
/// every listed statement runs (`OUTSIDE_INVENTORY` in the base, `CONDITIONAL_READS` in its
/// variant), and each variant runs exactly one read transaction. The base keeps the named
/// inventory's order (`one_read_transaction`). The rebuilding variant runs last: it deactivates
/// the serving generation, as the first statement of a rebuild's activation does (`at_point`).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn s3_cr046_get_run_stream_has_no_unlisted_statement() -> R {
    let dir = tempfile::Builder::new()
        .prefix("m4t06-s3fix1-matrix-")
        .tempdir()?;
    let host = start_host(dir.path()).await?;
    let db = dir.path().join(".hoh/state.db");
    let outcome = async {
        let f = one_h_fixture(&host, &db).await?;
        let sha_a = "a".repeat(64);
        // issue: a FAIL acceptance row of spec-a's AC on the Run's current candidate and its
        // acceptance Issue: the row as issues::open_acceptance (issues.rs:303) inserts it and its
        // issue.opened from the producer's payload function through the writer (the M4-T06 S2
        // fixture's way; the producer itself is a failed verification close, closing.rs:595).
        let issue_run = matrix_run(&host, &db, "cr046e-issue", Some(SPEC_A)).await?;
        matrix_candidate(&db, &issue_run, ("FROZEN", &sha_a), "FAIL", Some("FAIL"), 11)?;
        let issue = child_id(&format!("{issue_run}/cand"), &format!("acceptance/{AC_ONE_H}/TEST-901-01"));
        let fingerprint = hoh_core::verification::acceptance::fingerprint(
            "high",
            &format!("ac-fail {AC_ONE_H} TEST-901-01"),
            &[],
        );
        seed_sql(
            &db,
            &format!(
                "INSERT INTO issues(issue_id,run_id,candidate_id,fingerprint,severity,state,description)
                   VALUES('{issue}','{issue_run}','{issue_run}/cand','{fingerprint}','high','OPEN','{AC_ONE_H} FAIL');"
            ),
        )?;
        let [frozen, _] = s3_candidate_events(&host, &issue_run, &format!("{issue_run}/cand"));
        matrix_commit(
            &host,
            vec![
                frozen,
                event(
                    &host,
                    &issue_run,
                    child_id(&issue, "opened"),
                    ProducedEventKind::IssueOpened,
                    hoh_core::persistence::acceptance_issue_payload(
                        &issue,
                        &format!("{issue_run}/cand"),
                        &fingerprint,
                        AC_ONE_H,
                        Some("TEST-901-01"),
                        Some(&format!("{issue_run}/evidence")),
                    ),
                ),
            ],
        )
        .await?;
        // accepted: the Run's candidate ACCEPTED with its PASS row.
        let accepted_run = matrix_run(&host, &db, "cr046e-accepted", Some(SPEC_A)).await?;
        let accepted = format!("{accepted_run}/cand");
        matrix_candidate(&db, &accepted_run, ("ACCEPTED", &sha_a), "PASS", Some("PASS"), 12)?;
        let [frozen, _] = s3_candidate_events(&host, &accepted_run, &accepted);
        matrix_commit(
            &host,
            vec![
                frozen,
                event(&host, &accepted_run, child_id(&accepted, "accepted"), ProducedEventKind::CandidateAccepted,
                    json!({"candidate_id": accepted, "git_commit": format!("{:040}", 12)})),
            ],
        )
        .await?;
        // round: a verification round open on the current candidate, with its qa/reviewer tasks.
        // The round names its source task and scope (closing::rounds reads source_task_ids and
        // acceptance_ids), is closed with a verdict, and its QA task has an attempt.
        let round_run = matrix_run(&host, &db, "cr046e-round", Some(SPEC_A)).await?;
        let round_cand = format!("{round_run}/cand");
        matrix_candidate(&db, &round_run, ("VERIFYING", &sha_a), "PASS", Some("PASS"), 13)?;
        s3_seed_candidate_tasks(&db, &round_run, &round_cand, SPEC_A)?;
        seed_sql(
            &db,
            &format!(
                "INSERT INTO attempts(attempt_id,task_id,state,role_epoch,host_epoch,config_revision,started_at)
                   VALUES('{round_cand}/qa-att','{round_cand}/qa','SETTLED',1,1,1,'2026-11-30T01:00:02Z');"
            ),
        )?;
        let round_id = child_id(&round_cand, "round");
        let [frozen, _] = s3_candidate_events(&host, &round_run, &round_cand);
        matrix_commit(
            &host,
            vec![
                frozen,
                event(&host, &round_run, round_id.clone(), ProducedEventKind::VerificationRoundOpened,
                    json!({"candidate_id": round_cand, "round_id": round_id, "source_task_ids": [format!("{round_run}/task")],
                        "acceptance_ids": [AC_ONE_H], "tasks": {"qa": format!("{round_cand}/qa"), "reviewer": format!("{round_cand}/reviewer")}})),
                event(&host, &round_run, child_id(&round_id, "closed"), ProducedEventKind::VerificationRoundClosed,
                    json!({"round_id": round_id, "candidate_id": round_cand, "verdict": "repair"})),
            ],
        )
        .await?;
        // no_spec: StartRun only.
        let no_spec_run = start_run_cmd(&host, "cr046e-no-spec", "DC-CR046e matrix variant").await?;
        // rev2: revision 2 of the project's spec; revision 1 (spec-a) is the previous one.
        seed_sql(
            &db,
            &format!(
                "INSERT INTO specs(spec_id,project_id,sha256,revision) VALUES('cr046e-rev2','{project}','{sha}',2);
                 INSERT INTO requirements(requirement_id,spec_id,title,required_release,release_class)
                   VALUES('REQ-902','cr046e-rev2','rev2',1,'required');
                 INSERT INTO acceptance_criteria(ac_id,requirement_id,spec_id,body,check_id)
                   VALUES('AC-902-01','REQ-902','cr046e-rev2','{{\"test_id\":\"TEST-902-01\"}}','cr046e-check');",
                project = host.project_id,
                sha = "b".repeat(64),
            ),
        )?;
        let rev2_run = matrix_run(&host, &db, "cr046e-rev2", Some("cr046e-rev2")).await?;
        // stale: a STALE candidate of another digest with an INVALID evidence.
        let stale_run = matrix_run(&host, &db, "cr046e-stale", Some(SPEC_A)).await?;
        matrix_candidate(&db, &stale_run, ("STALE", &"e".repeat(64)), "INVALID", None, 14)?;
        let [frozen, _] = s3_candidate_events(&host, &stale_run, &format!("{stale_run}/cand"));
        matrix_commit(&host, vec![frozen]).await?;
        // question: a work task BLOCKED NEED_DECISION with its need_decision (need.rs task_event shape).
        let question_run = matrix_run(&host, &db, "cr046e-question", Some(SPEC_A)).await?;
        seed_sql(
            &db,
            &format!(
                "UPDATE tasks SET state='BLOCKED', blocked_reason='NEED_DECISION' WHERE task_id='{question_run}/task';
                 UPDATE attempts SET state='FAILED' WHERE attempt_id='{question_run}/att';"
            ),
        )?;
        matrix_commit(
            &host,
            vec![event(
                &host,
                &question_run,
                child_id(&format!("{question_run}/task"), "need/retries_exhausted"),
                ProducedEventKind::NeedDecision,
                json!({"run_id": question_run, "task_id": format!("{question_run}/task"), "reason": "retries_exhausted"}),
            )],
        )
        .await?;
        // refused (M4T06S3-202): a work task BLOCKED NEED_DECISION whose need_decision is an
        // exhausted-repair reason with no later repair.refusal_cleared: verification::refused names it.
        let refused_run = matrix_run(&host, &db, "cr046e-refused", Some(SPEC_A)).await?;
        seed_sql(
            &db,
            &format!(
                "UPDATE tasks SET state='BLOCKED', blocked_reason='NEED_DECISION' WHERE task_id='{refused_run}/task';
                 UPDATE attempts SET state='FAILED' WHERE attempt_id='{refused_run}/att';"
            ),
        )?;
        matrix_commit(
            &host,
            vec![event(
                &host,
                &refused_run,
                child_id(&format!("{refused_run}/task"), "need/local_repairs_exhausted"),
                ProducedEventKind::NeedDecision,
                json!({"run_id": refused_run, "task_id": format!("{refused_run}/task"), "reason": "local_repairs_exhausted"}),
            )],
        )
        .await?;
        // source_round (M4T06S3-201): a source task BLOCKED NEED_DECISION for a Source reason (flaky)
        // while the round naming it is open on the Run's VERIFYING candidate: closing::current finds it.
        let source_run = matrix_run(&host, &db, "cr046e-source-round", Some(SPEC_A)).await?;
        let source_cand = format!("{source_run}/cand");
        matrix_candidate(&db, &source_run, ("VERIFYING", &sha_a), "PASS", Some("PASS"), 15)?;
        s3_seed_candidate_tasks(&db, &source_run, &source_cand, SPEC_A)?;
        seed_sql(
            &db,
            &format!(
                "UPDATE tasks SET state='BLOCKED', blocked_reason='NEED_DECISION' WHERE task_id='{source_run}/task';
                 UPDATE attempts SET state='FAILED' WHERE attempt_id='{source_run}/att';"
            ),
        )?;
        let source_round = child_id(&source_cand, "round");
        let [frozen, _] = s3_candidate_events(&host, &source_run, &source_cand);
        matrix_commit(
            &host,
            vec![
                frozen,
                event(&host, &source_run, source_round.clone(), ProducedEventKind::VerificationRoundOpened,
                    json!({"candidate_id": source_cand, "round_id": source_round, "source_task_ids": [format!("{source_run}/task")],
                        "acceptance_ids": [AC_ONE_H], "tasks": {"qa": format!("{source_cand}/qa"), "reviewer": format!("{source_cand}/reviewer")}})),
                event(&host, &source_run, child_id(&format!("{source_run}/task"), "need/flaky"), ProducedEventKind::NeedDecision,
                    json!({"run_id": source_run, "task_id": format!("{source_run}/task"), "reason": "flaky", "round_id": source_round})),
            ],
        )
        .await?;
        // commander (M4T06S3-302): the Run blocked by two Commander requests for a person, each as
        // outputs.rs person (outputs.rs:602-660) leaves it: its decisions row PROPOSED (decide.rs:220),
        // its claim commander:<id> NEED_DECISION with the open-claims snapshot (blockers.rs record),
        // the Run BLOCKED (NEED_DECISION). The first has its question.asked; the second is a request
        // asked before M2-T13, without one, so asked_seq reads its claim (questions.rs asked_seq).
        let commander_run = matrix_run(&host, &db, "cr046e-commander", Some(SPEC_A)).await?;
        let requests = [child_id(&commander_run, "decision/1"), child_id(&commander_run, "decision/2")];
        let request = |n: usize| {
            json!({"kind": "request_user_decision", "question_id": format!("q-{n}"), "question": format!("matrix question {n}"),
                "choices": [{"choice_id": "a", "label": "A"}, {"choice_id": "b", "label": "B"}], "requires_user": true})
        };
        seed_sql(
            &db,
            &format!(
                "UPDATE runs SET state='BLOCKED', blocked_reason='NEED_DECISION', resume_state='RUNNING',
                   blocked_reasons_json='[\"NEED_DECISION\"]' WHERE run_id='{commander_run}';
                 INSERT INTO decisions(decision_id,run_id,role_epoch,expected_revision,payload_json,state)
                   VALUES('{d1}','{commander_run}',1,0,'{p1}','PROPOSED'), ('{d2}','{commander_run}',1,0,'{p2}','PROPOSED');",
                d1 = requests[0],
                d2 = requests[1],
                p1 = request(1),
                p2 = request(2),
            ),
        )?;
        let claim = |n: usize| format!("commander:{}", requests[n]);
        let mut asked = request(1);
        asked["commander_question_id"] = asked["question_id"].take();
        asked["question_id"] = json!(requests[0]);
        asked.as_object_mut().ok_or("request")?.remove("kind");
        matrix_commit(
            &host,
            vec![
                event(&host, &commander_run, child_id(&commander_run, "claim/1"), ProducedEventKind::RunBlockerClaimed,
                    json!({"reason": "NEED_DECISION", "source": claim(0), "open": [[claim(0), "NEED_DECISION"]], "n": 0})),
                event(&host, &commander_run, child_id(&requests[0], "asked"), ProducedEventKind::QuestionAsked, asked),
                event(&host, &commander_run, child_id(&commander_run, "claim/2"), ProducedEventKind::RunBlockerClaimed,
                    json!({"reason": "NEED_DECISION", "source": claim(1),
                        "open": [[claim(0), "NEED_DECISION"], [claim(1), "NEED_DECISION"]], "n": 1})),
            ],
        )
        .await?;
        // spec_review (M4T06S3-302): revision 3 of the project's spec, reviewed: its review opened by
        // the Run on it and its CURRENT PASS report, with the producers' payloads (spec_review.rs:113
        // opened, spec_review.rs:479 reported) and the reviewer's session.
        let review_spec = "cr046e-review";
        seed_sql(
            &db,
            &format!(
                "INSERT INTO specs(spec_id,project_id,sha256,revision) VALUES('{review_spec}','{project}','{sha}',3);
                 INSERT INTO sessions(session_id,agent,role,agent_version,capabilities_json)
                   VALUES('cr046e-review-session','pi','reviewer','1','{{}}');",
                project = host.project_id,
                sha = "c".repeat(64),
            ),
        )?;
        let review_run = matrix_run(&host, &db, "cr046e-spec-review", Some(review_spec)).await?;
        let review_id = child_id(&review_run, "spec-review");
        matrix_commit(
            &host,
            vec![
                event(&host, &review_run, child_id(&review_id, "opened"), ProducedEventKind::SpecReviewOpened,
                    json!({"review_id": review_id, "run_id": review_run, "spec_id": review_spec, "spec_revision": 3,
                        "spec_sha256": "c".repeat(64), "git_commit": format!("{:040}", 16), "task_id": format!("{review_run}/review")})),
                event(&host, &review_run, child_id(&review_id, "reported"), ProducedEventKind::SpecReviewReported,
                    json!({"review_id": review_id, "spec_id": review_spec, "spec_revision": 3, "status": "PASS",
                        "state": "CURRENT", "reasons": [], "session_id": "cr046e-review-session",
                        "attempt_id": format!("{review_run}/review-att"), "findings": []})),
            ],
        )
        .await?;
        let ready = host.store().ui_backfill().await?;
        assert!(ready.index_ready, "the serving generation covers the variants");
        let mut failures = Vec::new();
        // The base: every getRun read of the one-H fixture runs; named order kept.
        let (body, trace) = traced_get(&host, &f.run).await?;
        let acceptance = at(&body, "/projection/acceptance");
        if acceptance.and_then(|a| a.get("candidate_id")) != Some(&json!(CAND_ONE_H))
            || acceptance.and_then(|a| a.get("total")) != Some(&json!(1))
            || acceptance.and_then(|a| a.get("passing")) != Some(&json!(1))
        {
            failures.push(format!(
                "the acceptance is not {CAND_ONE_H} with its one AC passing: {}",
                shown(acceptance)
            ));
        }
        let mut streams: Vec<(&str, Vec<String>)> = vec![("base", trace.statements.clone())];
        let base = [trace];
        if let Err(error) = one_read_transaction(&base).and_then(|()| whole_stream(&base)) {
            failures.push(format!("base: {error}"));
        }
        for (variant, run) in [
            ("issue", &issue_run),
            ("accepted", &accepted_run),
            ("round", &round_run),
            ("no_spec", &no_spec_run),
            ("rev2", &rev2_run),
            ("stale", &stale_run),
            ("question", &question_run),
            ("refused", &refused_run),
            ("source_round", &source_run),
            ("commander", &commander_run),
            ("spec_review", &review_run),
        ] {
            match traced_get(&host, run).await {
                Ok((_, trace)) => {
                    failures.extend(transaction_shape(&trace).into_iter().map(|w| format!("{variant}: {w}")));
                    failures.extend(variant_stream(variant, &trace)?);
                    streams.push((variant, trace.statements));
                }
                Err(error) => failures.push(format!("{variant}: {error}")),
            }
        }
        // team_change (M4T06S3-302), after every other variant: the project's team moves to a revision
        // that changes the Commander's agent, and the Run's checkpoint (team.rs, the real producer)
        // refuses the change, the new agent being unavailable, so its binding stays at the older
        // revision and getRun reads the verdicts (team.rs view). The revision is the project's, so
        // the variants above are traced before it; rebuild below sees it too.
        let team_run = matrix_run(&host, &db, "cr046e-team-change", Some(SPEC_A)).await?;
        seed_sql(
            &db,
            &format!(
                "INSERT OR IGNORE INTO role_bindings(run_id,role,agent,role_epoch,config_revision,bound_at)
                   SELECT '{team_run}', 'commander', json_extract(config_json, '$.team.commander.agent'), 1, revision, '2026-11-30T01:00:00Z'
                   FROM team_revisions WHERE project_id='{project}' AND state='APPLIED' ORDER BY revision DESC LIMIT 1;
                 INSERT INTO team_revisions(project_id,revision,config_json,state,created_at,applied_at)
                   SELECT project_id, revision + 1,
                     json_set(config_json, '$.team.commander.agent',
                       CASE json_extract(config_json, '$.team.commander.agent') WHEN 'codex' THEN 'claude' ELSE 'codex' END),
                     'APPLIED', created_at, applied_at
                   FROM team_revisions WHERE project_id='{project}' AND state='APPLIED' ORDER BY revision DESC LIMIT 1;",
                project = host.project_id,
            ),
        )?;
        let wanted = sql_json(
            &db,
            &format!(
                "SELECT json_extract(config_json, '$.team.commander.agent') FROM team_revisions
                   WHERE project_id='{}' AND state='APPLIED' ORDER BY revision DESC LIMIT 1",
                host.project_id
            ),
        )?;
        let wanted = wanted[0][0].as_str().ok_or("no commander agent")?.to_owned();
        host.store()
            .team_checkpoint(&team_run, BTreeSet::from([wanted]))
            .await?;
        let refusals = sql_json(
            &db,
            &format!("SELECT count(*) FROM events WHERE run_id='{team_run}' AND kind='team.binding_refused'"),
        )?;
        if refusals != json!([[1]]) {
            failures.push(format!("team_change: the checkpoint did not refuse the change once: {refusals}"));
        }
        let ready = host.store().ui_backfill().await?;
        match traced_get(&host, &team_run).await {
            Ok((_, trace)) => {
                failures.extend(transaction_shape(&trace).into_iter().map(|w| format!("team_change: {w}")));
                failures.extend(variant_stream("team_change", &trace)?);
                streams.push(("team_change", trace.statements));
            }
            Err(error) => failures.push(format!("team_change: {error}")),
        }
        // rebuild (M4T06S3-104): no serving generation covers H; projection.activity is
        // unavailable, its bindings empty, and none of its fact reads runs.
        deactivate_serving(&db, ready.generation)?;
        match traced_get(&host, &f.run).await {
            Ok((body, trace)) => {
                failures.extend(transaction_shape(&trace).into_iter().map(|w| format!("rebuild: {w}")));
                failures.extend(variant_stream("rebuild", &trace)?);
                streams.push(("rebuild", trace.statements.clone()));
                let activity = at(&body, "/projection/activity");
                if activity.and_then(|a| a.get("unavailable")) != Some(&json!("rebuilding"))
                    || activity.and_then(|a| a.get("bindings")) != Some(&json!([]))
                {
                    failures.push(format!("rebuild: activity is not unavailable with no bindings: {}", shown(activity)));
                }
                for (function, name) in OUTSIDE_INVENTORY.iter().filter(|(f, _)| f.starts_with("activity_projection.rs")) {
                    let sql = snapshot_sql(name)?;
                    if trace.statements.iter().any(|ran| ran == &sql) {
                        failures.push(format!("rebuild: {function} ran while rebuilding: {sql:?}"));
                    }
                }
            }
            Err(error) => failures.push(format!("rebuild: {error}")),
        }
        // The branch list names a variant or why there is none, for every conditional read.
        let variants = [
            "issue", "accepted", "round", "no_spec", "rev2", "stale", "question", "refused", "source_round", "commander",
            "spec_review", "team_change", "rebuild",
        ];
        for (function, _, variant) in BRANCHES {
            if !variants.contains(variant) && !variant.starts_with("none: ") {
                failures.push(format!("{function}: names no matrix variant: {variant}"));
            }
        }
        for (function, variant, name) in CONDITIONAL_READS {
            let sql = snapshot_sql(name)?;
            if variant.starts_with("none: ") {
                // A `none:` statement that a variant runs has a variant: name it there.
                if let Some((ran_in, _)) = streams.iter().find(|(_, inner)| inner.iter().any(|ran| ran == &sql)) {
                    failures.push(format!("{function}: listed as none but variant {ran_in} runs it: {sql:?}"));
                }
            } else if !variants.contains(variant) {
                failures.push(format!("{function}: conditional read of no matrix variant: {variant}"));
            }
        }
        if failures.is_empty() {
            R::Ok(())
        } else {
            Err(failures.join("\n").into())
        }
    }
    .await;
    host.shutdown().await;
    outcome
}

/// The one-H fixture's running attempt, of the observed Run's task.
const RUNNING_ATTEMPT: &str = "s3fix3-att";
/// DCF35-INT-1: an attempt of the same task that ended (FAILED) before H.
const ENDED_ATTEMPT: &str = "dcf35-int1-ended";

/// `RunLiveAttempts` for `run`, queried on its own connection: the rows that read would return,
/// not the `proof_held` the getRun under test produced.
fn live_attempt_ids(db: &Path, run: &str) -> R<Vec<String>> {
    let sql: String = snapshot_sql("RunLiveAttempts")?;
    let quoted = run.replace('\'', "''");
    let bound = sql.replace("?1", &format!("'{quoted}'"));
    let rows = sql_json(db, &bound)?;
    let rows = rows
        .as_array()
        .ok_or("RunLiveAttempts rows are not a list")?;
    Ok(rows
        .iter()
        .filter_map(|row| row.get(0).and_then(Value::as_str).map(str::to_owned))
        .collect())
}

/// The attempts getRun's `projection.proof_held` lists, in order, and its entries.
fn proof_held_attempts(body: &Value) -> R<(Vec<String>, Vec<Value>)> {
    let entries = at(body, "/projection/proof_held")
        .and_then(Value::as_array)
        .ok_or_else(|| format!("no projection.proof_held list: {body}"))?
        .clone();
    let attempts = entries
        .iter()
        .map(|entry| entry["attempt_id"].as_str().unwrap_or("?").to_owned())
        .collect();
    Ok((attempts, entries))
}

/// DCF35-INT-1 (DC-FLAKE35 on CR-046): getRun while the host holds the termination proofs of two
/// attempts of the observed Run, the one-H fixture's RUNNING attempt and an ended (FAILED) one of
/// the same task. They are held through a debug seam: the fixture's attempts are rows this host
/// never ran, so no scan of it can hold them. getRun is still exactly one read transaction whose
/// whole stream is named or listed (`one_read_transaction`, `whole_stream`), and `proof_held` keeps
/// the running attempt and drops the ended one: from the answer and from the host's book, so it
/// stays gone once its row says RUNNING again.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn s3_dcf35_int1_get_run_holding_proofs_is_one_read_transaction() -> R {
    let dir = tempfile::Builder::new()
        .prefix("dcf35-int1-held-")
        .tempdir()?;
    let host = start_host(dir.path()).await?;
    let db = dir.path().join(".hoh/state.db");
    let outcome = async {
        let f = one_h_fixture(&host, &db).await?;
        seed_sql(
            &db,
            &format!(
                "INSERT INTO attempts(attempt_id,task_id,state,role_epoch,host_epoch,config_revision,started_at,ended_at)
                   VALUES('{ENDED_ATTEMPT}','{TASK}','FAILED',1,1,1,'2026-11-30T00:30:00Z','2026-11-30T00:40:00Z');"
            ),
        )?;
        host.debug_hold_proof(&f.run, RUNNING_ATTEMPT);
        host.debug_hold_proof(&f.run, ENDED_ATTEMPT);
        let traced = debug_observe_get_run_trace(f.run.clone());
        let path = format!("/v1/runs/{}", f.run);
        let first = body_of(get(&host, &path).await?);
        let first_traces = traced.take();
        // The ended attempt's row says RUNNING again: proof_held must not list it, getRun
        // dropped it from the book.
        seed_sql(
            &db,
            &format!("UPDATE attempts SET state='RUNNING' WHERE attempt_id='{ENDED_ATTEMPT}';"),
        )?;
        let second = body_of(get(&host, &path).await?);
        let second_traces = traced.take();
        drop(traced);
        let (first, second) = (first?, second?);
        let mut failures = Vec::new();
        for (which, traces) in [("first", &first_traces), ("second", &second_traces)] {
            if let Err(error) = one_read_transaction(traces).and_then(|()| whole_stream(traces)) {
                failures.push(format!("{which} getRun: {error}"));
            }
        }
        let (attempts, entries) = proof_held_attempts(&first)?;
        if attempts != [RUNNING_ATTEMPT] {
            failures.push(format!(
                "first getRun: proof_held lists {attempts:?}, not only the running {RUNNING_ATTEMPT}"
            ));
        }
        if let Some(entry) = entries.first()
            && (entry["holders"] != json!([{"reason": "scan_incomplete"}])
                || entry["more"] != json!(0)
                || !entry["since"].is_string()
                || !entry["observed_at"].is_string())
        {
            failures.push(format!(
                "first getRun: the held entry is not the seam's incomplete scan: {entry}"
            ));
        }
        let (attempts, _) = proof_held_attempts(&second)?;
        if attempts != [RUNNING_ATTEMPT] {
            failures.push(format!(
                "second getRun: proof_held lists {attempts:?}: the ended attempt was not dropped"
            ));
        }
        if failures.is_empty() {
            R::Ok(())
        } else {
            Err(failures.join("\n").into())
        }
    }
    .await;
    host.shutdown().await;
    outcome
}

/// INT1-03: an attempt alive at H stays in that getRun's `proof_held` until the next getRun, and
/// that list is the `RunLiveAttempts` rows. Ending the row after the first answer does not change
/// the saved body; the next getRun omits it. This is the answer's snapshot, not a pause inside
/// the transaction between `BEGIN` and `run_live_attempts`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn s3_low14_int1_03_attempt_alive_at_h_stays_listed_until_the_next_get_run() -> R {
    let dir = tempfile::Builder::new()
        .prefix("low14-int1-03-")
        .tempdir()?;
    let host = start_host(dir.path()).await?;
    let db = dir.path().join(".hoh/state.db");
    let outcome = async {
        let f = one_h_fixture(&host, &db).await?;
        host.debug_hold_proof(&f.run, RUNNING_ATTEMPT);
        let path = format!("/v1/runs/{}", f.run);
        let first = body_of(get(&host, &path).await?)?;
        let (listed, _) = proof_held_attempts(&first)?;
        let live = live_attempt_ids(&db, &f.run)?;
        seed_sql(
            &db,
            &format!(
                "UPDATE attempts SET state='FAILED', ended_at='2026-11-30T01:05:00Z' WHERE attempt_id='{RUNNING_ATTEMPT}';"
            ),
        )?;
        let (still, _) = proof_held_attempts(&first)?;
        let second = body_of(get(&host, &path).await?)?;
        let (after, _) = proof_held_attempts(&second)?;
        let live_after = live_attempt_ids(&db, &f.run)?;
        let mut failures = Vec::new();
        if listed != [RUNNING_ATTEMPT] {
            failures.push(format!(
                "first getRun lists {listed:?}, not {RUNNING_ATTEMPT}"
            ));
        }
        if live != listed {
            failures.push(format!(
                "RunLiveAttempts {live:?} is not the proof_held list {listed:?}"
            ));
        }
        if still != [RUNNING_ATTEMPT] {
            failures.push(format!(
                "the saved answer dropped the attempt after its row ended: {still:?}"
            ));
        }
        if after.iter().any(|id| id == RUNNING_ATTEMPT) {
            failures.push(format!(
                "next getRun still lists the ended attempt: {after:?}"
            ));
        }
        if live_after.iter().any(|id| id == RUNNING_ATTEMPT) {
            failures.push(format!(
                "RunLiveAttempts still returns the ended attempt: {live_after:?}"
            ));
        }
        if failures.is_empty() {
            R::Ok(())
        } else {
            Err(failures.join("\n").into())
        }
    }
    .await;
    host.shutdown().await;
    outcome
}

/// DCF35-INT1-01 / CR-053 section 3.7: the handler keeps the same forbidden table and cannot
/// call read; the port alone performs the one traced projection. Rendering receives only data.
#[test]
fn s3_cr046e_get_run_handler_reads_only_through_the_traced_read() -> R {
    let http =
        std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("src/host/http.rs"))?;
    let wrapper = between(&http, "\nasync fn get_run(", "\n}\n")?;
    let answer = between(&http, "\nasync fn get_run_answer(", "\n}\n")?;
    let body = format!("{wrapper}\n{answer}");
    assert_eq!(handler_store_access(&body), Ok(()), "getRun handler");
    assert_eq!(wrapper.matches("get_run_answer(port, run_id)").count(), 1);
    let render = between(&http, "\nfn render_get_run(", "\n}\n")?;
    assert_eq!(handler_store_access(render), Ok(()), "getRun rendering");
    let port = std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("src/host/get_run_port.rs"),
    )?;
    let projection = between(&port, "\n    pub(super) async fn projection(", "\n    }\n")?;
    assert_eq!(
        projection_store_access(projection),
        Ok(()),
        "GetRunPort::projection"
    );
    for (bad, why) in STORE_NEGATIVES {
        for (function, source, anchor) in [
            (
                "get_run",
                wrapper,
                "let answer = get_run_answer(port, run_id);",
            ),
            (
                "get_run_answer",
                answer,
                "match port.projection(run_id.clone()).await {",
            ),
            (
                "GetRunPort::projection",
                projection,
                "let wanted = run_id.clone();",
            ),
            ("render_get_run", render, "let label ="),
        ] {
            assert_eq!(source.matches(anchor).count(), 1, "{function} anchor");
            let mutated = source.replacen(anchor, &format!("{bad}\n    {anchor}"), 1);
            let result = if function == "GetRunPort::projection" {
                projection_store_access(&mutated)
            } else {
                handler_store_access(&mutated)
            };
            assert!(result.is_err(), "canary passed in {function}: {why}");
            println!("TRACED NEGATIVE {function}/{why}: REFUSED {result:?}");
        }
    }
    Ok(())
}

#[test]
fn s5_get_run_port_performs_the_one_traced_read() -> R {
    let file = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/host/get_run_port.rs");
    assert!(
        file.is_file(),
        "traced read has not moved into GetRunPort::projection"
    );
    let port = std::fs::read_to_string(file)?;
    let projection = between(&port, "\n    pub(super) async fn projection(", "\n    }\n")?;
    assert_eq!(projection_store_access(projection), Ok(()));
    Ok(())
}

// CR-053 section 3.7 retains every original forbidden form and adds the port as an insertion site.
const STORE_NEGATIVES: [(&str, &str); 5] = [
    ("let x = shared.store.reader()?;", "a reader of its own"),
    (
        "let y = read(&shared, move |reader| reader.run_view(&w)).await;",
        "a second read",
    ),
    ("let z = shared.readers.lock();", "the reader pool"),
    (
        "let t = super::begun::spawn_blocking(move || 1);",
        "a blocking task",
    ),
    ("let s = shared.store().watermark();", "the store handle"),
];

/// The original six-entry table, used on both sides of the port boundary.
pub(super) fn other_store_access(body: &str) -> Vec<String> {
    let mut wrong = Vec::new();
    for other in [
        ".store",
        "reader()",
        "readers",
        "spawn_blocking",
        "Reader::",
        "Store::",
    ] {
        if body.contains(other) {
            wrong.push(format!("another store path: {other}"));
        }
    }
    wrong
}

fn store_access_result(wrong: Vec<String>) -> Result<(), String> {
    if wrong.is_empty() {
        Ok(())
    } else {
        Err(wrong.join("; "))
    }
}

/// Handler-side code keeps the forbidden table and may not call read at all.
fn handler_store_access(body: &str) -> Result<(), String> {
    let mut wrong = other_store_access(body);
    let reads = body.matches("read(").count();
    if reads != 0 {
        wrong.push(format!("handler contains {reads} read( calls"));
    }
    store_access_result(wrong)
}

/// The exactly-once traced read moved here from the handler without changing its forbidden table.
fn projection_store_access(body: &str) -> Result<(), String> {
    let mut wrong = other_store_access(body);
    let reads = body.matches("read(").count();
    let projection = body
        .matches("read(&self.shared, move |r| r.run_projection(&wanted))")
        .count();
    if reads != 1 || projection != 1 {
        wrong.push(format!(
            "{reads} read( calls, {projection} of them the port's run_projection"
        ));
    }
    store_access_result(wrong)
}

/// Before the port exists these body fixtures exercise each refusal independently of the missing
/// file. After implementation the product test above also mutates each actual function separately.
#[test]
fn s5_traced_read_negatives_keep_the_same_forbidden_table() {
    let port = "read(&self.shared, move |r| r.run_projection(&wanted))";
    assert_eq!(handler_store_access("get_run_answer(port, run_id)"), Ok(()));
    assert_eq!(projection_store_access(port), Ok(()));
    for (bad, why) in STORE_NEGATIVES {
        for function in ["get_run", "get_run_answer", "GetRunPort::projection"] {
            let result = if function == "GetRunPort::projection" {
                projection_store_access(&format!("{port}; {bad}"))
            } else {
                handler_store_access(bad)
            };
            let expected = match why {
                "a reader of its own" => "another store path: .store; another store path: reader()",
                "a second read" if function == "GetRunPort::projection" => {
                    "2 read( calls, 1 of them the port's run_projection"
                }
                "a second read" => "handler contains 1 read( calls",
                "the reader pool" => "another store path: readers",
                "a blocking task" => "another store path: spawn_blocking",
                "the store handle" => "another store path: .store",
                _ => panic!("unknown negative"),
            };
            assert_eq!(result, Err(expected.into()), "{function}/{why}");
            println!("TRACED BODY FIXTURE {function}/{why}: REFUSED {result:?}");
        }
    }
    for forbidden in [
        ".store",
        "reader()",
        "readers",
        "spawn_blocking",
        "Reader::",
        "Store::",
    ] {
        assert_eq!(
            other_store_access(forbidden),
            [format!("another store path: {forbidden}")]
        );
        assert!(handler_store_access(forbidden).is_err());
        assert!(projection_store_access(&format!("{port}; {forbidden}")).is_err());
    }
    assert!(projection_store_access("").is_err());
    assert!(projection_store_access("read(&self.shared, move |r| r.run_view(&wanted))").is_err());
}

/// The same-H changes of the inventory's mutable inputs, committed by a second connection.
fn same_h_writer(db: &Path, project: &str, run: &str, live: &str) -> R {
    seed_sql(db, &format!(
        "INSERT INTO specs(spec_id,project_id,sha256,revision) VALUES('{SPEC_B}','{project}','{sha_b}',2);
         UPDATE runs SET spec_id='{SPEC_B}' WHERE run_id='{run}';
         UPDATE runs SET state='COMPLETED' WHERE run_id='{live}';
         UPDATE candidates SET state='INVALID' WHERE candidate_id='{CAND_DONE}';
         DELETE FROM artifacts WHERE artifact_id='{ARTIFACT_ONE_H}';
         INSERT INTO team_revisions(project_id,revision,config_json,state,created_at,applied_at)
           SELECT project_id,revision+1,config_json,state,created_at,applied_at FROM team_revisions
           WHERE project_id='{project}' AND revision=0;",
        sha_b = "b".repeat(64)
    ))
}

fn deactivate_serving(db: &Path, generation: i64) -> R {
    seed_sql(
        db,
        &format!("UPDATE ui_index_generations SET active=0 WHERE generation={generation};"),
    )
}

/// DC-M4T02S3b Part 1 item 3: after the barrier write, each mutable key re-read directly at the
/// SAME H outside the getRun transaction must differ from the fixture answer at H.
fn same_h_self_check(host: &Host, db: &Path, run: &str, h: i64, expected: &Value) -> R {
    let mut unchanged = Vec::new();
    let spec = sql_json(
        db,
        &format!(
            "SELECT s.spec_id,s.revision,s.sha256 FROM runs r JOIN specs s ON s.spec_id=r.spec_id WHERE r.run_id='{run}'"
        ),
    )?;
    let spec_at_h = spec
        .get(0)
        .map(|r| json!({"id": r[0], "revision": r[1], "sha256": r[2]}))
        .unwrap_or(Value::Null);
    if Some(&spec_at_h) == expected.get("spec") {
        unchanged.push(format!("spec {spec_at_h}"));
    }
    // The product's own index read at the same H, in a fresh read transaction. CR-046: the
    // serving generation G is the one mutable input of baseline, run_baseline and
    // last_activity; their rows of G at seq <= H never change, and without a serving G
    // getRun answers rebuilding (baseline commit and source null, run_baseline null).
    let reader = host.store().reader()?;
    let serving = reader.ui_serving_index_status(h)?;
    let baseline_at_h = if serving.index_ready {
        let fact = sql_json(db, &format!(
            "SELECT git_commit,'run:'||run_id||'/candidate:'||candidate_id||'/seq:'||accepted_seq FROM ui_project_baseline_facts
              WHERE generation={g} AND project_id='{project}' AND seq<={h} ORDER BY seq DESC LIMIT 1",
            g = serving.generation, project = host.project_id))?;
        fact.get(0)
            .map(|r| json!({"commit": r[0], "source": r[1]}))
            .unwrap_or(json!({"commit": null, "source": null}))
    } else {
        json!({"commit": null, "source": null})
    };
    if Some(&baseline_at_h) == expected.get("baseline") {
        unchanged.push(format!("baseline {baseline_at_h}"));
    }
    if serving.index_ready {
        unchanged.push("run_baseline, last_activity: G still serves H".to_owned());
    }
    let team = sql_json(
        db,
        &format!(
            "SELECT revision FROM team_revisions WHERE project_id='{}' AND state='APPLIED' ORDER BY revision DESC LIMIT 1",
            host.project_id
        ),
    )?;
    let team_at_h = team.get(0).map_or(json!(0), |r| r[0].clone());
    if Some(&team_at_h) == expected.get("team_revision") {
        unchanged.push(format!("team_revision {team_at_h}"));
    }
    let index_at_h = if serving.index_ready {
        json!({"state": "ready", "generation": serving.generation, "indexed_through": serving.indexed_through})
    } else {
        json!({"state": "rebuilding", "generation": null, "indexed_through": null})
    };
    if Some(&index_at_h) == expected.get("index_status") {
        unchanged.push(format!("index_status {index_at_h}"));
    }
    match reader.ui_task(run, h) {
        Ok(task) => {
            if Some(&serde_json::to_value(&task)?) == expected.get("task") {
                unchanged.push(format!("task {task:?}"));
            }
        }
        Err(PersistError::Busy(_)) => {}
        Err(error) => return Err(error.into()),
    }
    // The evidence links (M4-T06 S2): the run's evidence no longer resolves at the same H.
    let links = sql_json(
        db,
        &format!(
            "SELECT a.artifact_id IS NOT NULL FROM evidence e LEFT JOIN artifacts a ON a.artifact_id=e.artifact_id WHERE e.evidence_id='{EVIDENCE_ONE_H}'"
        ),
    )?;
    if links != json!([[0]]) {
        unchanged.push(format!("acceptance evidence links {links}"));
    }
    // input_states: no read.
    if unchanged.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "self-check: the barrier write leaves these answers at H={h} unchanged: {}",
            unchanged.join("; ")
        )
        .into())
    }
}

// ---------------------------------------------------------------------------------------------
// DC-CR046e (CR046I-400): the one-H property on the output. getRun's whole answer is the
// projection at its H's snapshot. Two debug-only barriers hug the read so that no caller code
// can step between: B-pre (`BeforeBegin`) in `commands::run_projection` immediately before its
// BEGIN, and B-post (`AfterH`) inside the H read (`commands::max_seq`) immediately after the H
// statement returned. At each, this test commits on other connections a write. The answer must
// show all of B-pre's write and none of B-post's: a value served from a snapshot taken after H
// (a second connection, a statement cached on one, a second reader, another thread) shows
// B-post's write; one from a snapshot older than B-pre misses B-pre's.
//
// Fix7 (CR046F6-01): B-post's write changes the own inputs of every named read of the inventory,
// in place (`Read::post`), so that each read's rows at the parameters the measured getRun binds
// differ between S1 (the snapshot between B-pre and B-post) and S2 (after B-post); and each change
// reaches the answer, so a read that alone comes from S2 changes the response (an error status
// counts: it is not the answer). Nothing is appended after H: B-post deletes the sentinel event
// B-pre committed last (seq H), so max(seq) on S2 is H-1 and the H-bound reads change too.
//
// The oracle is the whole response: status 200 and a body equal to the answer of a quiescent
// getRun of S1 (taken while the measured getRun waits at B-pre, after B-pre's write). The
// self-checks show that each write is seen where a misplaced read would see it: per component,
// B-pre's write against the answer before it and B-post's write in a quiescent getRun of S2
// (taken while the measured one waits at B-post); per named read, its SQL text at its measured
// parameters on S1 and on S2, each in one read transaction.

/// One response component (a JSON pointer into the getRun body), the inventory read(s) or other
/// getRun read behind it, and what B-pre's and B-post's writes change for it.
struct Component {
    at: &'static str,
    reads: &'static str,
    pre: &'static str,
    post: &'static str,
}

const COMPONENTS: &[Component] = &[
    Component {
        at: "/watermark",
        reads: "inventory 1 H (max_seq)",
        pre: "events committed (decoys, activity, tracking, the live run's run.result), the sentinel last",
        post: "the sentinel (seq H) deleted: S2's max(seq) is H-1",
    },
    Component {
        at: "/projection/ui/input_states",
        reads: "none (built from H)",
        pre: "as /watermark",
        post: "as /watermark",
    },
    Component {
        at: "/projection/ui/index_status",
        reads: "inventory 4 Watermark, 6 ServingGeneration",
        pre: "the commits advance G's indexed_through to the new H",
        post: "G's indexed_through and target_watermark set to H-1",
    },
    Component {
        at: "/projection/team_revision",
        reads: "inventory 2 team::view (team_revisions)",
        pre: "APPLIED team revision 1",
        post: "APPLIED team revision 2",
    },
    Component {
        at: "/projection/ui/team_revision",
        reads: "inventory 2 team::view (team_revisions)",
        pre: "APPLIED team revision 1",
        post: "APPLIED team revision 2",
    },
    Component {
        at: "/projection/team",
        reads: "team::view (team_revisions, role_bindings)",
        pre: "developer rebound (model cr046e-pre, epoch 2)",
        post: "developer rebound (model cr046e-post, epoch 3)",
    },
    Component {
        at: "/projection/active_roles",
        reads: "getRun's active-roles read (tasks, attempts, role_bindings)",
        pre: "the developer binding's epoch 2 is not the attempt's: no active role",
        post: "the task's role reviewer, bound at the attempt's epoch",
    },
    Component {
        at: "/projection/active_attempts",
        reads: "getRun's active-roles read (tasks, attempts, role_bindings)",
        pre: "the developer binding's epoch 2 is not the attempt's: none",
        post: "the reviewer task's attempt at the binding's epoch",
    },
    Component {
        at: "/projection/ui/spec",
        reads: "inventory 5 UiRunSpec (runs.spec_id, specs)",
        pre: "bind spec-b (revision 2)",
        post: "bind spec-c (revision 3)",
    },
    Component {
        at: "/projection/acceptance",
        reads: "snapshot::view_in (runs, specs, candidates, the AC rows); inventory 3 the evidence links",
        pre: "a FROZEN candidate of the run with a PASS row of spec-b's AC, its evidence's artifact \
              present; spec-b",
        post: "the candidate VERIFYING, its evidence's artifact row deleted; spec-c",
    },
    Component {
        at: "/projection/ui/baseline",
        reads: "inventory 6 ServingGeneration, 7 UiProjectBaselineAtH",
        pre: "the live run's run.result COMPLETED (G's baseline facts name its candidate)",
        post: "G's baseline fact rows' git_commit rewritten",
    },
    Component {
        at: "/projection/ui/run_baseline",
        reads: "inventory 8-11 (UiEventPayloadAtH x3, UiRunBaselineUnsettledAtH)",
        pre: "the <run>/baseline event's head rewritten in place",
        post: "head rewritten again; decoys renamed <run>/baseline/commands and \
               <run>/baseline_tests/question; G's process fact unsettled",
    },
    Component {
        at: "/projection/ui/last_activity",
        reads: "inventory 12 UiRunLastActivityAtH",
        pre: "a current public.activity committed",
        post: "that event's activity text rewritten in place",
    },
    Component {
        at: "/projection/ui/task",
        reads: "inventory 13-20 (task reads)",
        pre: "a task.rework index row for the Task in G (phase repair)",
        post: "G's winner facts NULL, the Task's facts COMPLETED, its role reviewer, a work row \
               added, the rework row moved",
    },
    Component {
        at: "/state",
        reads: "the run row (snapshot_rows)",
        pre: "PAUSED",
        post: "WAITING_EXTERNAL",
    },
    Component {
        at: "/revision",
        reads: "the run row",
        pre: "+1",
        post: "+1",
    },
    Component {
        at: "/projection/mode",
        reads: "the run row",
        pre: "AUTO",
        post: "PLAN",
    },
    Component {
        at: "/projection/mode_pending",
        reads: "modes::shown (events: the run's mode events)",
        pre: "a run.mode_change_pending (PLAN) event committed",
        post: "its target rewritten in place",
    },
    Component {
        at: "/projection/resume_state",
        reads: "the run row",
        pre: "RUNNING",
        post: "PAUSED",
    },
    Component {
        at: "/projection/blocked_reason",
        reads: "the run row",
        pre: "cr046e-pre",
        post: "cr046e-post",
    },
    Component {
        at: "/projection/label",
        reads: "the run row",
        pre: "as /state",
        post: "as /state",
    },
    Component {
        at: "/projection/result",
        reads: "results::view (runs, specs, requirements, candidates)",
        pre: "PAUSED, spec-b",
        post: "WAITING_EXTERNAL, spec-c",
    },
    Component {
        at: "/projection/degraded_tracking",
        reads: "getRun's attempt.tracking read (events)",
        pre: "an attempt.tracking (proc) event committed",
        post: "its reason rewritten in place",
    },
];

/// The other components of the body; the whole-body oracle compares them too, but the barrier
/// writes are not built to change them (reported, not asserted).
const UNTARGETED: &[&str] = &[
    "/run_id",
    "/projection/questions",
    "/projection/open_questions",
    "/projection/readiness",
    "/projection/trace",
    "/projection/regression",
    // DCF35-INT-1: the host's held proofs; none is held in this test.
    "/projection/proof_held",
];

const SPEC_C: &str = "cr046e-spec-c";
const CAND_RUN: &str = "cr046e-cand";
/// B-pre's PASS row of spec-b's AC on CAND_RUN cites this evidence, whose artifact B-post deletes.
const EVIDENCE_RUN: &str = "cr046e-evidence";
const ARTIFACT_RUN: &str = "cr046e-artifact";
/// The ids the measured getRun's evidence links bind (snapshot.rs `evidence_links`: the JSON array
/// of the latest candidate's cited evidence ids): CAND_RUN's one row cites EVIDENCE_RUN, which the
/// hugging test checks on the reference (candidate CAND_RUN, total 1, passing 1).
const MEASURED_EVIDENCE: &str = "[\"cr046e-evidence\"]";
/// Committed at B-pre; B-post renames, rewrites or re-indexes them (seq < H, never appended).
const DECOY_COMMANDS: &str = "cr046e-decoy-commands";
const DECOY_QUESTION: &str = "cr046e-decoy-question";
const DECOY_WORK: &str = "cr046e-decoy-work";
const DECOY_REWORK: &str = "cr046e-decoy-rework";
/// B-pre's last event (seq H); B-post deletes it.
const SENTINEL: &str = "cr046e-sentinel";

fn body_of(reply: Reply) -> R<Value> {
    if reply.status != 200 {
        return Err(format!(
            "HTTP {}: {:?}",
            reply.status,
            String::from_utf8_lossy(&reply.body)
        )
        .into());
    }
    reply.json()
}

/// The value at `pointer`, `None` where the body has no such member: absent is not null
/// (DC-CR046f item 4).
fn at<'a>(body: &'a Value, pointer: &str) -> Option<&'a Value> {
    body.pointer(pointer)
}

/// A value at a pointer as a failure shows it: its JSON, or `absent`.
fn shown(value: Option<&Value>) -> String {
    value.map_or_else(|| "absent".to_owned(), Value::to_string)
}

/// DC-CR046f item 1 (CR046I-600): the hugging verdict. The measured answer is S1's iff its status
/// is the reference's (200) and its body, parsed as JSON, is exactly equal to the reference body:
/// `serde_json::Value` equality, so each object's key set, each array's length and order, each
/// number's representation and null against absent all count. Nothing else decides.
fn same_answer(reference: &Value, status: u16, observed: Option<&Value>) -> bool {
    status == 200 && observed == Some(reference)
}

/// Explains an unequal answer, never decides it: each JSON pointer where `a` (expected) and `b`
/// (observed) differ, with both sides; a member present on one side only shows `absent` on the
/// other.
fn differing(a: &Value, b: &Value, path: &str, out: &mut Vec<String>) {
    match (a, b) {
        (Value::Object(x), Value::Object(y)) => {
            let keys: BTreeSet<&String> = x.keys().chain(y.keys()).collect();
            for key in keys {
                let path = format!("{path}/{}", key.replace('~', "~0").replace('/', "~1"));
                match (x.get(key), y.get(key)) {
                    (Some(p), Some(q)) => differing(p, q, &path, out),
                    (p, q) => out.push(format!(
                        "{path}: expected {} observed {}",
                        shown(p),
                        shown(q)
                    )),
                }
            }
        }
        (Value::Array(x), Value::Array(y)) if x.len() == y.len() => {
            for (i, (p, q)) in x.iter().zip(y).enumerate() {
                differing(p, q, &format!("{path}/{i}"), out);
            }
        }
        _ if a != b => out.push(format!("{path}: expected {a} observed {b}")),
        _ => {}
    }
}

/// A step of a JSON path: an object member or an array element.
#[derive(Clone, Debug)]
enum Step {
    Key(String),
    Index(usize),
}

fn pointer_of(path: &[Step]) -> String {
    path.iter()
        .map(|step| match step {
            Step::Key(key) => format!("/{}", key.replace('~', "~0").replace('/', "~1")),
            Step::Index(i) => format!("/{i}"),
        })
        .collect()
}

/// Every path of `value`: the root, each object member and each array element, interior nodes
/// included.
fn json_paths(value: &Value, prefix: &mut Vec<Step>, out: &mut Vec<Vec<Step>>) {
    out.push(prefix.clone());
    match value {
        Value::Object(map) => {
            for (key, member) in map {
                prefix.push(Step::Key(key.clone()));
                json_paths(member, prefix, out);
                prefix.pop();
            }
        }
        Value::Array(items) => {
            for (i, item) in items.iter().enumerate() {
                prefix.push(Step::Index(i));
                json_paths(item, prefix, out);
                prefix.pop();
            }
        }
        _ => {}
    }
}

/// The other JSON number of the same magnitude: an integer as its exact `f64` (`56` -> `56.0`),
/// or an integral float as that integer (`56.0` -> `56`). Absent when the value is not an exact
/// 53-bit magnitude.
fn same_magnitude(n: &serde_json::Number) -> Option<Value> {
    if n.is_i64() || n.is_u64() {
        let f = if let Some(i) = n.as_i64() {
            let f = i as f64;
            if f as i64 != i {
                return None;
            }
            f
        } else {
            let u = n.as_u64()?;
            let f = u as f64;
            if f as u64 != u {
                return None;
            }
            f
        };
        return serde_json::Number::from_f64(f).map(Value::Number);
    }
    if n.is_f64() {
        let f = n.as_f64()?;
        if f >= 0.0 {
            let u = f as u64;
            if u as f64 == f {
                return Some(json!(u));
            }
        } else {
            let i = f as i64;
            if i as f64 == f {
                return Some(json!(i));
            }
        }
    }
    None
}

fn node_mut<'a>(value: &'a mut Value, path: &[Step]) -> Option<&'a mut Value> {
    path.iter().try_fold(value, |node, step| match step {
        Step::Key(key) => node.get_mut(key.as_str()),
        Step::Index(i) => node.get_mut(*i),
    })
}

/// The perturbations of `reference` at `path` (DC-CR046f item 2), each a body that differs from
/// the reference there: the member removed, set null, changed keeping its type; an integer and
/// the float of the same magnitude when that float is exact (`56` and `56.0`, CR046I-800); for an
/// object an extra key (null, and a value); for an array truncated, extended, reordered.
fn perturbations(reference: &Value, path: &[Step]) -> Vec<(&'static str, Value)> {
    fn edit(
        reference: &Value,
        path: &[Step],
        change: impl FnOnce(&mut Value) -> bool,
    ) -> Option<Value> {
        let mut body = reference.clone();
        let changed = node_mut(&mut body, path).is_some_and(change);
        changed.then_some(body)
    }
    let mut out = Vec::new();
    let mut push = |kind: &'static str, body: Option<Value>| {
        if let Some(body) = body {
            out.push((kind, body));
        }
    };
    if let Some((last, parent)) = path.split_last() {
        push(
            "remove",
            edit(reference, parent, |node| match (node, last) {
                (Value::Object(map), Step::Key(key)) => map.remove(key).is_some(),
                (Value::Array(items), Step::Index(i)) if *i < items.len() => {
                    items.remove(*i);
                    true
                }
                _ => false,
            }),
        );
        push(
            "null",
            edit(reference, path, |node| {
                !node.is_null() && {
                    *node = Value::Null;
                    true
                }
            }),
        );
    }
    push(
        "change",
        edit(reference, path, |node| {
            let changed = match node {
                Value::String(text) => Some(Value::String(format!("{text}~"))),
                Value::Bool(flag) => Some(Value::Bool(!*flag)),
                Value::Number(n) => {
                    if let Some(u) = n.as_u64() {
                        Some(json!(u.checked_add(1).unwrap_or_else(|| u - 1)))
                    } else if let Some(i) = n.as_i64() {
                        Some(json!(i.checked_add(1).unwrap_or_else(|| i - 1)))
                    } else {
                        n.as_f64()
                            .and_then(|f| serde_json::Number::from_f64(f + 1.0))
                            .map(Value::Number)
                    }
                }
                Value::Null | Value::Object(_) | Value::Array(_) => None,
            };
            changed.is_some_and(|value| {
                *node = value;
                true
            })
        }),
    );
    // CR046I-800: 56 and 56.0 are different JSON numbers. The +1 change above never emits this pair.
    push(
        "same-value",
        edit(reference, path, |node| {
            let flipped = match &node {
                Value::Number(n) => same_magnitude(n),
                _ => None,
            };
            flipped.is_some_and(|value| {
                *node = value;
                true
            })
        }),
    );
    for (kind, extra) in [
        ("extra-null", Value::Null),
        ("extra-value", json!("cr046f")),
    ] {
        push(
            kind,
            edit(reference, path, |node| {
                node.as_object_mut().is_some_and(|map| {
                    !map.contains_key("cr046f-extra")
                        && map.insert("cr046f-extra".to_owned(), extra).is_none()
                })
            }),
        );
    }
    push(
        "truncate",
        edit(reference, path, |node| {
            node.as_array_mut()
                .is_some_and(|items| items.pop().is_some())
        }),
    );
    push(
        "extend",
        edit(reference, path, |node| {
            node.as_array_mut().is_some_and(|items| {
                items.push(items.first().cloned().unwrap_or(Value::Null));
                true
            })
        }),
    );
    // Reversed is a reordering iff some element differs from its mirror (compared as text).
    push(
        "reorder",
        edit(reference, path, |node| {
            node.as_array_mut().is_some_and(|items| {
                let text: Vec<String> = items.iter().map(Value::to_string).collect();
                let reorders = text.iter().zip(text.iter().rev()).any(|(p, q)| p != q);
                if reorders {
                    items.reverse();
                }
                reorders
            })
        }),
    );
    out
}

/// What the oracle meta-test tried.
#[derive(Debug, Default)]
struct MetaCounts {
    paths: usize,
    perturbations: usize,
    kinds: std::collections::BTreeMap<&'static str, usize>,
}

/// DC-CR046f item 2: the oracle (`same_answer`, explained by `differing`) over the whole of
/// `reference`. At every JSON path each perturbation must be judged a different answer and be
/// explained; so must every non-200 status and a body that is not JSON; an unchanged clone
/// (serialised and parsed back) must be judged the same answer with nothing to explain. Fails
/// if it tried nothing or left a path unreached (every member and element is removed once).
fn oracle_meta(reference: &Value) -> R<MetaCounts> {
    let mut counts = MetaCounts::default();
    let mut wrong = Vec::new();
    let mut paths = Vec::new();
    json_paths(reference, &mut Vec::new(), &mut paths);
    counts.paths = paths.len();
    let text = reference.to_string();
    for path in &paths {
        let tried = perturbations(reference, path);
        // Every path is reached: each member or element can be removed, the root gets extra keys.
        if !tried.iter().any(|(kind, _)| {
            *kind
                == if path.is_empty() {
                    "extra-null"
                } else {
                    "remove"
                }
        }) {
            wrong.push(format!("no perturbation reached {:?}", pointer_of(path)));
        }
        for (kind, body) in tried {
            counts.perturbations += 1;
            *counts.kinds.entry(kind).or_default() += 1;
            let mut why = Vec::new();
            differing(reference, &body, "", &mut why);
            // Independent of the comparator under test: the perturbed body's JSON text differs.
            let perturbed = serde_json::to_string(&body)?;
            if perturbed == text {
                wrong.push(format!("{kind} at {:?} changed nothing", pointer_of(path)));
            } else if same_answer(reference, 200, Some(&body)) || why.is_empty() {
                wrong.push(format!(
                    "{kind} at {:?}: judged the same answer: {}, explained by {why:?}",
                    pointer_of(path),
                    same_answer(reference, 200, Some(&body))
                ));
            }
        }
    }
    for status in [0, 100, 201, 204, 304, 400, 404, 409, 500, 503] {
        counts.perturbations += 1;
        *counts.kinds.entry("status").or_default() += 1;
        if same_answer(reference, status, Some(reference)) {
            wrong.push(format!(
                "status {status} with the reference body judged the same answer"
            ));
        }
    }
    counts.perturbations += 1;
    *counts.kinds.entry("not-json").or_default() += 1;
    if same_answer(reference, 200, None) {
        wrong.push("a body that is not JSON judged the same answer".to_owned());
    }
    for clone in [
        serde_json::from_str::<Value>(&text)?,
        serde_json::from_str::<Value>(&serde_json::to_string_pretty(reference)?)?,
        serde_json::from_slice::<Value>(&serde_json::to_vec(reference)?)?,
    ] {
        let mut why = Vec::new();
        differing(reference, &clone, "", &mut why);
        if !same_answer(reference, 200, Some(&clone)) || !why.is_empty() {
            wrong.push(format!(
                "an unchanged clone judged a different answer: {why:?}"
            ));
        }
    }
    if counts.paths == 0 || counts.perturbations == 0 {
        wrong.push(format!("tried nothing: {counts:?}"));
    }
    if counts.kinds.get("remove").copied().unwrap_or(0) + 1 != counts.paths {
        wrong.push(format!("not every path removed once: {counts:?}"));
    }
    if wrong.is_empty() {
        Ok(counts)
    } else {
        Err(format!(
            "{} of {} perturbations misjudged: {}",
            wrong.len(),
            counts.perturbations,
            wrong.join("; ")
        )
        .into())
    }
}

#[test]
fn s3_cr046f_oracle_absent_and_null_are_different_answers() -> R {
    // CR046I-600's shape: H's answer has run_baseline.baseline_tests null, the measured one omits it.
    let null = json!({"watermark": 56, "projection": {"ui": {"run_baseline": {"head": "c", "baseline_tests": null}}}});
    let absent = json!({"watermark": 56, "projection": {"ui": {"run_baseline": {"head": "c"}}}});
    let mut failures = Vec::new();
    for (case, reference, observed, explained) in [
        (
            "null -> absent",
            &null,
            &absent,
            "/projection/ui/run_baseline/baseline_tests: expected null observed absent",
        ),
        (
            "absent -> null",
            &absent,
            &null,
            "/projection/ui/run_baseline/baseline_tests: expected absent observed null",
        ),
    ] {
        let mut why = Vec::new();
        differing(reference, observed, "", &mut why);
        if same_answer(reference, 200, Some(observed)) || why != [explained] {
            failures.push(format!(
                "{case}: judged the same answer {}, explained {why:?}",
                same_answer(reference, 200, Some(observed))
            ));
        }
    }
    // A small body with every perturbation kind; each judged a different answer, each explained.
    let small = json!({"a": {"b": null, "c": [1, "x", true, 2.5]}, "d": []});
    let counts = oracle_meta(&small);
    eprintln!("oracle meta-test (small body): {counts:?}");
    match counts {
        Ok(counts) => {
            let kinds = [
                "remove",
                "null",
                "change",
                "extra-null",
                "extra-value",
                "truncate",
                "extend",
                "reorder",
                "same-value",
                "status",
                "not-json",
            ];
            let missing: Vec<_> = kinds
                .iter()
                .filter(|kind| !counts.kinds.contains_key(*kind))
                .collect();
            if !missing.is_empty() {
                failures.push(format!("perturbation kinds not tried: {missing:?}"));
            }
        }
        Err(error) => failures.push(error.to_string()),
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn s3_cr046f_oracle_meta_test_over_the_whole_reference_body() -> R {
    // The hugging test's reference: S1's answer, B-pre's write over the one-H fixture, read by a
    // quiescent getRun. The hugging test runs the same meta-test over its own reference.
    let dir = tempfile::Builder::new()
        .prefix("m4t02-cr046f-meta-")
        .tempdir()?;
    let host = start_host(dir.path()).await?;
    let db = dir.path().join(".hoh/state.db");
    let outcome = async {
        let f = one_h_fixture(&host, &db).await?;
        b_pre_write(&host, &db, &f).await?;
        let reference = body_of(get(&host, &format!("/v1/runs/{}", f.run)).await?)?;
        let counts = oracle_meta(&reference)?;
        eprintln!(
            "oracle meta-test: {} paths, {} perturbations {:?}: every one judged a different answer, unchanged clones the same",
            counts.paths, counts.perturbations, counts.kinds
        );
        R::Ok(())
    }
    .await;
    host.shutdown().await;
    outcome
}

/// A public.activity of the run that is not current: no getRun read selects it by kind.
fn decoy(host: &Host, run: &str, id: &str) -> NewEvent {
    event(
        host,
        run,
        id.to_owned(),
        ProducedEventKind::PublicActivity,
        json!({"run_id": run, "role": "developer", "role_epoch": 1, "attempt_id": "s3fix3-att", "activity": id, "current": false}),
    )
}

/// B-pre's write: commits through the host's writer (decoys, events and the live run's
/// run.result, then the sentinel alone, so it is seq H), then changes the run, its team, its
/// acceptance (a candidate with a PASS row of spec-b's AC and that row's evidence) and the run
/// baseline's head on a second connection, and gives the Task a
/// task.rework index row in G (phase repair).
async fn b_pre_write(host: &Host, db: &Path, f: &OneH) -> R {
    let OneH {
        run,
        live,
        generation,
        ..
    } = f;
    seed_sql(
        db,
        &format!("UPDATE runs SET state='COMPLETED' WHERE run_id='{live}';"),
    )?;
    let live_revision = sql_json(
        db,
        &format!("SELECT revision FROM runs WHERE run_id='{live}'"),
    )?[0][0]
        .as_i64()
        .ok_or("live revision")?;
    let events = vec![
        decoy(host, run, DECOY_COMMANDS),
        decoy(host, run, DECOY_QUESTION),
        decoy(host, run, DECOY_WORK),
        decoy(host, run, DECOY_REWORK),
        event(
            host,
            run,
            "cr046e-activity-pre".to_owned(),
            ProducedEventKind::PublicActivity,
            json!({"run_id": run, "role": "developer", "role_epoch": 1, "attempt_id": "s3fix3-att", "activity": "cr046e-pre", "current": true}),
        ),
        event(
            host,
            run,
            "cr046e-tracking".to_owned(),
            ProducedEventKind::AttemptTracking,
            json!({"attempt_id": "s3fix3-att", "tracking": "proc", "reason": "cr046e-pre"}),
        ),
        event(
            host,
            run,
            "cr046e-mode".to_owned(),
            ProducedEventKind::RunModeChangePending,
            json!({"from": "BUILD", "to": "PLAN", "command_id": "cr046e-mode"}),
        ),
    ];
    let cas = vec![StateCas {
        id: live.clone(),
        expected_revision: live_revision,
        change: Change::Touch(Entity::Run),
    }];
    host.store()
        .commit(Commit {
            cas,
            events,
            ..Commit::default()
        })
        .await?;
    host.store()
        .commit(Commit {
            events: vec![decoy(host, run, SENTINEL)],
            ..Commit::default()
        })
        .await?;
    seed_sql(db, &format!(
        "INSERT INTO specs(spec_id,project_id,sha256,revision) VALUES('{SPEC_B}','{project}','{sha_b}',2);
         UPDATE runs SET spec_id='{SPEC_B}', state='PAUSED', mode='AUTO', resume_state='RUNNING',
           blocked_reason='cr046e-pre', revision=revision+1 WHERE run_id='{run}';
         UPDATE role_bindings SET model='cr046e-pre', role_epoch=2 WHERE run_id='{run}' AND role='developer';
         INSERT INTO candidates(candidate_id,run_id,git_commit,git_tree,spec_sha256,environment_sha256,test_plan_sha256,source_path,state,created_at)
           VALUES('{CAND_RUN}','{run}','{commit}','{commit}','{sha_b}','{sha_b}','{sha_b}','/repo','FROZEN','2026-12-01T00:00:00Z');
         INSERT INTO requirements(requirement_id,spec_id,title,required_release,release_class)
           VALUES('REQ-901','{SPEC_B}','one-H',1,'required');
         INSERT INTO acceptance_criteria(ac_id,requirement_id,spec_id,body,check_id)
           VALUES('{AC_ONE_H}','REQ-901','{SPEC_B}','{{\"test_id\":\"TEST-901-01\"}}','s3fix3-check');
         INSERT INTO artifacts(artifact_id,sha256,path,bytes,mime)
           VALUES('{ARTIFACT_RUN}','{sha_b}','evidence/cr046e.json',2,'application/json');
         INSERT INTO evidence(evidence_id,candidate_id,attempt_id,artifact_id,check_id,kind,outcome,mode,created_at)
           VALUES('{EVIDENCE_RUN}','{CAND_RUN}','s3fix3-att','{ARTIFACT_RUN}','s3fix3-check','check','PASS','product','2026-12-01T00:00:01Z');
         INSERT INTO acceptance_results(ac_id,spec_id,candidate_id,evidence_id,status,reason)
           VALUES('{AC_ONE_H}','{SPEC_B}','{CAND_RUN}','{EVIDENCE_RUN}','PASS',NULL);
         INSERT INTO team_revisions(project_id,revision,config_json,state,created_at,applied_at)
           SELECT project_id,revision+1,config_json,'APPLIED',created_at,applied_at FROM team_revisions
           WHERE project_id='{project}' ORDER BY revision DESC LIMIT 1;
         UPDATE events SET payload_json=json_set(payload_json,'$.head','{head}') WHERE event_id='{baseline}';
         UPDATE ui_event_index SET task_id='{TASK}', kind='task.rework'
           WHERE generation={generation} AND seq=(SELECT seq FROM events WHERE event_id='{DECOY_REWORK}');",
        project = host.project_id, sha_b = "b".repeat(64), commit = "7".repeat(40), head = "6".repeat(40),
        baseline = child_id(run, "baseline")
    ))?;
    let rework = sql_json(
        db,
        &format!(
            "SELECT count(*) FROM ui_event_index WHERE generation={generation} AND task_id='{TASK}' AND kind='task.rework'"
        ),
    )?;
    if rework != json!([[1]]) {
        return Err(format!("B-pre: the Task's task.rework index row in G: {rework}").into());
    }
    Ok(())
}

/// B-post's write: every inventory read's own inputs changed in place (`Read::post`), one
/// transaction on a second connection; nothing appended.
fn b_post_in_place(host: &Host, db: &Path, f: &OneH, generation: i64, h: i64) -> R {
    let OneH { run, .. } = f;
    let sentinel = sql_json(
        db,
        &format!("SELECT seq FROM events WHERE event_id='{SENTINEL}'"),
    )?;
    if sentinel != json!([[h]]) {
        return Err(format!("B-post: the sentinel is not the measured H={h}: {sentinel}").into());
    }
    let commands = json!({"run_id": run, "commands": [{"command": "cargo test --cr046e-post", "incomplete": true}]});
    let question =
        json!({"question_id": child_id(run, "baseline_tests/question"), "text": "cr046e-post"});
    let work = json!({"review_id": "cr046e-review", "spec_revision": 3, "spec_sha256": "c".repeat(64), "git_commit": "9".repeat(40)});
    seed_sql(db, &format!(
        "BEGIN;
         DELETE FROM events WHERE event_id='{SENTINEL}';
         INSERT INTO specs(spec_id,project_id,sha256,revision) VALUES('{SPEC_C}','{project}','{sha_c}',3);
         UPDATE runs SET spec_id='{SPEC_C}', state='WAITING_EXTERNAL', mode='PLAN', resume_state='PAUSED',
           blocked_reason='cr046e-post', revision=revision+1 WHERE run_id='{run}';
         UPDATE tasks SET role='reviewer' WHERE task_id='{TASK}';
         UPDATE role_bindings SET model='cr046e-post', role_epoch=3 WHERE run_id='{run}' AND role='developer';
         INSERT INTO role_bindings(run_id,role,agent,model,role_epoch,config_revision,bound_at)
           VALUES('{run}','reviewer','codex','cr046e-post',1,0,'2026-12-01T00:00:00Z')
           ON CONFLICT(run_id,role) DO UPDATE SET model=excluded.model, role_epoch=excluded.role_epoch;
         UPDATE candidates SET state='VERIFYING' WHERE candidate_id='{CAND_RUN}';
         DELETE FROM artifacts WHERE artifact_id='{ARTIFACT_RUN}';
         INSERT INTO team_revisions(project_id,revision,config_json,state,created_at,applied_at)
           SELECT project_id,revision+1,config_json,'APPLIED',created_at,applied_at FROM team_revisions
           WHERE project_id='{project}' ORDER BY revision DESC LIMIT 1;
         UPDATE ui_index_generations SET indexed_through={below}, target_watermark={below} WHERE generation={generation};
         UPDATE ui_project_baseline_facts SET git_commit='{commit}' WHERE generation={generation} AND git_commit IS NOT NULL;
         UPDATE events SET payload_json=json_set(payload_json,'$.head','{head}') WHERE event_id='{baseline}';
         UPDATE events SET event_id='{commands_id}', payload_json='{commands}' WHERE event_id='{DECOY_COMMANDS}';
         UPDATE ui_run_baseline_process_facts SET unsettled_count=unsettled_count+1 WHERE generation={generation} AND run_id='{run}';
         UPDATE events SET event_id='{question_id}', payload_json='{question}' WHERE event_id='{DECOY_QUESTION}';
         UPDATE events SET payload_json=json_set(payload_json,'$.activity','cr046e-post') WHERE event_id='cr046e-activity-pre';
         UPDATE ui_run_winner_facts SET task_id=NULL WHERE generation={generation} AND run_id='{run}';
         UPDATE ui_task_facts SET state='COMPLETED' WHERE generation={generation} AND task_id='{TASK}';
         UPDATE events SET payload_json='{work}' WHERE event_id='{DECOY_WORK}';
         UPDATE ui_event_index SET task_id='{TASK}', kind='spec_review.opened'
           WHERE generation={generation} AND seq=(SELECT seq FROM events WHERE event_id='{DECOY_WORK}');
         UPDATE ui_event_index SET kind='cr046e.post'
           WHERE generation={generation} AND seq=(SELECT seq FROM events WHERE event_id='{DECOY_REWORK}');
         UPDATE events SET payload_json=json_set(payload_json,'$.reason','cr046e-post') WHERE event_id='cr046e-tracking';
         UPDATE events SET payload_json=json_set(payload_json,'$.to','AUTO') WHERE event_id='cr046e-mode';
         COMMIT;",
        project = host.project_id, sha_c = "c".repeat(64), commit = "9".repeat(40), head = "8".repeat(40),
        baseline = child_id(run, "baseline"), below = h - 1,
        commands_id = child_id(run, "baseline/commands"), question_id = child_id(run, "baseline_tests/question"),
    ))
}

/// The measured getRun's parameters, from its answer (the oracle makes it the reference's).
struct Measured {
    run: String,
    project: String,
    generation: i64,
    h: i64,
    task: String,
}

fn bind(p: P, m: &Measured) -> Value {
    match p {
        P::Run => json!(m.run),
        P::Project => json!(m.project),
        P::G => json!(m.generation),
        P::H => json!(m.h),
        P::Task => json!(m.task),
        P::Child(suffix) => json!(child_id(&m.run, suffix)),
        P::Text(text) => json!(text),
        P::Zero => json!(0),
    }
}

/// Every inventory read's SQL text at its measured parameters, all in one read transaction (one
/// snapshot), on a connection of its own.
fn inventory_rows(db: &Path, m: &Measured) -> R<Vec<Value>> {
    let reads = INVENTORY
        .iter()
        .map(|read| {
            let params: Vec<Value> = read.params.iter().map(|p| bind(*p, m)).collect();
            Ok(json!([inventory_sql(read)?, params]))
        })
        .collect::<Result<Vec<Value>, String>>()?;
    let output = std::process::Command::new("python3")
        .arg("-c")
        .arg("import json,sqlite3,sys\nc=sqlite3.connect(sys.argv[1],timeout=10.0,isolation_level=None)\nc.execute('BEGIN')\nrows=[c.execute(s,p).fetchall() for s,p in json.loads(sys.argv[2])]\nc.execute('COMMIT')\nc.close()\nprint(json.dumps(rows))\n")
        .arg(db)
        .arg(serde_json::to_string(&reads)?)
        .output()?;
    if !output.status.success() {
        return Err(format!(
            "inventory_rows failed: {}",
            String::from_utf8_lossy(&output.stderr)
        )
        .into());
    }
    Ok(serde_json::from_slice(&output.stdout)?)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn s3_cr046e_hugging_barriers_show_b_pre_and_none_of_b_post() -> R {
    let dir = tempfile::Builder::new()
        .prefix("m4t02-cr046e-hug-")
        .tempdir()?;
    let host = start_host(dir.path()).await?;
    let db = dir.path().join(".hoh/state.db");
    let outcome = hugging(&host, &db).await;
    host.shutdown().await;
    match &outcome {
        Ok(()) => eprintln!("hug B-pre/B-post: PASS"),
        Err(error) => {
            // One line: which checks failed, then every failure.
            let text = error.to_string();
            let mut checks: Vec<&str> = text
                .lines()
                .map(|line| line.split(':').next().unwrap_or(""))
                .collect();
            checks.dedup();
            eprintln!(
                "hug B-pre/B-post: FAIL [{}] {}",
                checks.join(","),
                text.replace('\n', " | ")
            );
        }
    }
    outcome
}

async fn hugging(host: &Host, db: &Path) -> R {
    let f = one_h_fixture(host, db).await?;
    let path = format!("/v1/runs/{}", f.run);
    let before = body_of(get(host, &path).await?)?;
    assert_eq!(
        at(&before, "/projection/ui"),
        Some(&f.expected),
        "the fixture answer at H"
    );
    // Only the first getRun to reach B-pre is the measured one; B-post is its own H read (the
    // same thread: run_projection is synchronous). The quiescent getRuns pass through.
    let measured: Arc<Mutex<Option<std::thread::ThreadId>>> = Arc::default();
    let (pre_tx, pre_rx) = tokio::sync::oneshot::channel();
    let (post_tx, post_rx) = tokio::sync::oneshot::channel();
    let pre_tx = Mutex::new(Some(pre_tx));
    let post_tx = Mutex::new(Some(post_tx));
    let (pre_release_tx, pre_release_rx) = mpsc::channel::<()>();
    let (post_release_tx, post_release_rx) = mpsc::channel::<()>();
    let pre_release_rx = Mutex::new(pre_release_rx);
    let post_release_rx = Mutex::new(post_release_rx);
    let barrier = debug_install_ui_projection_read_barrier_each(f.run.clone(), move |point| {
        let me = std::thread::current().id();
        let (sender, release) = match point {
            DebugUiProjectionReadPoint::BeforeBegin => {
                let mut first = measured
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if first.is_some() {
                    return;
                }
                *first = Some(me);
                (
                    pre_tx
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .take(),
                    &pre_release_rx,
                )
            }
            DebugUiProjectionReadPoint::AfterH => {
                if *measured
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    != Some(me)
                {
                    return;
                }
                (
                    post_tx
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .take(),
                    &post_release_rx,
                )
            }
            _ => return,
        };
        if let Some(sender) = sender {
            let _ = sender.send(());
            let released = release
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .recv_timeout(Duration::from_secs(30));
            assert!(
                released.is_ok(),
                "reader release at {point:?}: {released:?}"
            );
        }
    });
    let reader = get(host, &path);
    let writer = async {
        let release_pre = ReleaseRead(Some(pre_release_tx));
        let release_post = ReleaseRead(Some(post_release_tx));
        tokio::time::timeout(Duration::from_secs(30), pre_rx).await??;
        b_pre_write(host, db, &f).await?;
        // S1's answer, by a quiescent getRun.
        let reference = body_of(get(host, &path).await?)?;
        drop(release_pre);
        tokio::time::timeout(Duration::from_secs(30), post_rx).await??;
        let measured = Measured {
            run: f.run.clone(),
            project: host.project_id.clone(),
            generation: at(&reference, "/projection/ui/index_status/generation")
                .and_then(Value::as_i64)
                .ok_or("serving generation")?,
            h: at(&reference, "/watermark")
                .and_then(Value::as_i64)
                .ok_or("H")?,
            task: at(&reference, "/projection/ui/task/task_id")
                .and_then(Value::as_str)
                .ok_or("the Task")?
                .to_owned(),
        };
        let s1 = inventory_rows(db, &measured)?;
        // INT1-04: the RunLiveAttempts rows at S1, before B-post, on their own connection.
        let live_s1 = live_attempt_ids(db, &f.run)?;
        b_post_in_place(host, db, &f, measured.generation, measured.h)?;
        let s2 = inventory_rows(db, &measured)?;
        let live_s2 = live_attempt_ids(db, &f.run)?;
        // S2's answer, by a quiescent getRun.
        let post = body_of(get(host, &path).await?)?;
        drop(release_post);
        R::<_>::Ok((reference, post, s1, s2, live_s1, live_s2))
    };
    let (reply, wrote) = tokio::join!(reader, writer);
    drop(barrier);
    let (reference, post, s1, s2, live_s1, live_s2) = wrote?;
    let reply = reply?;
    let mut failures = Vec::new();
    // The oracle (DC-CR046f item 1): the whole response is S1's answer, (status, body as JSON)
    // exactly equal to (200, the reference body). `differing` only explains a failure.
    let observed: Option<Value> = serde_json::from_slice(&reply.body).ok();
    if !same_answer(&reference, reply.status, observed.as_ref()) {
        if reply.status != 200 {
            failures.push(format!(
                "oracle: the answer is HTTP {} ({:?}), not the projection between B-pre and B-post",
                reply.status,
                String::from_utf8_lossy(&reply.body)
            ));
        } else {
            let mut wrong = Vec::new();
            match &observed {
                Some(body) => differing(&reference, body, "", &mut wrong),
                None => wrong.push(format!(
                    "the body is not JSON: {:?}",
                    String::from_utf8_lossy(&reply.body)
                )),
            }
            failures.push(format!(
                "oracle: the answer differs from the projection between B-pre and B-post: {}",
                wrong.join("; ")
            ));
        }
    }
    // The evidence links read binds MEASURED_EVIDENCE: on the reference the candidate is CAND_RUN
    // and its one AC row passes (its evidence resolves), so links read after B-post (the
    // artifact row deleted) change the answer.
    let acceptance = at(&reference, "/projection/acceptance");
    if acceptance.and_then(|a| a.get("candidate_id")) != Some(&json!(CAND_RUN))
        || acceptance.and_then(|a| a.get("total")) != Some(&json!(1))
        || acceptance.and_then(|a| a.get("passing")) != Some(&json!(1))
    {
        failures.push(format!(
            "self-check: the reference's acceptance is not {CAND_RUN} with its one AC passing: {}",
            shown(acceptance)
        ));
    }
    // The oracle meta-test (DC-CR046f item 2) over this very reference.
    match oracle_meta(&reference) {
        Ok(counts) => eprintln!(
            "hug oracle meta-test: {} paths, {} perturbations {:?}: every one judged a different answer",
            counts.paths, counts.perturbations, counts.kinds
        ),
        Err(error) => failures.push(format!("oracle meta-test: {error}")),
    }
    // Self-checks per component: each write changes each listed component (absent counts).
    for c in COMPONENTS {
        let pre_changed = at(&reference, c.at) != at(&before, c.at);
        let post_changed = at(&post, c.at) != at(&reference, c.at);
        eprintln!(
            "hug component {}: B-pre {} B-post {} ({}; pre: {}; post: {})",
            c.at,
            if pre_changed { "changes" } else { "UNCHANGED" },
            if post_changed { "changes" } else { "UNCHANGED" },
            c.reads,
            c.pre,
            c.post
        );
        if !pre_changed {
            failures.push(format!(
                "self-check: B-pre's write leaves {} unchanged: {}",
                c.at,
                shown(at(&before, c.at))
            ));
        }
        if !post_changed {
            failures.push(format!(
                "self-check: B-post's write leaves {} unchanged: {}",
                c.at,
                shown(at(&reference, c.at))
            ));
        }
    }
    for pointer in UNTARGETED {
        eprintln!(
            "hug untargeted {pointer}: B-pre {} B-post {}",
            if at(&reference, pointer) != at(&before, pointer) {
                "changes"
            } else {
                "unchanged"
            },
            if at(&post, pointer) != at(&reference, pointer) {
                "changes"
            } else {
                "unchanged"
            }
        );
    }
    // INT1-04: B-pre and B-post do not change proof_held. This fixture holds no proof, so it stays
    // empty. RunLiveAttempts' own rows stay non-empty and equal across B-post (the fixture's
    // RUNNING attempt), so equality of an empty proof_held does not prove that read reaches the
    // output. The reaching check is `s3_low14_int1_03_attempt_alive_at_h_stays_listed_until_the_next_get_run`.
    let proof = "/projection/proof_held";
    let proof_before = at(&before, proof);
    let proof_ref = at(&reference, proof);
    let proof_post = at(&post, proof);
    if proof_before != proof_ref || proof_ref != proof_post || proof_ref != Some(&json!([])) {
        failures.push(format!(
            "INT1-04: proof_held is not empty and unchanged across B-pre and B-post: before {} reference {} post {}",
            shown(proof_before),
            shown(proof_ref),
            shown(proof_post)
        ));
    }
    if live_s1 != live_s2 || live_s1.is_empty() {
        failures.push(format!(
            "INT1-04: RunLiveAttempts rows are not a non-empty value B-post leaves unchanged: S1 {live_s1:?} S2 {live_s2:?}"
        ));
    }
    // Self-checks per named read (CR046F6-01): its own rows at the measured parameters differ
    // between S1 and S2, so a read that alone comes from S2 sees B-post's write.
    for (n, (read, (one, two))) in INVENTORY.iter().zip(s1.iter().zip(&s2)).enumerate() {
        let changed = one != two;
        eprintln!(
            "hug read {} {}/{} {:?}: {} S1 {one} S2 {two} (post: {})",
            n + 1,
            read.key,
            read.stmt,
            read.params,
            if changed { "changes" } else { "UNCHANGED" },
            read.post
        );
        if !changed {
            failures.push(format!(
                "self-check: B-post's write leaves inventory read {} {}/{} unchanged at its measured parameters: {one}",
                n + 1,
                read.key,
                read.stmt
            ));
        }
    }
    if failures.is_empty() {
        Ok(())
    } else {
        eprintln!(
            "hug before={before}\nhug reference={reference}\nhug post={post}\nhug observed=HTTP {} {}",
            reply.status,
            String::from_utf8_lossy(&reply.body)
        );
        Err(failures.join("\n").into())
    }
}

/// CR046I-800: a same-magnitude integer and float (`56` and `56.0`) are different JSON numbers.
/// The perturbation generator must emit that pair both ways, and the oracle must judge them apart.
#[test]
fn s3_low14_cr046i_800_same_value_integer_and_float_are_different_answers() {
    let integer = json!({"watermark": 56});
    let float = json!({"watermark": 56.0});
    assert_ne!(integer, float, "56 and 56.0 are different JSON numbers");
    let path = vec![Step::Key("watermark".to_owned())];
    let shown = |bodies: &[(&str, Value)]| {
        bodies
            .iter()
            .map(|(kind, body)| format!("{kind}={}", body["watermark"]))
            .collect::<Vec<_>>()
    };
    let from_int = perturbations(&integer, &path);
    let from_float = perturbations(&float, &path);
    let mut failures = Vec::new();
    if !from_int
        .iter()
        .any(|(kind, body)| *kind == "same-value" && body == &float)
    {
        failures.push(format!(
            "CR046I-800: integer 56 does not perturb to float 56.0: {}",
            shown(&from_int).join(", ")
        ));
    }
    if !from_float
        .iter()
        .any(|(kind, body)| *kind == "same-value" && body == &integer)
    {
        failures.push(format!(
            "CR046I-800: float 56.0 does not perturb to integer 56: {}",
            shown(&from_float).join(", ")
        ));
    }
    if same_answer(&integer, 200, Some(&float)) {
        failures.push("CR046I-800: 56 and 56.0 judged the same answer".to_owned());
    }
    let mut why = Vec::new();
    differing(&integer, &float, "", &mut why);
    if why.is_empty() {
        failures.push("CR046I-800: differing does not explain 56 against 56.0".to_owned());
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// INT1-05: one blank line between `degraded_tracking` and the doc comment of `run_live_attempts`.
#[test]
fn s3_low14_int1_05_blank_line_before_run_live_attempts() {
    let path =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../hoh-core/src/persistence/commands.rs");
    let text = std::fs::read_to_string(&path).expect("read commands.rs");
    let want = "rows.collect::<Result<_, _>>().map_err(sqlite_error)\n}\n\n/// The attempts of run";
    assert!(
        text.contains(want),
        "INT1-05: missing blank line before run_live_attempts"
    );
}
