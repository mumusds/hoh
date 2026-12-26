//! ADR-045 DC-S2C-E2E: every reader the live driver and judge use, exercised non-live on artefacts the PRODUCT wrote in
//! a real run. The real host on a temp project of TEST-011-05's world (`common::world`: its scripted agents on the
//! world's own PATH, never an agent installed on this machine), each family the live test covers fed a committed
//! recording (claude 2.1.318 `tool-success`, pi 1.5.0 `rpc-prompt`, codex App Server v1 0.166.0 `app-server-turn`,
//! codex exec 0.166.0 `exec`, codex App Server v2 0.174.0 `app-server-read-file-success` whose final answer is held),
//! the run settled, then the driver's OWN read path (the functions the ignored live test calls: the compat manifest,
//! the raw log directory and its frames, the store's rows, getRun, the timeline and the event stream, the public
//! payloads) and its judge, which gives each attempt the verdict its recording warrants; forgeries on top of the
//! product-written instance are refused. The exec turn runs twice: admitted as the product's own exec admission test
//! admits it (the App Server entry's exec supplemental group all PASS, ADR-043 decision 1), PASS; and not admitted
//! (the fake refuses `exec resume --help`), which DC-S2-VERDICT's row (a) makes a FAIL whose public channel reason
//! carries the product's own unsupported diagnostic (ADR-045 decision 6 item 5). What only a live turn can give (the process observation under the snapshot,
//! a counted read while the turn runs, the developer's commit, two tool reads) is named with why, never passed.

mod frames;
mod reach;

use super::app_common::world::{self, World};
use super::driver::{self, AttemptJudged, AttemptScope, CancelOrder, Followed, Snapshot, Watch};
use super::faults::{Rule, Tag};
use super::host_io::{self, R};
use super::judge::{self, Part};
use super::observe;
use super::turn;
use super::verdict::{Fault, Probe, Row, Seen, Status};
use hoh_app::host::Host;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;

/// `Err(why)` unless `cond`: a reader that does not hold on the product's instance is a finding, not a stop.
macro_rules! ensure {
    ($cond:expr, $($why:tt)+) => {
        if !$cond {
            return Err(format!($($why)+).into());
        }
    };
}

/// One family the live test covers, as one attempt of a product run gives it.
struct Case {
    /// The family the judge must judge the attempt's stream under (the product's manifest selection).
    family: &'static str,
    task: &'static str,
    role: &'static str,
    agent: &'static str,
    /// The committed recording its scripted agent replays (tests/fixtures/protocol).
    recording: &'static str,
    /// The attempt's raw log the product writes (layout.rs, the adapters' names).
    raw: &'static str,
    /// What the recording warrants: its final answer, its tool reads (the tool's argument, its output), its tool
    /// pairs.
    reply: &'static str,
    files: &'static [(&'static str, &'static str)],
    tools: usize,
    /// The checks the recording warrants FAILING, each with what its reason carries: none for a turn whose public
    /// stream the product admitted; for an exec turn it did not admit ([`EXEC_UNADMITTED`]), decision 6 item 5's FAIL
    /// and what follows from a stream of diagnostics only.
    fails: &'static [(&'static str, &'static [&'static str])],
}

/// claude, pi and codex's App Server v1 in one run, as the live test's default team: the developer's task id carries a
/// `%`, which the product's attempt directory escapes (layout.rs `component`).
const TEAM: &[Case] = &[
    Case {
        family: "claude-stream-json-v1",
        task: "T%E2E-DEV",
        role: "developer",
        agent: "claude",
        recording: "claude/2.1.318/tool-success",
        raw: "stdout.jsonl",
        reply: "HOH_SAMPLE_OK",
        files: &[("echo hoh", "hoh")],
        tools: 1,
        fails: &[],
    },
    Case {
        family: "pi-rpc-v1",
        task: "T-E2E-QA",
        role: "qa",
        agent: "pi",
        recording: "pi/1.5.0/rpc-prompt",
        raw: "stdout.jsonl",
        reply: "HOH_SAMPLE_OK",
        files: &[],
        tools: 0,
        fails: &[],
    },
    Case {
        family: "codex-app-server-v1",
        task: "T-E2E-RV",
        role: "reviewer",
        agent: "codex",
        recording: "codex/0.166.0/app-server-turn",
        raw: "app-server.stdout.jsonl",
        reply: "HOH_SAMPLE_OK",
        files: &[],
        tools: 0,
        fails: &[],
    },
];

/// codex's App Server degraded to exec (TEST-011-05's codex-exec mode: the developer bound to codex), its exec turn
/// admitted ([`World::answer_exec_resume_help`]).
const EXEC: &[Case] = &[Case {
    family: "codex-exec-v1",
    task: "T-E2E-EXEC",
    role: "developer",
    agent: "codex",
    recording: "codex/0.166.0/exec",
    raw: "exec.stdout.jsonl",
    reply: "HOH_SAMPLE_OK",
    files: &[],
    tools: 0,
    fails: &[],
}];

/// The same exec turn NOT admitted: the fake refuses `exec resume --help`, so the App Server entry's exec supplemental
/// request conformance does not PASS and the product writes the turn's frames as `public_stream_unsupported`
/// diagnostics (docs/m4-native-public-streams.md l.43, ADR-043 decision 1). Decision 6 item 5: a FAIL whose detail
/// carries that diagnostic with the product's reason (the supplemental cases not PASS); with no message and no mapped
/// part the reply marker and the mapped usage frames fail too; DC-S2-VERDICT's row (a).
const EXEC_UNADMITTED: &[Case] = &[Case {
    family: "codex-exec-v1",
    task: "T-E2E-EXEC-NA",
    role: "developer",
    agent: "codex",
    recording: "codex/0.166.0/exec",
    raw: "exec.stdout.jsonl",
    reply: "HOH_SAMPLE_OK",
    files: &[],
    tools: 0,
    fails: &[
        (
            "public_channel",
            &[
                "public_stream_unsupported",
                "codex-cli 0.166.0 / exec",
                "supplemental/exec/request_conformance",
            ],
        ),
        ("markers", &["reply_marker"]),
        ("raw_usage", &["has no persisted part"]),
    ],
}];

/// codex 0.174.0, whose recorded helps and App Server schema select `codex-app-server-v2` (product_public_streams'
/// `world_174`): its final answer held until its `item/completed`.
const HELD: &[Case] = &[Case {
    family: "codex-app-server-v2",
    task: "S2BP-E2E",
    role: "s2bp_e2e",
    agent: "codex",
    recording: "codex/0.174.0/app-server-read-file-success",
    raw: "app-server.stdout.jsonl",
    reply: "HOH-S1B-7a33c8baddb0b0ff5b6d7c6f610328e2",
    files: &[(
        "hoh-read-da02573c.txt",
        "HOH-S1B-7a33c8baddb0b0ff5b6d7c6f610328e2",
    )],
    tools: 1,
    fails: &[],
}];

/// The cancel the live run makes once its turns settled (driver::cancel_trigger).
const SETTLED: &str = "the three turns SETTLED";

/// The checks a recorded scripted turn does not warrant, each with why (DC-S2C-E2E: named, never passed). The first
/// two hold where the run gives them (reach.rs: (f) a derived turn with two tool pairs, (g) a turn held open for the
/// driver's counted read); `closure` and `result_file` only a live turn gives (S2C2-R-104: reach.rs (c)'s writer turns
/// write their TaskResult to the bridge and commit nothing, and [`scope`] gives no result file, so the check is never
/// judged here).
const LIVE_ONLY: &[(&str, &str)] = &[
    (
        "tool_pairs",
        "two tool reads of the live turn's seed files; a recording has the tool pairs it has (checked below)",
    ),
    (
        "prefix_before_end",
        "a counted read while the turn runs (follow's before-read): a recorded turn ends before the driver's poll",
    ),
    (
        "closure",
        "the process observation of a live turn under the snapshot (observe::sample): a scripted agent is no snapshot",
    ),
    (
        "result_file",
        "the developer's commit of t014-05-result.md with its two seed-file markers (driver::judge_check fills it from \
         the live project's git log, developer only): a scripted turn commits no such file",
    ),
];

/// The world's agents as the snapshot registration agent_snapshot.py would make of them (`<root>/bin/<agent>`, each a
/// script that is its own implementation, its sha256 and its `--version` line): what compat_holds compares the
/// product's manifest entry with.
fn snapshot_of(world: &World, versions: &[(&str, &str)]) -> R<Snapshot> {
    // The product's launcher is the PATH entry as given (`<world>/bin/<agent>`), its implementation the launcher's
    // canonical path: one root for both while the world's directory is canonical.
    let root = world.dir.path().to_path_buf();
    ensure!(
        std::fs::canonicalize(&root)? == root,
        "the world's directory {} is not canonical (TMPDIR)",
        root.display()
    );
    let mut agents = serde_json::Map::new();
    for (agent, version_line) in versions {
        let rel = format!("bin/{agent}");
        let sha: String = <sha2::Sha256 as sha2::Digest>::digest(std::fs::read(root.join(&rel))?)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        agents.insert(
            (*agent).to_owned(),
            json!({"launcher_relpath": rel, "implementation_relpath": rel, "launcher_sha256": sha,
                "implementation_sha256": sha, "version_line": version_line}),
        );
    }
    Ok(Snapshot {
        root,
        registration: json!({"snapshot_id": "s2c2-fix2-e2e", "agents": agents,
            "node": {"relpath": "tools/python3"}}),
    })
}

/// One settled attempt as the driver's read path read it from the product's store, raw logs and manifest.
struct Read {
    case: &'static Case,
    row: Value,
    followed: Followed,
    after: (bool, i64, Value, Vec<Value>),
    order: CancelOrder,
    judged: AttemptJudged,
}

/// What the run as a whole gives the driver: its manifest, activities, native sessions and attempt rows, and what does
/// not hold of the run's own rows.
struct RunRead {
    manifest: Value,
    activities: Vec<judge::Activity>,
    sessions: Vec<Value>,
    rows: Vec<Value>,
    problems: Vec<String>,
}

/// The run the product made of `cases` (each case's task READY on the run `run`), settled, read by the driver's own
/// functions: the store's rows of the run as a whole.
async fn read_run(project: &Path, run: &str, cases: &'static [Case]) -> R<RunRead> {
    for case in cases {
        let attempt = format!("{}/attempt-1", case.task);
        world::until(
            project,
            &format!(
                "SELECT count(*) FROM attempts WHERE attempt_id = {} AND state NOT IN ('PREPARED', 'STARTING', \
                 'RUNNING')",
                host_io::quoted(&attempt)
            ),
            "1",
            Duration::from_secs(90),
        )
        .await
        .map_err(|e| format!("{attempt}: {e}"))?;
    }
    let mut problems = Vec::new();
    let (state, closed) = driver::run_state(project, run)?;
    if state != "RUNNING" || closed {
        problems.push(format!(
            "the run before its cancel: {state}, round closed {closed}"
        ));
    }
    // Unended attempts of the cases (a Commander turn of the run's own may still run: it is not the driver's).
    let left = driver::drained(project).await;
    for case in cases {
        let id = format!("{}/attempt-1", case.task);
        if left
            .as_array()
            .into_iter()
            .flatten()
            .any(|r| r["attempt_id"] == id.as_str())
        {
            problems.push(format!("{id} left unended: {left}"));
        }
    }
    if driver::project_id(project).is_none_or(|id| id.is_empty()) {
        problems.push("no project id".to_owned());
    }
    let rows = driver::attempts(project, run)?;
    if rows.len() != cases.len() {
        problems.push(format!("one attempt per task: {rows:?}"));
    }
    // The team's run: the driver's cancel trigger fires on its three settled turns, as the live run's does.
    if cases.len() == driver::ROLES.len() {
        let states: BTreeMap<String, String> = rows
            .iter()
            .map(|r| {
                (
                    r["role"].as_str().unwrap_or_default().to_owned(),
                    r["state"].as_str().unwrap_or_default().to_owned(),
                )
            })
            .collect();
        let trigger = driver::cancel_trigger(&states, &state, closed);
        if trigger.as_deref() != Some(SETTLED) {
            problems.push(format!("the cancel trigger: {trigger:?}"));
        }
    }
    Ok(RunRead {
        manifest: Value::Null,
        activities: Vec::new(),
        sessions: Vec::new(),
        rows,
        problems,
    })
}

/// The reads the driver makes last, once its after-reads are done and the run is cancelled (driver::main, then
/// judge_check): the native sessions, the compat manifest, then the run's activities.
fn final_reads(project: &Path, run: &str, whole: &mut RunRead) -> R {
    whole.sessions = host_io::native_sessions(project)?;
    let manifest_bytes = driver::read_manifest(project).ok_or("no compat manifest")?;
    whole.manifest = driver::manifest_value(Some(&manifest_bytes));
    whole.activities = driver::run_activities(project, run)?;
    Ok(())
}

/// One case's attempt as the driver observed it before its final reads.
struct Observed {
    case: &'static Case,
    id: String,
    row: Value,
    followed: Followed,
    after: (bool, i64, Value, Vec<Value>),
    order: CancelOrder,
}

/// One case's attempt read by the driver's functions while the host runs: every artefact checked against what the
/// product writes.
async fn read_case(
    host: &Host,
    project: &Path,
    run: &str,
    whole: &RunRead,
    case: &'static Case,
    before: Vec<driver::CountedRead>,
) -> R<Observed> {
    let id = format!("{}/attempt-1", case.task);
    let row = whole
        .rows
        .iter()
        .find(|r| r["attempt_id"] == id.as_str())
        .cloned()
        .ok_or_else(|| format!("no attempts row of {id}: {:?}", whole.rows))?;
    ensure!(
        row["task_id"] == case.task
            && row["role"] == case.role
            && row["agent"] == case.agent
            && row["state"] == "SETTLED"
            && row["cancel_requested"] == 0,
        "the attempts row: {row}"
    );
    let binding = driver::staffing_binding(project, run, case.role)?
        .ok_or_else(|| format!("no role_bindings row of {}", case.role))?;
    ensure!(
        turn::staffing_refusal(Some(&binding)).is_none(),
        "the role binding: {binding}"
    );
    ensure!(
        !driver::native_cancel_seen(project, &id)?,
        "a native cancel"
    );
    // The raw log directory and its frames: the product's own file, read by the driver's tail.
    let log = hoh_core::layout::attempt_logs(project, &id).join(case.raw);
    let (raw_file, wrote) = driver::own_raw_log(project, &id, case.agent);
    ensure!(
        wrote && raw_file == case.raw,
        "the driver finds no raw log {} (found {raw_file:?}); the product wrote {} ({} bytes)",
        case.raw,
        log.display(),
        std::fs::metadata(&log).map_or(0, |m| m.len())
    );
    let (mut offsets, mut frames) = (BTreeMap::new(), BTreeMap::new());
    let faults = driver::observed_faults(project, &id, case.agent, &mut offsets, &mut frames);
    ensure!(
        faults.is_empty(),
        "fault frames in a recorded success: {faults:?}"
    );
    let bytes = std::fs::read(&log)?;
    ensure!(
        frames.get(&log).map(Vec::len) == Some(bytes.split(|b| *b == b'\n').count() - 1),
        "the driver's tail reads {:?} frames of the product's {} lines",
        frames.get(&log).map(Vec::len),
        bytes.split(|b| *b == b'\n').count() - 1
    );
    let mut followed = Followed {
        attempt: id.clone(),
        role: case.role.into(),
        agent: case.agent.into(),
        pid: row["pid"].as_u64().and_then(|p| u32::try_from(p).ok()),
        state: row["state"].as_str().unwrap_or_default().into(),
        failure: row["failure_reason"].as_str().map(str::to_owned),
        faults,
        before,
        ..Default::default()
    };
    // getRun, the timeline and the event stream.
    let after = driver::after_read(host, run, &followed).await?;
    ensure!(
        after.2["watermark"].as_i64() == Some(after.1),
        "getRun: {}",
        after.2
    );
    ensure!(!after.3.is_empty(), "no timeline item up to H {}", after.1);
    let info = hoh_client::HostInfo {
        pid: std::process::id(),
        socket: host.socket.clone(),
        token: host.token.clone(),
    };
    let seen = {
        let (port, run, id) = (host.port, run.to_owned(), id.clone());
        tokio::task::spawn_blocking(move || driver::reconnect(&info, port, &run, &id)).await?
    };
    ensure!(seen["holds"] == true, "the reconnect: {seen}");
    followed.reconnect = Some(seen);
    let order = CancelOrder {
        terminal_seq: driver::terminal_seq(project, &id)?,
        cancel_seq: None,
    };
    ensure!(order.terminal_seq.is_some(), "no terminal attempt.moved");
    Ok(Observed {
        case,
        id,
        row,
        followed,
        after,
        order,
    })
}

/// One case's attempt judged as the driver judges it, on the reads it makes last ([`final_reads`]): the native
/// sessions, the projection's last activity at the after-read's H against the run's activities, the attempt's checks.
fn judge_case(
    project: &Path,
    run: &str,
    whole: &RunRead,
    seen: Observed,
    snap: &Snapshot,
) -> R<Read> {
    let Observed {
        case,
        id,
        row,
        followed,
        after,
        order,
    } = seen;
    ensure!(
        whole.sessions.iter().any(|s| s["agent"] == case.agent
            && s["cli_version"].as_str().is_some_and(|v| !v.is_empty())),
        "the native sessions: {:?}",
        whole.sessions
    );
    judge::last_activity_holds(
        &whole.activities,
        u64::try_from(after.1)?,
        &after.2["projection"]["ui"]["last_activity"],
    )?;
    // The order against the run's CancelRun from the product's own event (S2D2-RCA-006): the judge's reads come last,
    // after the run's cancel.
    let order = CancelOrder {
        cancel_seq: driver::other_cancel_seq(project, run)?,
        ..order
    };
    ensure!(
        order.cancel_seq.is_some(),
        "no run.cancel_requested of the run's CancelRun"
    );
    let (cancel, _) = driver::attempt_cancel(None, Some(SETTLED), &row, order);
    let judged = driver::attempt_checks(
        project,
        &whole.manifest,
        snap,
        &whole.activities,
        &followed,
        Some(&after),
        &scope(run, case, cancel.as_ref(), order),
    )?;
    let granted = driver::selected_families(&whole.manifest, case.agent);
    let granted: Vec<&str> = granted.iter().map(String::as_str).collect();
    ensure!(
        judged
            .parts
            .iter()
            .all(|p| judge::judged_family(&p.native_stream, &granted) == case.family),
        "judged under {granted:?}, not {}",
        case.family
    );
    ensure!(
        judged.parts.iter().any(|p| p.received_offset > Some(0)),
        "no part beyond the raw log's first frame: the test would not reach the offsets"
    );
    provenance(project, &id, case, whole, &judged)?;
    // E2''s gate-record inputs (CR-061) as the driver's reader reads the product's own gate.jsonl: the scripted agents
    // are scripts, so one verified E2 record of the agent's implementation whose stamp is the driver's own stat.
    let implementation = snap.implementation(case.agent);
    let gate = observe::GateFacts::read(&observe::gate_record(project, &id), &implementation);
    ensure!(
        gate.verified("E2", &implementation).is_ok()
            && gate.verified("E1", &implementation).is_err(),
        "the product's gate.jsonl as E2' reads it: {:?} {}",
        gate.verified("E2", &implementation),
        gate.json()
    );
    fault_ordinal(&id, &judged)?;
    Ok(Read {
        case,
        row,
        followed,
        after,
        order,
        judged,
    })
}

/// What the judge judged is what the product wrote, never a hand-made shape fed to the read path: the manifest is the
/// product's file (compat_manifest.rs), the raw sources the product's files in the attempt's directory (layout.rs)
/// with their bytes, the parts the store's public events of the attempt (counted here apart from public_parts).
fn provenance(project: &Path, id: &str, case: &Case, whole: &RunRead, judged: &AttemptJudged) -> R {
    let file = hoh_core::compat_manifest::path(project);
    ensure!(
        whole.manifest == serde_json::from_slice::<Value>(&std::fs::read(&file)?)?,
        "the judged manifest is not the product's {}",
        file.display()
    );
    let dir = hoh_core::layout::attempt_logs(project, id);
    ensure!(
        judged.log == dir.join(case.raw),
        "the judged raw log {} is not the product's {}",
        judged.log.display(),
        dir.join(case.raw).display()
    );
    ensure!(!judged.sources.is_empty(), "no raw source judged");
    for (_, path, bytes) in &judged.sources {
        ensure!(
            path.parent() == Some(dir.as_path()) && std::fs::read(path)? == *bytes,
            "the judged raw source {} is not the product's file in {}",
            path.display(),
            dir.display()
        );
    }
    let stored = world::query(
        project,
        &format!(
            "SELECT group_concat(seq || ':' || kind || ':' || ifnull(json_extract(payload_json, \
             '$.received_offset'), '-'), ',') FROM (SELECT seq, kind, payload_json FROM events WHERE kind LIKE \
             'public.%' AND json_extract(payload_json, '$.attempt_id') = {} ORDER BY seq)",
            host_io::quoted(id)
        ),
    )?;
    let judged_parts = judged
        .parts
        .iter()
        .map(|p| {
            format!(
                "{}:{}:{}",
                p.seq,
                p.kind,
                p.received_offset.map_or("-".to_owned(), |o| o.to_string())
            )
        })
        .collect::<Vec<_>>()
        .join(",");
    ensure!(
        !stored.is_empty() && judged_parts == stored,
        "the judged parts {judged_parts} are not the store's {stored}"
    );
    Ok(())
}

/// F's received offset as the driver cites a fault frame (observed_faults: [`driver::fault_at`] of [`driver::tail`]'s
/// line) against the parts' as the product wrote them. Frame 0 is byte 0 too, so the frame is `first`, the first one
/// beyond frame 0 that has a part, with the parts of the frames before it set aside: a fault there has no part before
/// it, one a frame later has (read as a byte position, F's offset would be past the part at `first`).
fn fault_ordinal(id: &str, judged: &AttemptJudged) -> R {
    let stream = driver::native_stream(judged.family);
    let ours: Vec<Part> = judged
        .parts
        .iter()
        .filter(|p| p.native_stream == stream)
        .cloned()
        .collect();
    let first = ours
        .iter()
        .filter_map(|p| p.received_offset)
        .filter(|at| *at > 0)
        .min()
        .ok_or_else(|| format!("no part of {stream} beyond frame 0"))?;
    let from: Vec<Part> = ours
        .into_iter()
        .filter(|p| p.received_offset.is_none_or(|at| at >= first))
        .collect();
    let lines = driver::tail(&judged.log, &mut 0);
    let fault = |frame: u64| -> R<Fault> {
        let index = usize::try_from(frame)?;
        let (byte, _) = lines
            .get(index)
            .ok_or_else(|| format!("no frame {frame} of {} lines", lines.len()))?;
        Ok(Fault {
            family: judged.family,
            rule: Rule {
                id: "e2e",
                tag: Tag::Service,
            },
            attempt: id.to_owned(),
            at: driver::fault_at(&judged.log, index, *byte),
        })
    };
    let (at_first, after_first) = (fault(first)?, fault(first + 1)?);
    ensure!(
        turn::no_part_before_fault(id, &judged.log, &from, Some(&at_first)),
        "a fault at {} (frame {first}, the parts' first) is judged to have a part before it",
        at_first.at
    );
    ensure!(
        !turn::no_part_before_fault(id, &judged.log, &from, Some(&after_first)),
        "a fault at {} (a frame after the parts' first {first}) is judged to have none before it",
        after_first.at
    );
    Ok(())
}

/// The judge's scope of a case's attempt: no fault cancel, the run cancelled once its turns settled.
fn scope<'a>(
    run: &'a str,
    case: &'a Case,
    cancel: Option<&'a super::verdict::Cancel>,
    order: CancelOrder,
) -> AttemptScope<'a> {
    AttemptScope {
        run_id: run,
        agent: case.agent,
        default_family: driver::family_of(case.agent),
        reply: case.reply,
        files: case.files,
        result_file: None,
        cancel,
        order,
        fault_cancel: None,
    }
}

/// The verdict the driver's judge gives `read`: each check the recording warrants holds (or, one of the case's
/// [`Case::fails`], fails with what its reason must carry), each live-only one is what the recording makes of it, and
/// the turn's verdict table row is PASS, or with failing checks DC-S2-VERDICT's row (a) FAIL with their reasons.
fn verdict_of(project: &Path, run: &str, read: Read) -> R {
    let Read {
        case,
        row,
        followed,
        order,
        judged,
        ..
    } = read;
    let mut warranted = Vec::new();
    let mut wrong = Vec::new();
    for (name, class, result) in judged.checks {
        match LIVE_ONLY.iter().find(|(n, _)| *n == name) {
            Some((_, why)) => {
                // Reached when the run gives them (reach.rs (f) and (g)): then they hold.
                let fits = match name {
                    "tool_pairs" if case.tools >= 2 => result.is_ok(),
                    "tool_pairs" => result == Err(format!("{} tool pairs", case.tools)),
                    "prefix_before_end" if !followed.before.is_empty() => result.is_ok(),
                    "prefix_before_end" => {
                        result == Err("prefix_before_end NOT_OBSERVED".to_owned())
                    }
                    _ => result.is_err(),
                };
                if !fits {
                    wrong.push(format!("{name} ({why}): {result:?}"));
                }
            }
            None => {
                match (case.fails.iter().find(|(n, _)| *n == name), &result) {
                    (None, Err(e)) => wrong.push(format!("{name}: {e}")),
                    (Some(_), Ok(())) => {
                        wrong.push(format!("{name}: holds, the recording warrants a FAIL"))
                    }
                    (Some((_, needles)), Err(e)) => {
                        if let Some(missing) = needles.iter().find(|n| !e.contains(*n)) {
                            wrong.push(format!(
                                "{name}: its reason does not carry {missing:?}: {e}"
                            ));
                        }
                    }
                    (None, Ok(())) => {}
                }
                warranted.push((name, class, result));
            }
        }
    }
    ensure!(wrong.is_empty(), "the judge: {wrong:#?}");
    let watch = Watch {
        other_cancel: Some(SETTLED.to_owned()),
        run_state: "RUNNING".into(),
        ..Default::default()
    };
    let template =
        driver::turn_template(project, run, case.role, case.agent, Probe::LoggedIn, &watch)?;
    let (cancel, _) = driver::attempt_cancel(None, Some(SETTLED), &row, order);
    let facts = driver::followed_facts(
        &template,
        &row,
        &followed,
        (judged.family, &judged.log, &judged.sources, warranted),
        cancel,
        Some(true),
    );
    ensure!(
        facts
            .assertions
            .iter()
            .all(|a| (a.seen == Seen::Holds) != case.fails.iter().any(|(n, _)| *n == a.name)),
        "the assertions: {:?}",
        facts.assertions
    );
    let verdicts = turn::judge_turns(&[turn::turn_attempts(template, vec![facts])]);
    if !case.fails.is_empty() {
        // The evidence of the unadmitted turn's FAIL: its row and reasons, the product's own diagnostic among them.
        for v in &verdicts {
            eprintln!(
                "{} ({}): the verdict {:?} row {:?}: {:#?}",
                case.task,
                case.family,
                v.status(),
                v.row(),
                v.reasons()
            );
        }
    }
    let expected = if case.fails.is_empty() {
        (Status::Pass, Row::Pass)
    } else {
        (Status::Fail, Row::A)
    };
    ensure!(
        verdicts.len() == 1
            && (verdicts[0].status(), verdicts[0].row()) == expected
            && case.fails.iter().all(|(name, needles)| {
                verdicts[0].reasons().iter().any(|r| {
                    r.starts_with(&format!("{name}: ")) && needles.iter().all(|n| r.contains(n))
                })
            }),
        "the verdict, not {expected:?} with the reasons of {:?}: {:?}",
        case.fails,
        verdicts
            .iter()
            .map(|v| (v.status(), v.row(), v.reasons().to_vec()))
            .collect::<Vec<_>>()
    );
    Ok(())
}

/// `read`'s judgement of `parts` instead of the product's (forged on top of them), on the product's raw logs: the
/// checks the recording warrants.
fn judge_forged(
    project: &Path,
    whole: &RunRead,
    snap: &Snapshot,
    run: &str,
    read: &Read,
    parts: Vec<Part>,
) -> R<Vec<(&'static str, Result<(), String>)>> {
    let judged = driver::judge_attempt(
        project,
        &whole.manifest,
        snap,
        &whole.activities,
        &read.followed,
        Some(&read.after),
        &scope(run, read.case, None, read.order),
        (parts, read.judged.sources.clone()),
    )?;
    Ok(judged
        .checks
        .into_iter()
        .filter(|(name, _, _)| !LIVE_ONLY.iter().any(|(n, _)| n == name))
        .map(|(name, _, result)| (name, result))
        .collect())
}

/// `Err` unless the forgery `what` is refused by `named` (one of the checks the recording warrants that fail).
fn refused(checks: &[(&'static str, Result<(), String>)], named: &str, what: &str) -> R {
    let failing: Vec<&(&str, Result<(), String>)> =
        checks.iter().filter(|(_, r)| r.is_err()).collect();
    ensure!(
        failing.iter().any(|(n, _)| *n == named),
        "{what}: not refused by {named}: {failing:?}"
    );
    Ok(())
}

/// The forgeries every product-written instance must refuse: a part moved to another frame's received_offset, a part
/// dropped, and (the held family) the held answer's message dropped and an extra withheld id.
fn forgeries(
    project: &Path,
    whole: &RunRead,
    snap: &Snapshot,
    run: &str,
    read: &Read,
) -> Vec<String> {
    let parts = &read.judged.parts;
    // The forged parts, the check that must refuse them, and what was forged; or what there was not to forge.
    type Forged = (Vec<Part>, &'static str, &'static str);
    let mut forged: Vec<Result<Forged, String>> = Vec::new();
    let frames = read
        .judged
        .sources
        .iter()
        .map(|(_, _, bytes)| bytes.split(|b| *b == b'\n').count() - 1)
        .max()
        .unwrap_or_default() as u64;
    // A message part moved to another frame: its identity is not at that frame.
    if let Some(message) = parts
        .iter()
        .position(|p| p.kind == "public.message" && p.speaker.as_deref() == Some("assistant"))
        && let Some(at) = parts[message].received_offset
    {
        let mut moved = parts.clone();
        moved[message].received_offset = Some(if at + 1 < frames { at + 1 } else { at - 1 });
        forged.push(Ok((
            moved,
            "frame_identity",
            "a message moved to another frame",
        )));
    } else {
        forged.push(Err("no assistant message to move".to_owned()));
    }
    // A part dropped: the mapped activity frame has no persisted part.
    if let Some(usage) = parts
        .iter()
        .position(|p| p.kind == "public.activity" || p.kind == "public.usage")
    {
        let mut dropped = parts.clone();
        dropped.remove(usage);
        forged.push(Ok((dropped, "raw_usage", "an activity part dropped")));
    } else {
        forged.push(Err("no activity part to drop".to_owned()));
    }
    if read.case.family == "codex-app-server-v2" {
        match parts
            .iter()
            .find(|p| p.native_item_id.starts_with("withheld/"))
        {
            None => forged.push(Err("no held answer registration".to_owned())),
            Some(registration) => {
                // The held answer's whole message dropped: its registration ends with no complete part, no gap.
                let mut dropped = parts.clone();
                dropped.retain(|p| !(p.block_id == registration.block_id && p.complete));
                forged.push(Ok((
                    dropped,
                    "frame_identity",
                    "the held answer's message dropped",
                )));
                // An extra withheld id: a registration of a message the raw stream never opened at that frame.
                let mut extra = parts.clone();
                let mut more = registration.clone();
                more.native_item_id = more.native_item_id.replace("/message/", "/message/forged-");
                more.block_id = format!("{}-forged", more.block_id);
                more.seq = parts.iter().map(|p| p.seq).max().unwrap_or_default() + 1;
                extra.push(more);
                forged.push(Ok((extra, "frame_identity", "an extra withheld id")));
            }
        }
    }
    // Each is judged by itself, from its first frame to its last: on a thread each.
    std::thread::scope(|scope| {
        let judged: Vec<_> = forged
            .into_iter()
            .map(|forged| {
                // Its name is what a panic says of it.
                let name = match &forged {
                    Ok((_, _, what)) => (*what).to_owned(),
                    Err(missing) => missing.clone(),
                };
                std::thread::Builder::new()
                    .name(name.clone())
                    .spawn_scoped(scope, move || {
                        let (parts, named, what) = forged?;
                        let checks = judge_forged(project, whole, snap, run, read, parts)
                            .map_err(|e| format!("{what}: {e}"))?;
                        refused(&checks, named, what).map_err(|e| e.to_string())
                    })
                    .map_err(|e| format!("{name}: {e}"))
            })
            .collect();
        judged
            .into_iter()
            .filter_map(|started| match started {
                Err(e) => Some(e),
                Ok(one) => one
                    .join()
                    .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
                    .err(),
            })
            .collect()
    })
}

/// Every reader and the judge on one run of `cases`: its reads, its verdicts and its forgeries; what does not hold.
async fn arbiter(
    host: &Host,
    world: &World,
    run: &str,
    cases: &'static [Case],
    versions: &[(&str, &str)],
) -> Vec<String> {
    arbiter_with(host, world, run, cases, versions, BTreeMap::new()).await
}

/// [`arbiter`] with the counted before-reads the driver took of a case's attempt while it ran (driver::counted_read,
/// by task): what follow's loop pushes into the attempt's `Followed::before`.
async fn arbiter_with(
    host: &Host,
    world: &World,
    run: &str,
    cases: &'static [Case],
    versions: &[(&str, &str)],
    mut before: BTreeMap<&'static str, Vec<driver::CountedRead>>,
) -> Vec<String> {
    let project = world.project();
    let mut problems = Vec::new();
    let snap = match snapshot_of(world, versions) {
        Ok(snap) => snap,
        Err(e) => return vec![format!("the snapshot registration: {e}")],
    };
    let mut whole = match read_run(&project, run, cases).await {
        Ok(whole) => whole,
        Err(e) => return vec![format!("the run: {e}")],
    };
    problems.extend(whole.problems.iter().cloned());
    let mut seen = Vec::new();
    for case in cases {
        let reads = before.remove(case.task).unwrap_or_default();
        match read_case(host, &project, run, &whole, case, reads).await {
            Ok(s) => seen.push(s),
            Err(e) => problems.push(format!("{} ({}): read: {e}", case.task, case.family)),
        }
    }
    // The run's cancel, as the live run makes it once its turns settled (the HTTP command), before its final reads.
    let (accepted, answers) = host_io::cancel(
        host,
        &project,
        run,
        "t01405-done",
        "TEST-014-05 e2e: the turns settled",
    )
    .await;
    let cancelled = world::until(
        &project,
        &format!(
            "SELECT state FROM runs WHERE run_id = {}",
            host_io::quoted(run)
        ),
        "CANCELLED",
        Duration::from_secs(30),
    )
    .await;
    if !accepted || cancelled.is_err() {
        problems.push(format!("CancelRun: {answers} {cancelled:?}"));
    }
    if let Err(e) = final_reads(&project, run, &mut whole) {
        problems.push(format!("the final reads: {e}"));
        return problems;
    }
    let mut reads = Vec::new();
    for s in seen {
        let (task, family) = (s.case.task, s.case.family);
        match judge_case(&project, run, &whole, s, &snap) {
            Ok(read) => reads.push(read),
            Err(e) => problems.push(format!("{task} ({family}): read: {e}")),
        }
    }
    let kept = driver::keep_logs(&project, &project.join("../kept"));
    for case in cases {
        let dir = hoh_core::layout::component(&format!("{}/attempt-1", case.task));
        let found = kept.as_ref().is_ok_and(|k| {
            k.as_array()
                .into_iter()
                .flatten()
                .any(|k| k["attempt"] == dir.as_str() && k["name"] == case.raw)
        });
        if !found {
            problems.push(format!(
                "{}: keep_logs kept no {}: {kept:?}",
                case.task, case.raw
            ));
        }
    }
    // The forgeries need a published message and activity: an unadmitted stream has neither (its own case).
    for read in reads.iter().filter(|r| r.case.fails.is_empty()) {
        for e in forgeries(&project, &whole, &snap, run, read) {
            problems.push(format!(
                "{} ({}): forgery: {e}",
                read.case.task, read.case.family
            ));
        }
    }
    for read in reads {
        let (task, family) = (read.case.task, read.case.family);
        if let Err(e) = verdict_of(&project, run, read) {
            problems.push(format!("{task} ({family}): verdict: {e}"));
        }
    }
    // The cancelled run's rows: its state and the cancel's events.
    match (
        driver::run_state(&project, run),
        driver::other_cancel_seq(&project, run),
    ) {
        (Ok((state, _)), Ok(Some(_))) if state == "CANCELLED" => {}
        other => problems.push(format!("the cancelled run's rows: {other:?}")),
    }
    problems
}

/// The run started by the driver's own StartRun (host_io::started) on the world's approved spec.
async fn start(host: &Host, project: &Path, key: &str) -> R<String> {
    world::exec(project, &world::spec_s1("projects"))?;
    host_io::started(host, key, "Ship the parser").await
}

/// One run of TEST-011-05's codex-exec mode (codex's App Server degraded to exec, the developer bound to codex) for the
/// exec case of `cases`: its exec turn `admitted` as the product's own exec admission test admits it (the fake answers
/// `exec resume --help`, [`World::answer_exec_resume_help`]) or not (the fake refuses it, as the world's codex does).
async fn exec_run(cases: &'static [Case], admitted: bool) -> R<Vec<String>> {
    exec_run_with(cases, admitted, |_| Ok(()), |_, ()| Vec::new()).await
}

/// [`exec_run`] with `derive` run on the world once its codex is there (S2-c4: a derived exec turn), and `then`'s
/// problems on the settled run (its host still up) with what `derive` gave.
async fn exec_run_with<T>(
    cases: &'static [Case],
    admitted: bool,
    derive: impl FnOnce(&World) -> R<T>,
    then: impl FnOnce(&Path, T) -> Vec<String>,
) -> R<Vec<String>> {
    let world = World::new()?;
    world.claude(None)?;
    world.codex("gpt-6-astra")?;
    let derived = derive(&world)?;
    if admitted {
        world.answer_exec_resume_help()?;
    }
    world.pi()?;
    world.bind_installed()?;
    let registry = world.registry();
    let ready = registry.look(hoh_agents::compat::Agent::Codex)?;
    registry.exec_degraded(hoh_agents::compat::Agent::Codex, ready.entry.identity());
    let host = world::start_when_free(world.config_with(
        hoh_core::config::Config::default(),
        registry,
        None,
        None,
    ))
    .await?;
    let project = world.project();
    world::configure(
        &host,
        "exec-binding",
        world::team_revision(&project)?,
        json!({"developer":{"agent":"codex"},"commander":{"agent":"claude"}}),
    )
    .await?;
    let run = start(&host, &project, "e2e-exec").await?;
    world::ready(&project, &run, &[(cases[0].task, cases[0].role)])?;
    let mut problems = arbiter(
        &host,
        &world,
        &run,
        cases,
        &[("codex", "codex-cli 0.166.0")],
    )
    .await;
    problems.extend(then(&project, derived));
    host.shutdown().await;
    world.stop_fakes()?;
    Ok(problems)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn s2c2_fix2_e2e_the_drivers_readers_and_judge_hold_on_what_the_product_wrote() -> R {
    let mut problems = Vec::new();
    // claude, pi and codex's App Server v1 in one run.
    {
        let world = World::new()?;
        world.claude(None)?;
        let claude = world
            .claude_body(None)?
            .replace("$f/success/stdout.jsonl", "$f/tool-success/stdout.jsonl");
        world.script("claude", &claude)?;
        world.codex("gpt-6-astra")?;
        world.pi()?;
        world.bind_installed()?;
        let host = world::start_when_free(world.config()).await?;
        let project = world.project();
        let run = start(&host, &project, "e2e-team").await?;
        let tasks: Vec<(&str, &str)> = TEAM.iter().map(|c| (c.task, c.role)).collect();
        world::ready(&project, &run, &tasks)?;
        let versions = [
            ("claude", "2.1.318 (Claude Code)"),
            ("pi", "1.5.0"),
            ("codex", "codex-cli 0.166.0"),
        ];
        problems.extend(arbiter(&host, &world, &run, TEAM, &versions).await);
        host.shutdown().await;
        world.stop_fakes()?;
    }
    // codex exec (TEST-011-05's codex-exec mode), admitted and not.
    problems.extend(exec_run(EXEC, true).await?);
    problems.extend(exec_run(EXEC_UNADMITTED, false).await?);
    // codex's App Server v2 with its final answer held.
    {
        let world = world::world_174(&[HELD[0].task])?;
        let d = world.bin().join("codex.d");
        std::fs::copy(
            Path::new(world::PROTOCOL)
                .join(HELD[0].recording)
                .join("stdout.jsonl"),
            d.join(format!("{}.jsonl", HELD[0].task)),
        )?;
        std::fs::write(d.join(format!("{}.opt", HELD[0].task)), "")?;
        let host = world::start_when_free(world.config()).await?;
        let project = world.project();
        let run = start(&host, &project, "e2e-held").await?;
        world::ready(&project, &run, &[(HELD[0].task, HELD[0].role)])?;
        problems
            .extend(arbiter(&host, &world, &run, HELD, &[("codex", "codex-cli 0.174.0")]).await);
        host.shutdown().await;
        world.stop_fakes()?;
    }
    assert!(problems.is_empty(), "{problems:#?}");
    Ok(())
}
