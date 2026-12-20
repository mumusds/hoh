//! M4-T11 S2-c3, the end-to-end reach (the lead's rulings S2C2-FIX2-SWEEP-UNREACHED and
//! S2C2-FIX3-UNRECOGNISED-UNREACHED; ADR-045 DC-S2C-E2E: the input may be derived, the artefact the reader reads must
//! be the product's). Five artefacts no committed recording makes the product write, each written here by the PRODUCT
//! in a real host run of TEST-011-05's world (its scripted agents on the world's own PATH, never an agent installed on
//! this machine) from an input derived at run time from a committed recording into the test's own directory (a
//! committed recording is never edited or added), then read by the driver's own read path and judged by its judge:
//!
//! (a) a public body over 16 KiB, stored as `refs[*]` (crates/hoh-core/src/persistence/public.rs `body`, INLINE): the
//!     driver resolves the refs ([`driver::public_text`]) and the judge accepts the attempt; a ref outside the
//!     product's object store, or a ref whose bytes differ, is refused;
//! (b) `cancel.native_cancel` (crates/hoh-core/src/cancel.rs, kinds.rs), written when a CancelRun reaches a scripted
//!     turn still open: the driver's own cancel turn ([`driver::cancel_turn`]) and its judging (turn::judge_turns on
//!     the rows it feeds), its ladder rule ([`driver::cancel_ladder`]) also on forgeries of the product's ladder rows
//!     (S2C3-R-101); in a variant, a part the product commits from a frame written after the driver's last tail and
//!     before its CancelRun is judged by the cancel turn's raw_usage ([`driver::cancel_raw_usage`], S2C3-R-100), that
//!     window reached by construction (DC-S2C4-WINDOW: the stand-in's gate, made by a step the cancel turn runs between
//!     its last tail and its CancelRun, [`driver::BeforeCancel`]);
//! (c) `verification.round_closed` (crates/hoh-core/src/persistence/verification.rs), written when the verification
//!     flow the product implements closes a round: a writer's completion, then the QA's and the Reviewer's reports;
//!     the driver's reader ([`driver::run_state`]) and its cancel trigger, and the same reader while the round is open
//!     (`verification.round_opened`, the verifiers held: no closed round, S2C3-R-102);
//! (d) a timeline of more than one page at the driver's page size (`next_cursor`, persistence/timeline.rs): the
//!     driver's after-read pages through all of it, its watermark and last activity the product's getRun's;
//! (e) a held final answer completed with a display decision the product's normaliser does not recognise
//!     (crates/hoh-agents/src/public_stream.rs `publish_held`): the `final_answer_display_unrecognised` diagnostic and
//!     the uncategorised `final_answer_blocked` notice, read by the judge's unrecognised-decision reader on the block
//!     id the product persists.
//!
//! And two checks the main E2E names live-only (its LIVE_ONLY), reached here: (f) `tool_pairs` on a turn with two tool
//! pairs, (g) `prefix_before_end` on a counted before-read ([`driver::counted_read`], the read follow's loop takes)
//! while a scripted turn is held open.

use super::super::app_common::world::{self, World};
use super::super::driver::{self, Followed, Markers};
use super::super::host_io::{self, R};
use super::super::judge::{self, Classes};
use super::super::observe;
use super::super::turn;
use super::super::verdict::{Probe, Row, Seen, Status};
use super::{Case, arbiter, arbiter_with, snapshot_of, start};
use hoh_app::host::Host;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// `Err(why)` unless `cond`.
macro_rules! ensure {
    ($cond:expr, $($why:tt)+) => {
        if !$cond {
            return Err(format!($($why)+).into());
        }
    };
}

/// claude 2.1.318's version line as its fake answers it.
const CLAUDE: (&str, &str) = ("claude", "2.1.318 (Claude Code)");

/// The committed recording (a) and (d) derive theirs from (tests/fixtures/protocol).
const TOOL_SUCCESS: &str = "claude/2.1.318/tool-success";

/// The claude turn of (a): `tool-success` with its final message lengthened past 16 KiB ([`long_body`]).
const REFS: &[Case] = &[Case {
    family: "claude-stream-json-v1",
    task: "T-E2E-REFS",
    role: "developer",
    agent: "claude",
    recording: TOOL_SUCCESS,
    raw: "stdout.jsonl",
    reply: "HOH_SAMPLE_OK",
    files: &[("echo hoh", "hoh")],
    tools: 1,
    fails: &[],
}];

/// The claude turn of (d): `tool-success` with [`PAGE_NOTES`] assistant messages more before its final one.
const PAGES: &[Case] = &[Case {
    family: "claude-stream-json-v1",
    task: "T-E2E-PAGES",
    role: "developer",
    agent: "claude",
    recording: TOOL_SUCCESS,
    raw: "stdout.jsonl",
    reply: "HOH_SAMPLE_OK",
    files: &[("echo hoh", "hoh")],
    tools: 1,
    fails: &[],
}];

/// The driver's page size (host_io::timeline_blocking's `limit`).
const PAGE: usize = 200;

/// The assistant messages (d) adds: one public part each, so the run's timeline has more than [`PAGE`] items.
const PAGE_NOTES: usize = 240;

/// The held turn of (e): 0.174.0's `app-server-read-file-success` with its final answer's completion carrying a
/// display decision the normaliser does not recognise ([`unrecognised_174`]). Its reply marker is never published (the
/// notice stands for the answer), so the recording warrants the reply-marker check's FAIL and DC-S2-VERDICT's row (a).
const UNRECOGNISED: &[Case] = &[Case {
    family: "codex-app-server-v2",
    task: "S2BP-E2E-UNREC",
    role: "s2bp_e2e_unrec",
    agent: "codex",
    recording: "codex/0.174.0/app-server-read-file-success",
    raw: "app-server.stdout.jsonl",
    reply: "HOH-S1B-7a33c8baddb0b0ff5b6d7c6f610328e2",
    files: &[(
        "hoh-read-da02573c.txt",
        "HOH-S1B-7a33c8baddb0b0ff5b6d7c6f610328e2",
    )],
    tools: 1,
    fails: &[("markers", &["reply_marker"])],
}];

/// The committed recording's frames as JSON values.
fn frames_of(recording: &str) -> R<Vec<Value>> {
    std::fs::read_to_string(
        Path::new(world::PROTOCOL)
            .join(recording)
            .join("stdout.jsonl"),
    )?
    .lines()
    .map(|l| serde_json::from_str(l).map_err(Into::into))
    .collect()
}

/// `frames` as a raw log (one JSON line each) in the test's own directory `<world>/derived/<name>`: its path.
fn derived(world: &World, name: &str, frames: &[Value]) -> R<PathBuf> {
    let dir = world.dir.path().join("derived");
    std::fs::create_dir_all(&dir)?;
    let path = dir.join(name);
    std::fs::write(
        &path,
        frames.iter().map(|f| format!("{f}\n")).collect::<String>(),
    )?;
    Ok(path)
}

/// The index of the recording's last assistant frame with a text block (its final message).
fn final_message(frames: &[Value]) -> R<usize> {
    frames
        .iter()
        .rposition(|f| {
            f["type"] == "assistant"
                && f["message"]["content"]
                    .as_array()
                    .is_some_and(|c| c.iter().any(|b| b["type"] == "text"))
        })
        .ok_or_else(|| "no assistant text frame".into())
}

/// `frames` with the final message's text (and its `result`, which repeats it) set to `text`.
fn with_final_text(mut frames: Vec<Value>, text: &str) -> R<Vec<Value>> {
    let at = final_message(&frames)?;
    for block in frames[at]["message"]["content"]
        .as_array_mut()
        .ok_or("no content")?
    {
        if block["type"] == "text" {
            block["text"] = json!(text);
        }
    }
    for f in frames.iter_mut().filter(|f| f["type"] == "result") {
        f["result"] = json!(text);
    }
    Ok(frames)
}

/// (a)'s final message: the reply marker, then lines enough to pass persistence/public.rs INLINE (16 KiB) by far.
fn long_body() -> String {
    let mut text = String::from("HOH_SAMPLE_OK\n");
    let mut n = 0;
    while text.len() <= 20 << 10 {
        text.push_str(&format!(
            "S2-c3 line {n:04}: a public body past the product's 16 KiB inline limit, stored as refs.\n"
        ));
        n += 1;
    }
    text
}

/// A claude world whose turn of task `task` replays `frames` (the attempt marker is `<project>/<task>/attempt-<n>`,
/// world_174); its other turns (the Commander's) the recorded `success` turn.
fn claude_world(world: &World, task: &str, frames: &Path) -> R {
    world.claude(None)?;
    let body = world.claude_body(None)?;
    let cases = "case \"$HOH_ATTEMPT_ID\" in\n";
    ensure!(body.matches(cases).count() == 1, "the fake's turn cases");
    let ours = format!(
        "{cases}                  */{task}/attempt-*) cat '{}'; exit 0;;\n",
        frames.display()
    );
    world.script("claude", &body.replace(cases, &ours))?;
    world.bind_installed()?;
    Ok(())
}

/// One claude run of `case` on a host of `world`: the arbiter's problems, and `then`'s on the settled, cancelled run
/// (its host still up).
async fn claude_run<F>(world: &World, key: &str, cases: &'static [Case], then: F) -> R<Vec<String>>
where
    F: AsyncFnOnce(&Host, &Path, &str) -> R,
{
    let host = world::start_when_free(world.config()).await?;
    let project = world.project();
    let outcome = async {
        let run = start(&host, &project, key).await?;
        world::ready(&project, &run, &[(cases[0].task, cases[0].role)])?;
        let mut problems = arbiter(&host, world, &run, cases, &[CLAUDE]).await;
        if let Err(e) = then(&host, &project, &run).await {
            problems.push(e.to_string());
        }
        R::Ok(problems)
    }
    .await;
    host.shutdown().await;
    world.stop_fakes()?;
    outcome
}

/// The one public event of `attempt` whose body the product stored as refs: its seq and payload.
fn refs_event(project: &Path, attempt: &str) -> R<(u64, Value)> {
    let found = host_io::rows(
        project,
        &format!(
            "SELECT seq, payload_json FROM events WHERE kind LIKE 'public.%' AND \
             json_extract(payload_json, '$.attempt_id') = {} AND json_extract(payload_json, '$.refs') IS NOT NULL \
             ORDER BY seq",
            host_io::quoted(attempt)
        ),
    )?;
    let rows = found.as_array().cloned().unwrap_or_default();
    ensure!(
        rows.len() == 1,
        "one body stored as refs, not {}: the product's events {}",
        rows.len(),
        found
    );
    let payload: Value = serde_json::from_str(rows[0]["payload_json"].as_str().unwrap_or("null"))?;
    Ok((rows[0]["seq"].as_u64().ok_or("no seq")?, payload))
}

/// (a)'s reads on the product's instance and the forgeries on top of it: the body stored as refs (no inline text, one
/// segment at least, each the product's object), resolved by the driver to the derived message's text; a ref that
/// leaves the product's object store (relative and absolute), whose bytes differ (at its own path, also with the body's
/// digest made the forged text's, or another object's) or whose byte count is not its file's is refused.
fn refs_hold(world: &World, project: &Path, attempt: &str, long: &str) -> R {
    let (seq, payload) = refs_event(project, attempt)?;
    ensure!(
        payload.get("text").is_none_or(Value::is_null)
            && payload["refs"].as_array().is_some_and(|r| !r.is_empty()),
        "the stored body: {payload}"
    );
    let rel = payload["refs"][0]["path"]
        .as_str()
        .ok_or("no ref path")?
        .to_owned();
    let object = project.join(&rel);
    ensure!(object.is_file(), "the product's object {rel} is not there");
    // The driver's read path: the attempt's parts, the refs' text among them.
    let parts = driver::public_parts(project, attempt)?;
    let part = parts
        .iter()
        .find(|p| p.seq == seq)
        .ok_or_else(|| format!("public_parts has no part {seq}"))?;
    ensure!(
        part.text == long,
        "public_parts read {} bytes of the body stored as refs, not the {} the turn wrote",
        part.text.len(),
        long.len()
    );
    ensure!(
        driver::public_text(project, &payload)? == long,
        "public_text on the product's payload"
    );
    let mut refused = Vec::new();
    let mut forged =
        |what: &str, root: &Path, payload: &Value| match driver::public_text(root, payload) {
            Ok(text) => refused.push(format!("{what}: accepted ({} bytes)", text.len())),
            Err(e) => eprintln!("(a) {what}: refused: {e}"),
        };
    // A ref outside the product's object store, its bytes the object's own (only the path tells it).
    let outside = world.dir.path().join("forged/outside-body");
    std::fs::create_dir_all(outside.parent().ok_or("no parent")?)?;
    std::fs::copy(&object, &outside)?;
    let mut relative = payload.clone();
    relative["refs"][0]["path"] = json!("../forged/outside-body");
    forged(
        "a ref outside the object store (relative)",
        project,
        &relative,
    );
    let mut absolute = payload.clone();
    absolute["refs"][0]["path"] = json!(outside.display().to_string());
    forged(
        "a ref outside the object store (absolute)",
        project,
        &absolute,
    );
    // A ref file whose bytes differ, at the ref's own path (a copy of the store with that one object changed).
    let mut bytes = std::fs::read(&object)?;
    let last = bytes.len() - 2;
    bytes[last] = if bytes[last] == b'x' { b'y' } else { b'x' };
    let root = world.dir.path().join("forged/root");
    let at = root.join(&rel);
    std::fs::create_dir_all(at.parent().ok_or("no parent")?)?;
    std::fs::write(&at, &bytes)?;
    forged("a ref file whose bytes differ", &root, &payload);
    // A ref naming another object whose bytes differ (the segment's own digest and path consistent with it), in the
    // same copy of the store.
    let sha: String = <sha2::Sha256 as sha2::Digest>::digest(&bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let other = hoh_core::objects::relative_path(&sha);
    let at = root.join(&other);
    std::fs::create_dir_all(at.parent().ok_or("no parent")?)?;
    std::fs::write(&at, &bytes)?;
    let mut renamed = payload.clone();
    renamed["refs"][0]["path"] = json!(other);
    renamed["refs"][0]["sha256"] = json!(sha);
    forged(
        "a ref naming another object whose bytes differ",
        &root,
        &renamed,
    );
    // The body's own digest made the forged text's (its one segment, ~20 KiB, is the whole text): only the segment's
    // file against the segment's digest tells it.
    ensure!(
        payload["refs"].as_array().map(Vec::len) == Some(1),
        "one segment: {payload}"
    );
    let mut redigested = payload.clone();
    redigested["sha256"] = json!(sha);
    forged(
        "a ref file whose bytes differ, the body's digest the forged text's",
        &root,
        &redigested,
    );
    // The product's own object and digests, the segment's byte count not its file's.
    let mut counted = payload.clone();
    counted["refs"][0]["bytes"] =
        json!(payload["refs"][0]["bytes"].as_u64().ok_or("no bytes")? + 1);
    forged(
        "a ref whose byte count is not its file's",
        project,
        &counted,
    );
    ensure!(refused.is_empty(), "forged refs: {refused:#?}");
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn s2c3_e2e_a_a_body_over_16_kib_is_read_from_its_refs_and_forged_refs_are_refused() -> R {
    let world = World::new()?;
    let long = long_body();
    let frames = with_final_text(frames_of(TOOL_SUCCESS)?, &long)?;
    let path = derived(&world, "tool-success-long.jsonl", &frames)?;
    claude_world(&world, REFS[0].task, &path)?;
    let attempt = format!("{}/attempt-1", REFS[0].task);
    let problems = claude_run(&world, "e2e-refs", REFS, async |_, project, _| {
        refs_hold(&world, project, &attempt, &long)
    })
    .await?;
    assert!(problems.is_empty(), "{problems:#?}");
    Ok(())
}

/// (d)'s derived turn: `tool-success` with [`PAGE_NOTES`] assistant messages before its final one, each a frame of its
/// own (the final message's frame with its own message id, uuid and text).
fn noted_turn() -> R<Vec<Value>> {
    let mut frames = frames_of(TOOL_SUCCESS)?;
    let at = final_message(&frames)?;
    let model = frames[at].clone();
    let notes: Vec<Value> = (0..PAGE_NOTES)
        .map(|n| {
            let mut f = model.clone();
            f["uuid"] = json!(format!("5c3d0000-0000-4000-8000-{n:012}"));
            f["message"]["id"] = json!(format!("msg_s2c3page{n:04}"));
            for block in f["message"]["content"].as_array_mut().into_iter().flatten() {
                if block["type"] == "text" {
                    block["text"] = json!(format!("S2-c3 page note {n}."));
                }
            }
            f
        })
        .collect();
    frames.splice(at..at, notes);
    Ok(frames)
}

/// (d)'s reads: the product's first page at H and the driver's page size has a `next_cursor`; the driver's after-read
/// (host_io::timeline_blocking through every page) gives the product's whole timeline up to H (one page of 500, the
/// product's largest), at the watermark getRun gave, and getRun's last activity is the run's at H.
async fn pages_hold(host: &Host, project: &Path, run: &str) -> R {
    let followed = Followed {
        attempt: format!("{}/attempt-1", PAGES[0].task),
        ..Default::default()
    };
    let (_, h, got_run, items) = driver::after_read(host, run, &followed).await?;
    ensure!(
        got_run["watermark"].as_i64() == Some(h),
        "the after-read's H {h} is not getRun's watermark {}",
        got_run["watermark"]
    );
    let page =
        |limit: usize| format!("/v1/runs/{run}/timeline?limit={limit}&after_seq=0&watermark={h}");
    let (status, first) = host_io::exchange(host, "GET", &page(PAGE), None).await?;
    ensure!(
        status == 200
            && first["next_cursor"].is_string()
            && first["items"].as_array().is_some_and(|i| i.len() == PAGE),
        "the product's first page at H {h}: {status}, {} items, next_cursor {}",
        first["items"].as_array().map_or(0, Vec::len),
        first["next_cursor"]
    );
    let (status, whole) = host_io::exchange(host, "GET", &page(500), None).await?;
    ensure!(
        status == 200 && whole["next_cursor"].is_null(),
        "the product's timeline in one page of 500: {status}, next_cursor {}",
        whole["next_cursor"]
    );
    let seqs =
        |items: &[Value]| -> Vec<i64> { items.iter().filter_map(|i| i["seq"].as_i64()).collect() };
    let expected = seqs(whole["items"].as_array().ok_or("no items")?);
    ensure!(
        expected.len() > PAGE && seqs(&items) == expected,
        "the after-read's {} timeline items are not the product's {} (pages of {PAGE})",
        items.len(),
        expected.len()
    );
    ensure!(
        items == *whole["items"].as_array().ok_or("no items")?,
        "the after-read's items differ from the product's"
    );
    judge::last_activity_holds(
        &driver::run_activities(project, run)?,
        u64::try_from(h)?,
        &got_run["projection"]["ui"]["last_activity"],
    )
    .map_err(Into::into)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn s2c3_e2e_d_a_timeline_past_one_page_is_read_through_every_page() -> R {
    let world = World::new()?;
    let path = derived(&world, "tool-success-noted.jsonl", &noted_turn()?)?;
    claude_world(&world, PAGES[0].task, &path)?;
    let problems = claude_run(&world, "e2e-pages", PAGES, async |host, project, run| {
        pages_hold(host, project, run).await
    })
    .await?;
    assert!(problems.is_empty(), "{problems:#?}");
    Ok(())
}

/// (e)'s derived turn: 0.174.0's recording with its final answer's item/completed carrying `moderation` moderated
/// without a display instruction (hoh-agents public_stream/hold.rs `decision`: unrecognised).
fn unrecognised_174() -> R<(Vec<Value>, String)> {
    let mut frames = frames_of(UNRECOGNISED[0].recording)?;
    let at = frames
        .iter()
        .rposition(|f| {
            f["method"] == "item/completed"
                && f["params"]["item"]["type"] == "agentMessage"
                && f["params"]["item"]["phase"] == "final_answer"
        })
        .ok_or("no final answer completion")?;
    frames[at]["params"]["item"]["moderation"] = json!({"moderated": true});
    let id = frames[at]["params"]["item"]["id"]
        .as_str()
        .ok_or("no item id")?
        .to_owned();
    Ok((frames, id))
}

/// What the product wrote for the unrecognised decision, read apart from the judge: the diagnostic on the block id it
/// persists for `diagnostic/final_answer_display_unrecognised/<id>` (child_id, persistence/public.rs l.294-297), and
/// the uncategorised `final_answer_blocked` notice, both complete and at the same frame.
fn unrecognised_written(project: &Path, attempt: &str, id: &str) -> R {
    let parts = driver::public_parts(project, attempt)?;
    let key = format!("diagnostic/final_answer_display_unrecognised/{id}");
    let d = parts
        .iter()
        .find(|p| p.native_item_id == key)
        .ok_or_else(|| format!("the product wrote no {key}"))?;
    let notice = parts
        .iter()
        .find(|p| {
            p.kind == "public.message" && p.activity.as_deref() == Some("final_answer_blocked")
        })
        .ok_or("the product wrote no final_answer_blocked notice")?;
    ensure!(
        d.kind == "public.diagnostic"
            && d.complete
            && d.block_id == judge::persisted_block(attempt, &d.native_stream, &key)
            && d.block_id != key
            && notice.complete
            && notice.name.is_none()
            && d.received_offset.is_some()
            && d.received_offset == notice.received_offset,
        "the unrecognised decision as the product wrote it: {d:?} {notice:?}"
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn s2c3_e2e_e_an_unrecognised_held_display_decision_is_judged_on_its_persisted_block() -> R {
    let case = &UNRECOGNISED[0];
    let world = world::world_174(&[case.task])?;
    let (frames, id) = unrecognised_174()?;
    // The world's codex replays `codex.d/<task>.jsonl` for the task (world_174).
    let d = world.bin().join("codex.d");
    std::fs::write(
        d.join(format!("{}.jsonl", case.task)),
        frames.iter().map(|f| format!("{f}\n")).collect::<String>(),
    )?;
    std::fs::write(d.join(format!("{}.opt", case.task)), "")?;
    let host = world::start_when_free(world.config()).await?;
    let project = world.project();
    let outcome = async {
        let run = start(&host, &project, "e2e-unrecognised").await?;
        world::ready(&project, &run, &[(case.task, case.role)])?;
        let mut problems = arbiter(
            &host,
            &world,
            &run,
            UNRECOGNISED,
            &[("codex", "codex-cli 0.174.0")],
        )
        .await;
        if let Err(e) = unrecognised_written(&project, &format!("{}/attempt-1", case.task), &id) {
            problems.push(e.to_string());
        }
        R::Ok(problems)
    }
    .await;
    host.shutdown().await;
    world.stop_fakes()?;
    let problems = outcome?;
    assert!(problems.is_empty(), "{problems:#?}");
    Ok(())
}

/// (b)'s scripted claude turn for the cancel task: the committed `sigint-cancel` recording replayed as it was recorded
/// (meta.json: SIGINT to the process group after its first frames, during a foreground Bash tool): a `sleep 120` tool
/// started first, the frames before the SIGINT, then nothing until a signal; on SIGINT the tool killed and the frames
/// after it (exit 0, as recorded); on SIGTERM exit 143. Each signal is appended to `claude.d/sigint-signals`.
const SIGINT_STAND_IN: &str = "import os, signal, subprocess, sys
d, frames = sys.argv[1], sys.argv[2]
lines = open(frames).readlines()
tool = subprocess.Popen(['sleep', '120'])
signal.pthread_sigmask(signal.SIG_BLOCK, [signal.SIGINT, signal.SIGTERM])
sys.stdout.write(''.join(lines[:4]))
sys.stdout.flush()
got = signal.sigwait([signal.SIGINT, signal.SIGTERM])
with open(os.path.join(d, 'sigint-signals'), 'a') as f:
    f.write(signal.Signals(got).name + chr(10))
tool.kill()
tool.wait()
if got == signal.SIGTERM:
    sys.exit(143)
sys.stdout.write(''.join(lines[4:]))
sys.stdout.flush()
";

/// The live driver's fixture (driver::fixture: a committed repository, its specification and check plan, the default
/// team) in the world's project, the world's fakes for its team, a host on it and the approved specification
/// (driver::approve); the host, the markers.
async fn live_fixture(world: &World) -> R<(Host, Markers)> {
    let markers = Markers::new()?;
    let (spec_sha, _) = driver::fixture(&world.project(), &markers)?;
    let host = world::start_when_free(world.config()).await?;
    driver::approve(&world.project(), &spec_sha, &markers.criterion())?;
    Ok((host, markers))
}

/// The cancel turn's classes: the world's own directory stands for the snapshot and the check's directories (a scripted
/// agent is no snapshot: the closure it gives is live-only).
fn classes_of(world: &World) -> R<Classes> {
    let root = std::fs::canonicalize(world.dir.path())?;
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_default();
    Ok(Classes {
        snapshot: root.clone(),
        owned: vec![root],
        xdg_config: home.join(".config"),
        xdg_cache: home.join(".cache"),
        home,
        extensions: Vec::new(),
    })
}

/// (b') S2C3-R-100's scripted claude turn (DC-S2C4-WINDOW: its window reached by construction, never by timing): the
/// committed `sigint-cancel` recording's first [`LATE`] frames; its tool (`sleep 120`, what the driver's controlled
/// cancel waits for besides the committed `public.tool_started`) started only once the raw log the product keeps
/// (`argv[3]`) holds them and has been opened after that (inotify `IN_OPEN`: during the turn only the driver's tail
/// opens it, the product writes through the copy it made before the child), so the tail of the driver's deciding round
/// read all of them; then two of the recording's later frames, its `result` (a usage activity) at ordinal [`LATE`] and
/// its tool result after it, only once the gate `argv[4]` exists, which only (b')'s step makes ([`late_window`], after
/// the driver's last tail; a SIGINT or SIGTERM pending before that skips them); on SIGINT the rest. Each step is noted
/// in `claude.d/late-stand-in.log`; a step not reached within 60 s ends the turn (exit 3).
const LATE_STAND_IN: &str = r#"import ctypes, os, signal, struct, subprocess, sys, time
d, frames, raw, gate = sys.argv[1], sys.argv[2], sys.argv[3], sys.argv[4]
lines = [l.rstrip(b"\n") + b"\n" for l in open(frames, "rb").readlines()]
signals = {signal.SIGINT, signal.SIGTERM}
signal.pthread_sigmask(signal.SIG_BLOCK, signals)
def note(what):
    with open(os.path.join(d, "late-stand-in.log"), "a") as f:
        f.write(what + "\n")
def until(cond, what, tool=None):
    end = time.monotonic() + 60
    while not cond():
        if time.monotonic() > end:
            note("not reached within 60 s: " + what)
            if tool:
                tool.kill()
                tool.wait()
            sys.exit(3)
        time.sleep(0.01)
    note(what)
libc = ctypes.CDLL(None, use_errno=True)
ino = libc.inotify_init1(os.O_NONBLOCK | os.O_CLOEXEC)
if ino < 0 or libc.inotify_add_watch(ino, os.fsencode(raw), 0x20) < 0:
    note("no inotify watch on the raw log: errno " + str(ctypes.get_errno()))
    sys.exit(3)
def opens():
    n = 0
    while True:
        try:
            buf = os.read(ino, 4096)
        except BlockingIOError:
            return n
        at = 0
        while at < len(buf):
            _, mask, _, size = struct.unpack_from("iIII", buf, at)
            n += bool(mask & 0x20)
            at += 16 + size
first = b"".join(lines[:4])
sys.stdout.buffer.write(first)
sys.stdout.buffer.flush()
until(lambda: os.path.getsize(raw) >= len(first), "its first frames in the raw log")
opens()
until(lambda: opens() > 0, "the raw log opened after its first frames")
tool = subprocess.Popen(["sleep", "120"])
note("tool started")
until(lambda: os.path.exists(gate) or signals & signal.sigpending(), "the gate open or a signal", tool)
if os.path.exists(gate):
    sys.stdout.buffer.write(lines[7] + lines[5])
    sys.stdout.buffer.flush()
    note("late frames written")
else:
    note("a signal before the gate: no late frames")
got = signal.sigwait(signals)
with open(os.path.join(d, "sigint-signals"), "a") as f:
    f.write(signal.Signals(got).name + "\n")
tool.kill()
tool.wait()
if got == signal.SIGTERM:
    sys.exit(143)
sys.stdout.buffer.write(lines[4] + lines[6])
sys.stdout.buffer.flush()
"#;
/// The ordinal of (b')'s first late frame: [`LATE_STAND_IN`] writes the frames before it first.
const LATE: u64 = 4;

/// What (b') records beside the cancel turn (DC-S2C4-WINDOW): the stand-in's notes, whether the window's gate exists
/// once the cancel turn is over, and the seqs of the late frames' parts the step saw committed before it returned.
#[derive(Debug, Default)]
struct Window {
    notes: String,
    gate_open: bool,
    late: Option<(u64, u64)>,
}

/// The positions in `parts` of the late frames' parts: the usage activity of frame [`LATE`] (the recording's `result`)
/// and the tool result of frame `LATE + 1`.
fn late_parts(parts: &[judge::Part]) -> (Option<usize>, Option<usize>) {
    (
        parts.iter().position(|p| {
            p.received_offset == Some(LATE)
                && p.kind == "public.activity"
                && p.activity.as_deref() == Some("usage")
        }),
        parts
            .iter()
            .position(|p| p.received_offset == Some(LATE + 1) && p.kind == "public.tool_completed"),
    )
}

/// (b')'s step between the driver's last tail and its CancelRun (DC-S2C4-WINDOW): the gate not yet there and the raw
/// log the product keeps holding exactly the [`LATE`] frames the stand-in writes before it (the product's frame reader,
/// DC-S2C-FRAMES); then the gate made, and a wait (60 s at most, on the product's committed parts only) until both late
/// frames' parts ([`late_parts`]) are committed (the drain settles in queue order, M4T09R-504, so the earlier frame's
/// other parts are committed by then): their seqs.
async fn late_window(gate: &Path, project: &Path, attempt: &str) -> R<(u64, u64)> {
    ensure!(!gate.exists(), "the window's gate was open before the step");
    let raw = hoh_core::layout::attempt_logs(project, attempt).join("stdout.jsonl");
    let held = judge::frame_count("claude-stream-json-v1", &std::fs::read(&raw)?);
    ensure!(
        held == LATE,
        "before the step opened the gate the raw log held {held} frames, not the {LATE} the stand-in writes before it"
    );
    std::fs::write(gate, "")?;
    let until = std::time::Instant::now() + Duration::from_secs(60);
    loop {
        let parts = driver::public_parts(project, attempt)?;
        if let (Some(usage), Some(tool)) = late_parts(&parts) {
            return Ok((parts[usage].seq, parts[tool].seq));
        }
        ensure!(
            std::time::Instant::now() < until,
            "the product did not commit the late frames' parts within 60 s of the gate: {:?}",
            parts
                .iter()
                .map(|p| format!("{}:{}:{:?}", p.seq, p.kind, p.received_offset))
                .collect::<Vec<_>>()
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// (b')'s step as the cancel turn takes it ([`driver::BeforeCancel`]): [`late_window`] on `gate`, the seqs it saw put
/// in `seen`.
fn window_step<'a>(
    gate: &'a Path,
    seen: &'a std::cell::Cell<Option<(u64, u64)>>,
) -> driver::BeforeCancel<'a> {
    Box::new(move |project: PathBuf, attempt: String| {
        Box::pin(async move {
            seen.set(Some(late_window(gate, &project, &attempt).await?));
            R::Ok(())
        }) as std::pin::Pin<Box<dyn std::future::Future<Output = R> + 'a>>
    })
}

/// (b)'s run: the world's claude CANCEL branch replaced by `stand_in` on the committed `sigint-cancel` recording (its
/// arguments: `claude.d`, the recording, the raw log the product keeps for the cancel turn's attempt and the window's
/// gate in the world's directory), the driver's cancel turn on it (under a 100 s bound) with (b')'s step
/// ([`window_step`]) when `window`, else none (as every formal and live path), then `then` on the project, what the
/// cancel turn observed and the [`Window`].
async fn cancel_run<T>(
    stand_in: &str,
    window: bool,
    then: impl FnOnce(&Path, driver::CancelObserved, Window) -> R<T>,
) -> R<T> {
    let world = World::new()?;
    world.claude(None)?;
    let body = world.claude_body(None)?;
    // The world's CANCEL branch (its stand-in, world::CANCEL_STAND_IN, inline) replaced by the SIGINT replay.
    let branch = format!(
        "*CANCEL*) exec python3 -c '{}' \"$d\" \"$f/success/stdout.jsonl\";;",
        world::CANCEL_STAND_IN
    );
    ensure!(
        body.matches(&branch).count() == 1,
        "the fake's cancel branch"
    );
    std::fs::write(world.bin().join("claude.d/sigint-cancel.py"), stand_in)?;
    // The raw log the product keeps for the cancel turn's attempt (its copy of the turn's stdout, layout.rs).
    let raw = hoh_core::layout::attempt_logs(
        &world.project(),
        &format!("{}/attempt-1", driver::CANCEL_TASK),
    )
    .join("stdout.jsonl");
    let gate = world.dir.path().join("late-gate");
    let (raw_arg, gate_arg) = (raw.display().to_string(), gate.display().to_string());
    ensure!(
        !raw_arg.contains('\'') && !gate_arg.contains('\''),
        "paths without a quote: {raw_arg} {gate_arg}"
    );
    world.script(
        "claude",
        &body.replace(
            &branch,
            &format!(
                "*CANCEL*) exec python3 \"$d/sigint-cancel.py\" \"$d\" \"$f/sigint-cancel/stdout.jsonl\" '{raw_arg}' \
                 '{gate_arg}';;"
            ),
        ),
    )?;
    world.codex("gpt-6-astra")?;
    world.pi()?;
    let (host, _) = live_fixture(&world).await?;
    let project = world.project();
    let seen = std::cell::Cell::new(None);
    let outcome = async {
        let snap = snapshot_of(&world, &[CLAUDE])?;
        let info = hoh_client::HostInfo {
            pid: std::process::id(),
            socket: host.socket.clone(),
            token: host.token.clone(),
        };
        let image = std::fs::canonicalize(env!("CARGO_BIN_EXE_hoh"))?;
        let observed = tokio::time::timeout(
            Duration::from_secs(100),
            driver::cancel_turn(
                &host,
                &info,
                &project,
                &snap,
                &classes_of(&world)?,
                &image,
                Probe::LoggedIn,
                Vec::new(),
                window.then(|| window_step(&gate, &seen)),
            ),
        )
        .await
        .map_err(|_| "the cancel turn did not end within 100 s")?;
        let notes = std::fs::read_to_string(world.bin().join("claude.d/late-stand-in.log"))
            .unwrap_or_default();
        then(
            &project,
            observed,
            Window {
                notes,
                gate_open: gate.exists(),
                late: seen.get(),
            },
        )
    }
    .await;
    host.shutdown().await;
    world.stop_fakes()?;
    outcome
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn s2c3_e2e_b_a_cancel_of_an_open_turn_writes_the_native_cancel_the_cancel_turn_judges() -> R
{
    cancel_run(SIGINT_STAND_IN, false, |project, observed, window| {
        // DC-S2C4-WINDOW: with no step, as on every formal and live path, nothing makes the window's gate.
        ensure!(
            !window.gate_open,
            "(b) passes no step, yet the window's gate was made"
        );
        cancel_judged(project, observed)
    })
    .await
}

/// S2C-R-403's scripted claude cancel turn: a COMPLETED TaskResult by its prompt's identity header (the world's
/// RESULT_FAKE, `claude.d/result.py`, on the prompt the fake keeps in `claude.d/stdin.<pid>`; the fake's exec keeps the
/// pid), then the committed `success` turn, which runs no tool: it ends before the tool and sleep the driver's
/// controlled cancel waits for.
const ENDS_AT_ONCE: &str = r#"import os, subprocess, sys
d, frames = sys.argv[1], sys.argv[2]
subprocess.run([sys.executable, os.path.join(d, "result.py"), os.path.join(d, "stdin.%d" % os.getpid()), "COMPLETED"],
               check=True)
success = os.path.join(os.path.dirname(os.path.dirname(frames)), "success", "stdout.jsonl")
sys.stdout.write(open(success).read())
sys.stdout.flush()
"#;

/// S2C-R-403: a cancel turn whose attempt ends on its own before its tool and sleep are observed still cancels its run
/// (its QA and Reviewer turns would otherwise run on, unobserved, until the host stops): the driver's CancelRun after
/// the attempt's observed end, a record of it (`Cancel::AfterEnd`), accepted, the run CANCELLED (`run_terminal`
/// holds); the turn itself fails row (a) on `tool_running`, as it did.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn low11_r403_e2e_a_cancel_turn_that_ends_before_its_tool_still_cancels_its_run() -> R {
    cancel_run(ENDS_AT_ONCE, false, |project, observed, _| {
        let driver::CancelObserved { facts, record, .. } = observed;
        ensure!(
            record["detail"].is_null(),
            "the cancel turn stopped: {}",
            record["detail"]
        );
        ensure!(
            facts.len() == 1,
            "one attempt row of the cancel task: {}",
            record["attempt_rows"]
        );
        let row = facts[0].attempt.clone().unwrap_or(Value::Null);
        ensure!(
            matches!(row["state"].as_str(), Some("SETTLED" | "FAILED"))
                && row["cancel_requested"] == 0,
            "the attempt ended on its own before any CancelRun: {row}"
        );
        ensure!(
            record["cancel"]
                .as_str()
                .is_some_and(|c| c.starts_with("Some(AfterEnd(")),
            "the cancel turn's cancel after its attempt's end: {}",
            record["cancel"]
        );
        ensure!(
            record["accepted"] == true,
            "the CancelRun after the turn's end was not accepted: {record}"
        );
        ensure!(
            record.get("cancel_seq") == Some(&Value::Null),
            "after-end cancel bounded usage"
        );
        ensure!(
            !facts[0]
                .assertions
                .iter()
                .any(|a| a.name == "cancel_ladder"),
            "after-end cancel judged a ladder"
        );
        let run = host_io::rows(
            project,
            &format!(
                "SELECT state FROM runs WHERE run_id = {}",
                host_io::quoted(record["run_id"].as_str().unwrap_or_default())
            ),
        )?;
        ensure!(run[0]["state"] == "CANCELLED", "the cancel run: {run}");
        let seen = |name: &str| {
            facts[0]
                .assertions
                .iter()
                .find(|a| a.name == name)
                .map(|a| a.seen.clone())
        };
        ensure!(
            seen("run_terminal") == Some(Seen::Holds),
            "run_terminal: {:?}",
            seen("run_terminal")
        );
        ensure!(
            matches!(seen("tool_running"), Some(Seen::Fails(_))),
            "tool_running: {:?}",
            seen("tool_running")
        );
        let v = turn::judge_turns(&[facts]);
        ensure!(
            (v[0].status(), v[0].row()) == (Status::Fail, Row::A)
                && v[0]
                    .reasons()
                    .iter()
                    .any(|r| r.starts_with("tool_running: ")),
            "the cancel turn's verdict: {v:?}"
        );
        Ok(())
    })
    .await
}

/// S2C3-R-100 (b'), DC-S2C4-WINDOW: a frame the agent writes after the driver's last tail and before its CancelRun,
/// whose part the product commits before the cancel, is judged by the cancel turn's raw_usage: the product's rows hold
/// (the cancel turn's PASS, as (b)), the late usage part's values forged or the part dropped are refused. The window is
/// reached by construction, never by timing: [`LATE_STAND_IN`] starts its tool only after the driver's tail has read
/// its first [`LATE`] frames and writes the late ones only once the step ([`late_window`], between the driver's last
/// tail and its CancelRun) makes its gate; the step returns once the product committed their parts, and the driver
/// sends its CancelRun without tailing again. One run: a run that misses a fact fails, naming it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn s2c4_fix1_e2e_b_a_part_committed_from_a_frame_after_the_drivers_last_tail_is_judged_at_the_cancel()
-> R {
    cancel_run(LATE_STAND_IN, true, late_judged).await
}

/// (b')'s judging, each missing fact an error naming it: the cancel turn reached its CancelRun (a step that missed a
/// fact stops it before, with the fact); the driver's last tail had read exactly the [`LATE`] frames before the gate;
/// the product committed both late frames' parts ([`late_parts`]) before the cancel, and they are the ones the step saw
/// committed before it returned; then the cancel turn holds on what the product wrote ((b)'s judging), and the late
/// usage part's values forged, or the part dropped, are refused.
fn late_judged(project: &Path, observed: driver::CancelObserved, window: Window) -> R {
    let rows = observed.rows.clone();
    let notes = &window.notes;
    let parts: Vec<String> = rows
        .parts
        .iter()
        .map(|p| {
            format!(
                "{}:{}:{:?}:{:?}",
                p.seq, p.kind, p.received_offset, p.activity
            )
        })
        .collect();
    ensure!(
        observed.record["detail"].is_null(),
        "the cancel turn stopped before its CancelRun: {}; the stand-in: {notes:?}",
        observed.record["detail"]
    );
    let read = judge::frame_count(
        "claude-stream-json-v1",
        &rows.raw[..rows.read.min(rows.raw.len())],
    );
    let cancel = rows.cancel_seq.ok_or_else(|| {
        format!("no run.cancel_requested of the cancel turn's CancelRun; the stand-in: {notes:?}")
    })?;
    ensure!(
        read == LATE,
        "the driver's tail had read {read} frames when it cancelled, not the {LATE} before the gate (cancel at seq \
         {cancel}; parts {parts:?}; the stand-in: {notes:?})"
    );
    let (Some(usage), Some(tool)) = late_parts(&rows.parts) else {
        return Err(format!(
            "the product did not commit the late frames' parts (cancel at seq {cancel}; parts {parts:?}; the \
             stand-in: {notes:?})"
        )
        .into());
    };
    let late = (rows.parts[usage].seq, rows.parts[tool].seq);
    ensure!(
        late.0 < cancel && late.1 < cancel,
        "the late frames' parts were committed after the cancel at seq {cancel} (parts {parts:?})"
    );
    ensure!(
        window.late == Some(late),
        "the step did not see the late frames' parts {late:?} committed before it returned: it saw {:?}",
        window.late
    );
    // The window reached: the cancel turn holds on what the product wrote ((b)'s judging) ...
    cancel_judged(project, observed)?;
    ensure!(
        driver::cancel_raw_usage(&rows).is_ok(),
        "the product's rows: {:?}",
        driver::cancel_raw_usage(&rows)
    );
    // ... and judges the part from the window: its values forged, or the part dropped, are refused.
    let mut forged = rows.clone();
    let mut values = forged.parts[usage].usage.clone().unwrap_or(Value::Null);
    values["output_tokens"] = json!(values["output_tokens"].as_u64().unwrap_or_default() + 1);
    forged.parts[usage].usage = Some(values);
    ensure!(
        driver::cancel_raw_usage(&forged).is_err(),
        "the late usage part's values forged ({:?}): not refused",
        forged.parts[usage].usage
    );
    let mut dropped = rows.clone();
    dropped.parts.remove(usage);
    ensure!(
        driver::cancel_raw_usage(&dropped).is_err(),
        "the late usage part dropped: not refused"
    );
    eprintln!(
        "(b') the window reached: the tail read {read} frames, the late parts {late:?} committed before the cancel \
         at seq {cancel}; the stand-in: {notes:?}"
    );
    Ok(())
}

/// A forgery applied to the cancel turn's rows.
type Forgery<'a> = dyn Fn(&mut driver::CancelRows) + 'a;

/// S2C3-R-101: the cancel ladder rule ([`driver::cancel_ladder`]) on the product's rows of the cancel turn, and on
/// forgeries of them: another attempt's step taken for the attempt's own, the attempt's native cancel removed, its end
/// turned to lost or a lost after its reaped, the CancelRun refused are refused; another attempt's steps mixed in
/// change nothing.
fn ladder_forgeries(rows: &driver::CancelRows) -> R {
    ensure!(
        driver::cancel_ladder(rows).is_ok(),
        "the product's ladder: {:?}",
        rows.ladder
    );
    let other = rows.attempt.replace("/attempt-1", "/attempt-2");
    ensure!(other != rows.attempt, "another attempt of {}", rows.attempt);
    let own = |e: &Value, kind: &str| e["attempt_id"] == rows.attempt.as_str() && e["kind"] == kind;
    let native = rows
        .ladder
        .iter()
        .position(|e| own(e, "cancel.native_cancel"))
        .ok_or("no native cancel step")?;
    let reaped = rows
        .ladder
        .iter()
        .position(|e| own(e, "cancel.reaped"))
        .ok_or("no reaped step")?;
    let last = rows
        .ladder
        .iter()
        .filter_map(|e| e["seq"].as_u64())
        .max()
        .unwrap_or_default();
    let step = |kind: &str, attempt: &str, seq: u64| json!({"seq": seq, "kind": kind, "created_at": "2026-12-09T00:00:00Z", "attempt_id": attempt});
    let first = rows
        .ladder
        .first()
        .and_then(|e| e["seq"].as_u64())
        .unwrap_or_default();
    let forged = |f: &Forgery<'_>| {
        let mut forged = rows.clone();
        f(&mut forged);
        driver::cancel_ladder(&forged)
    };
    let refused: [(&str, &Forgery<'_>); 7] = [
        ("its reaped another attempt's", &|r| {
            r.ladder[reaped]["attempt_id"] = json!(other)
        }),
        ("its end lost, another attempt reaped after it", &|r| {
            r.ladder[reaped]["kind"] = json!("cancel.lost");
            r.ladder.push(step("cancel.reaped", &other, last + 1));
        }),
        ("no native cancel", &|r| {
            r.ladder.remove(native);
        }),
        (
            "no native cancel of its own, another attempt's first",
            &|r| {
                r.ladder.remove(native);
                r.ladder.insert(
                    0,
                    step("cancel.native_cancel", &other, first.saturating_sub(1)),
                );
            },
        ),
        ("its end lost", &|r| {
            r.ladder[reaped]["kind"] = json!("cancel.lost")
        }),
        ("its reaped followed by its lost", &|r| {
            r.ladder.push(step("cancel.lost", &rows.attempt, last + 1));
        }),
        ("the CancelRun refused", &|r| r.accepted = false),
    ];
    for (what, f) in refused {
        ensure!(
            forged(f).is_err(),
            "the ladder forged ({what}): not refused"
        );
    }
    let mixed = forged(&|r| {
        r.ladder.insert(
            0,
            step("cancel.native_cancel", &other, first.saturating_sub(1)),
        );
        r.ladder.push(step("cancel.lost", &other, last + 1));
    });
    ensure!(mixed.is_ok(), "another attempt's steps mixed in: {mixed:?}");
    Ok(())
}

/// The attempt's raw log directory as the product wrote it (hoh_core::layout::attempt_logs), for a failure's message:
/// each file's name and size, and the last bytes of its stderr (the scripted turn's own output only).
fn raw_logs_of(project: &Path, attempt: &str) -> Value {
    let dir = hoh_core::layout::attempt_logs(project, attempt);
    let mut files = Vec::new();
    for entry in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let bytes = std::fs::read(entry.path()).unwrap_or_default();
        let tail = if name.contains("stderr") {
            String::from_utf8_lossy(&bytes[bytes.len().saturating_sub(600)..]).into_owned()
        } else {
            String::new()
        };
        files.push(json!({"name": name, "bytes": bytes.len(), "stderr_tail": tail}));
    }
    json!(files)
}

/// (b)'s judging: the cancel turn's one attempt row, cancelled by the controlled cancel, its native cancel seen
/// (driver::native_cancel_seen) first on its ladder; every assertion the run warrants holds and the live-only closure
/// (a scripted agent is no snapshot) is what a scripted turn gives; turn::judge_turns on the rows it feeds: PASS.
/// The closure problems a scripted claude gives (observe.rs `Observation::problems`; S2C3-R-103): its executables are
/// not the snapshot's (`implementation_not_observed`), so neither its update switches (`neutralisation`), and each image
/// outside the system's directories is unclassified. Only the scripted Python interpreter on the CI runner may
/// explain K4b, with no dot components. Both required problems must be present and no other
/// failure is allowed (missing sample, snapshot escape, gate after exec).
fn scripted_closure(why: &str) -> R {
    const NOT_OBSERVED: &str = "implementation_not_observed: no exe inside the snapshot";
    const SWITCHES: &str =
        "neutralisation: claude's DISABLE_AUTOUPDATER and DISABLE_UPDATES are not both 1";
    // GitHub Actions setup-python installs the scripted agent's interpreter under this runner-owned prefix.
    // Local /usr interpreters are K2. No other K4b executable explains a scripted agent's closure failure.
    const SCRIPTED_RUNNER_PYTHON: &str = "/opt/hostedtoolcache/Python/";
    let problems: Vec<&str> = why.split("; ").collect();
    let other: Vec<&&str> = problems
        .iter()
        .filter(|p| {
            **p != NOT_OBSERVED
                && **p != SWITCHES
                && !p
                    .strip_prefix("exe_unclassified: ")
                    .and_then(|line| line.strip_suffix(" (K4b)"))
                    .and_then(|line| line.split_once(" in ["))
                    .is_some_and(|(path, _)| {
                        path.starts_with(SCRIPTED_RUNNER_PYTHON)
                            && !path.split('/').any(|c| matches!(c, "." | ".."))
                    })
        })
        .collect();
    ensure!(
        problems.contains(&NOT_OBSERVED) && problems.contains(&SWITCHES) && other.is_empty(),
        "the live-only closure of a scripted agent fails for more than its not being the snapshot's: {other:?} ({why})"
    );
    Ok(())
}

#[test]
fn pk4b_scripted_closure_rejects_dot_components() {
    for component in [".", ".."] {
        let why = format!(
            "implementation_not_observed: no exe inside the snapshot; neutralisation: claude's DISABLE_AUTOUPDATER and DISABLE_UPDATES are not both 1; exe_unclassified: /opt/hostedtoolcache/Python/{component}/bin/python in [42] (K4b)"
        );
        assert!(
            scripted_closure(&why).is_err(),
            "accepted component {component}"
        );
    }
}

#[test]
fn low11_fix1_r200_scripted_closure_refuses_another_k4b_executable() -> R {
    let own = "implementation_not_observed: no exe inside the snapshot; neutralisation: claude's DISABLE_AUTOUPDATER and DISABLE_UPDATES are not both 1";
    scripted_closure(own)?;
    let runner = format!(
        "{own}; exe_unclassified: /opt/hostedtoolcache/Python/3.12.8/x64/bin/python in [4242] (K4b)"
    );
    scripted_closure(&runner)?;
    // The reviewer's synthetic executable path is data only; this test never opens it.
    let evil = ["", "home", "ai", "dev", "evil", "payload"].join("/");
    for base in [own, runner.as_str()] {
        for path in [
            evil.as_str(),
            "/opt/hostedtoolcache/Python-evil/bin/python",
            "/scratch/opt/hostedtoolcache/Python/bin/python",
        ] {
            let why = format!("{base}; exe_unclassified: {path} in [4242] (K4b)");
            ensure!(
                scripted_closure(&why).is_err(),
                "another K4b executable was accepted: {path}"
            );
        }
        for other in [
            "exe_unclassified: /scratch/payload in [4242] (K0)",
            "agent_snapshot_escape: /user/bin/payload in [4242] (K3)",
        ] {
            ensure!(
                scripted_closure(&format!("{base}; {other}")).is_err(),
                "non-scripted closure accepted"
            );
        }
    }
    Ok(())
}

fn cancel_judged(project: &Path, observed: driver::CancelObserved) -> R {
    let driver::CancelObserved {
        mut facts,
        record,
        rows,
    } = observed;
    ensure!(
        record["detail"].is_null(),
        "the cancel turn stopped before its CancelRun: {}",
        record["detail"]
    );
    ladder_forgeries(&rows)?;
    let summary = json!({"run_id": record["run_id"], "attempt": record["attempt"], "cancel": record["cancel"],
        "accepted": record["accepted"], "ladder": record["ladder"], "attempt_rows": record["attempt_rows"],
        "detail": record["detail"], "raw_logs": raw_logs_of(project, record["attempt"].as_str().unwrap_or_default()),
        "parts": driver::public_parts(project, record["attempt"].as_str().unwrap_or_default()).map(|parts| parts
            .iter().map(|p| format!("{}:{}:{:?}:{}:{}", p.seq, p.kind, p.received_offset, p.complete, p.native_item_id))
            .collect::<Vec<_>>()).unwrap_or_default(),
        "gaps": host_io::rows(project, &format!("SELECT seq, json_remove(payload_json, '$.session_id', '$.run_id', \
            '$.task_id', '$.spec_id') AS payload FROM events WHERE kind = 'public.gap' AND \
            json_extract(payload_json, '$.attempt_id') = {}", host_io::quoted(record["attempt"].as_str().unwrap_or_default())))
            .unwrap_or_default()});
    ensure!(
        facts.len() == 1,
        "one attempt row of the cancel task: {summary}"
    );
    let attempt = record["attempt"].as_str().unwrap_or_default().to_owned();
    ensure!(
        attempt == format!("{}/attempt-1", driver::CANCEL_TASK),
        "the cancel turn's attempt: {summary}"
    );
    ensure!(
        driver::native_cancel_seen(project, &attempt)?,
        "no cancel.native_cancel of {attempt}: {summary}"
    );
    ensure!(
        record["cancel"]
            .as_str()
            .is_some_and(|c| c.starts_with("Some(Controlled(")),
        "the cancel turn's cancel: {summary}"
    );
    let row = facts[0].attempt.clone().unwrap_or(Value::Null);
    ensure!(
        row["state"] == "CANCELLED" && row["cancel_requested"] == 1,
        "the cancelled attempt's row: {row}"
    );
    let mut wrong = Vec::new();
    let mut closure = None;
    for a in &facts[0].assertions {
        if a.name == "closure" {
            closure = Some(a.seen.clone());
        } else if a.seen != Seen::Holds {
            wrong.push(format!("{}: {:?}", a.name, a.seen));
        }
    }
    ensure!(
        wrong.is_empty(),
        "the cancel turn's assertions: {wrong:#?} ({summary})"
    );
    // S2C3-R-103: the live-only closure fails only for what makes a scripted agent no snapshot's, on a turn the loop
    // sampled.
    let samples = record["observation"]["samples"].as_u64().unwrap_or(0);
    ensure!(
        samples > 0,
        "the cancel turn's process was never sampled: {}",
        record["observation"]
    );
    match &closure {
        Some(Seen::Fails(why)) => scripted_closure(why)?,
        other => {
            return Err(format!("the live-only closure of a scripted agent: {other:?}").into());
        }
    }
    facts[0].assertions.retain(|a| a.name != "closure");
    let verdicts = turn::judge_turns(&[facts]);
    ensure!(
        verdicts.len() == 1
            && (verdicts[0].status(), verdicts[0].row()) == (Status::Pass, Row::Pass),
        "the cancel turn's verdict: {:?}",
        verdicts
            .iter()
            .map(|v| (v.status(), v.row(), v.reasons().to_vec()))
            .collect::<Vec<_>>()
    );
    Ok(())
}

/// (c)'s scripted claude turn (every turn of its world): from its prompt's identity header (the fields RESULT_FAKE
/// reads), a developer, QA or Reviewer turn appends its COMPLETED TaskResult to the bridge file the header names (a QA
/// or Reviewer turn only once `claude.d/verify-release` exists, at most 60 s: the round stays open meanwhile); a QA or
/// Reviewer turn's final message is its verdict, a ```hoh-report block (hoh-core verification/report.rs `block`) of
/// status PASS; then the committed `success` turn is replayed with that final message, in a native session of its own.
const VERIFY_TURN: &str = r#"import json, os, re, sys, time, uuid
d, stdin, recorded = sys.argv[1], sys.argv[2], sys.argv[3]
raw = open(stdin, encoding="utf-8").read()
texts = [raw]
for line in raw.splitlines():
    try:
        stack = [json.loads(line)]
    except ValueError:
        continue
    while stack:
        x = stack.pop()
        if isinstance(x, str):
            texts.append(x)
        elif isinstance(x, dict):
            stack.extend(x.values())
        elif isinstance(x, list):
            stack.extend(x)
text = "\n".join(texts)
def field(key):
    m = re.search("- " + key + "：(.+)", text)
    return m.group(1).strip() if m else None
role = field("role")
bridge = re.search("- 输出文件（[^）]*）：(.+)", text)
with open(os.path.join(d, "verify-turns"), "a") as f:
    f.write(str(role) + " " + str(field("task_id")) + chr(10))
verifier = role in ("qa", "reviewer")
# S2C3-R-102: a verifier is held (its round open) until the test has read the open round (claude.d/verify-release).
for _ in range(1200 if verifier else 0):
    if os.path.exists(os.path.join(d, "verify-release")):
        break
    time.sleep(0.05)
if bridge and (verifier or role == "developer"):
    result = {"schema_version": "1.0", "run_id": field("run_id"), "task_id": field("task_id"),
              "attempt_id": field("attempt_id"), "role": role, "role_epoch": int(field("role_epoch")),
              "status": "COMPLETED", "summary": "done by the scripted turn", "candidate_id": None, "evidence": [],
              "issues": [], "next_action": "report" if verifier else "verify"}
    with open(bridge.group(1).strip(), "a", encoding="utf-8") as f:
        f.write(json.dumps(result) + "\n")
frames = [json.loads(l) for l in open(recorded, encoding="utf-8")]
# Each turn its own native session (the recording's one session id would be every role's: a verifier's report shares
# the developer's native session and is not independent, hoh-core persistence/reports.rs NATIVE_SESSION_NOT_INDEPENDENT).
session = str(uuid.uuid5(uuid.NAMESPACE_URL, str(field("attempt_id") or os.getpid())))
for f in frames:
    if "session_id" in f:
        f["session_id"] = session
if verifier:
    final = "done\n```hoh-report\n" + json.dumps({"role": role, "status": "PASS", "scope": ["S2-c3 e2e"],
                                                    "findings": []}) + "\n```\n"
    for f in frames:
        if f.get("type") == "assistant":
            for block in f["message"].get("content", []):
                if block.get("type") == "text":
                    block["text"] = final
        if f.get("type") == "result":
            f["result"] = final
sys.stdout.write("".join(json.dumps(f) + "\n" for f in frames))
sys.stdout.flush()
"#;

/// The developer task (c) seeds (driver::seed: a writer task of REQ-091).
const VERIFY_TASK: &str = "T-E2E-VERIFY";

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn s2c3_e2e_c_a_verification_round_closed_by_the_qa_and_reviewer_reports_is_read_by_the_driver()
-> R {
    let world = World::new()?;
    world.claude(None)?;
    let body = world.claude_body(None)?;
    let cases = "case \"$HOH_ATTEMPT_ID\" in\n";
    ensure!(body.matches(cases).count() == 1, "the fake's turn cases");
    std::fs::write(world.bin().join("claude.d/verify-turn.py"), VERIFY_TURN)?;
    world.script(
        "claude",
        &body.replace(
            cases,
            &format!(
                "{cases}                  *) exec python3 \"$d/verify-turn.py\" \"$d\" \"$d/stdin.$$\" \"$f/success/stdout.jsonl\";;\n"
            ),
        ),
    )?;
    world.codex("gpt-6-astra")?;
    world.pi()?;
    let markers = Markers::new()?;
    let project = world.project();
    let (spec_sha, _) = driver::fixture(&project, &markers)?;
    // The verifiers bound to the world's scripted claude (the fixture binds QA pi and the Reviewer codex, whose fakes
    // write no TaskResult).
    let config = project.join(".hoh/config.toml");
    let team = std::fs::read_to_string(&config)?;
    let rebound = team
        .replace("[team.qa]\nagent = \"pi\"", "[team.qa]\nagent = \"claude\"")
        .replace(
            "[team.reviewer]\nagent = \"codex\"",
            "[team.reviewer]\nagent = \"claude\"",
        );
    ensure!(
        rebound.matches("agent = \"claude\"").count()
            == team.matches("agent = \"claude\"").count() + 2,
        "{team}"
    );
    std::fs::write(&config, rebound)?;
    let host = world::start_when_free(world.config()).await?;
    let outcome = async {
        driver::approve(&project, &spec_sha, &markers.criterion())?;
        let run = host_io::started(&host, "e2e-verify", "TEST-014-05 e2e verification").await?;
        driver::seed(&project, &run, VERIFY_TASK, &markers.task())?;
        // S2C3-R-102: the round opened, its verifiers held: the driver's reader sees no closed round.
        let opened = world::until(
            &project,
            &format!(
                "SELECT count(*) FROM events WHERE run_id = {} AND kind = 'verification.round_opened'",
                host_io::quoted(&run)
            ),
            "1",
            Duration::from_secs(90),
        )
        .await;
        let open = open_round_reads(&project, &run).await;
        std::fs::write(world.bin().join("claude.d/verify-release"), "")?;
        ensure!(opened.is_ok(), "no verification.round_opened: {opened:?}");
        open?;
        let closed = world::until(
            &project,
            &format!(
                "SELECT count(*) FROM events WHERE run_id = {} AND kind = 'verification.round_closed'",
                host_io::quoted(&run)
            ),
            "1",
            Duration::from_secs(90),
        )
        .await;
        let turns = std::fs::read_to_string(world.bin().join("claude.d/verify-turns")).unwrap_or_default();
        let kinds = host_io::rows(
            &project,
            &format!(
                "SELECT kind, count(*) AS n FROM events WHERE run_id = {} AND (kind LIKE 'verification.%' OR kind LIKE \
                 'candidate.%' OR kind LIKE 'task.%' OR kind LIKE 'attempt.%') GROUP BY kind ORDER BY kind",
                host_io::quoted(&run)
            ),
        )?;
        let invalid = host_io::rows(
            &project,
            &format!(
                "SELECT seq, kind, json_extract(payload_json, '$.state') AS state, json_extract(payload_json, \
                 '$.status') AS status, json_extract(payload_json, '$.reasons') AS reasons, json_extract(payload_json, \
                 '$.result_status') AS result FROM events WHERE run_id = {r} AND kind IN \
                 ('verification.output_invalid', 'verification.result', 'verification.report', 'bridge.rejected') \
                 UNION ALL SELECT NULL, 'task ' || task_id, state, blocked_reason, role, NULL FROM tasks WHERE \
                 run_id = {r} UNION ALL SELECT NULL, 'report ' || role, state, reject_reason, status, NULL FROM \
                 independent_reports WHERE run_id = {r}",
                r = host_io::quoted(&run)
            ),
        )?;
        ensure!(
            closed.is_ok(),
            "no verification.round_closed: {closed:?}; turns {turns:?}; {kinds}; {invalid}"
        );
        // The driver's reader of the close: run_state, and the cancel trigger it feeds.
        let (state, round_closed) = driver::run_state(&project, &run)?;
        ensure!(round_closed, "run_state does not see the product's verification.round_closed ({state})");
        let states: BTreeMap<String, String> = driver::attempts(&project, &run)?
            .iter()
            .map(|r| {
                (
                    r["role"].as_str().unwrap_or_default().to_owned(),
                    r["state"].as_str().unwrap_or_default().to_owned(),
                )
            })
            .collect();
        let trigger = driver::cancel_trigger(&states, &state, round_closed);
        ensure!(
            trigger.as_deref() == Some("the first verification round closed"),
            "the cancel trigger on the closed round: {trigger:?}"
        );
        let (accepted, answers) =
            host_io::cancel(&host, &project, &run, "e2e-verify", "TEST-014-05 e2e: the round closed").await;
        ensure!(accepted, "CancelRun: {answers}");
        R::Ok(())
    }
    .await;
    host.shutdown().await;
    world.stop_fakes()?;
    outcome
}

/// S2C3-R-102: the driver's reader of the run ([`driver::run_state`]) polled while the run's round is open (its
/// `verification.round_opened` committed, no `verification.round_closed` before and after the read): no closed round
/// at any such read, and at least one such read.
async fn open_round_reads(project: &Path, run: &str) -> R {
    let count = |kind: &str| -> R<u64> {
        Ok(host_io::rows(
            project,
            &format!(
                "SELECT count(*) AS n FROM events WHERE run_id = {} AND kind = {}",
                host_io::quoted(run),
                host_io::quoted(kind)
            ),
        )?[0]["n"]
            .as_u64()
            .unwrap_or_default())
    };
    let open = || -> R<bool> {
        Ok(count("verification.round_opened")? == 1 && count("verification.round_closed")? == 0)
    };
    let mut reads = 0;
    for _ in 0..5 {
        let before = open()?;
        let (state, closed) = driver::run_state(project, run)?;
        if before && open()? {
            reads += 1;
            ensure!(
                !closed,
                "run_state reads the open round as closed (run {state})"
            );
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    ensure!(reads > 0, "no read of run_state while the round was open");
    Ok(())
}

/// The claude turn of (f): `tool-success` with a second tool pair ([`two_tools`]); each tool's command names its seed
/// and its output carries that seed's marker.
const TWO_TOOLS: &[Case] = &[Case {
    family: "claude-stream-json-v1",
    task: "T-E2E-TWO-TOOLS",
    role: "developer",
    agent: "claude",
    recording: TOOL_SUCCESS,
    raw: "stdout.jsonl",
    reply: "HOH_SAMPLE_OK",
    files: &[("echo hoh", "hoh"), ("echo s2c3-second", "s2c3-second")],
    tools: 2,
    fails: &[],
}];

/// (f)'s derived turn: `tool-success` with its tool pair (the tool_use frame and its tool_result) repeated after it as
/// a second Bash call of its own (its own message id, tool id, uuids, command and output).
fn two_tools() -> R<Vec<Value>> {
    let mut frames = frames_of(TOOL_SUCCESS)?;
    let call = frames
        .iter()
        .position(|f| f["type"] == "assistant" && f["message"]["content"][0]["type"] == "tool_use")
        .ok_or("no tool_use frame")?;
    let done = frames
        .iter()
        .position(|f| f["type"] == "user" && f["message"]["content"][0]["type"] == "tool_result")
        .ok_or("no tool_result frame")?;
    let (id, command, output) = (
        "toolu_s2c3second0000000001",
        "echo s2c3-second",
        "s2c3-second",
    );
    let mut second_call = frames[call].clone();
    second_call["message"]["id"] = json!("msg_s2c3second00000000001");
    second_call["uuid"] = json!("5c3d0001-0000-4000-8000-000000000001");
    second_call["message"]["content"][0]["id"] = json!(id);
    second_call["message"]["content"][0]["input"] =
        json!({"command": command, "description": "Print s2c3-second"});
    let mut second_done = frames[done].clone();
    second_done["uuid"] = json!("5c3d0001-0000-4000-8000-000000000002");
    second_done["message"]["content"][0]["tool_use_id"] = json!(id);
    second_done["message"]["content"][0]["content"] = json!(output);
    second_done["tool_use_result"]["stdout"] = json!(output);
    for meta in second_done["tool_result_meta"]
        .as_array_mut()
        .into_iter()
        .flatten()
    {
        meta["id"] = json!(id);
    }
    frames.splice(done + 1..done + 1, [second_call, second_done]);
    Ok(frames)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn s2c3_e2e_f_a_turn_with_two_tool_pairs_holds_the_tool_pairs_check() -> R {
    let world = World::new()?;
    let path = derived(&world, "tool-success-two-tools.jsonl", &two_tools()?)?;
    claude_world(&world, TWO_TOOLS[0].task, &path)?;
    let attempt = format!("{}/attempt-1", TWO_TOOLS[0].task);
    let problems = claude_run(&world, "e2e-two-tools", TWO_TOOLS, async |_, project, _| {
        let pairs = judge::tool_pairs(&driver::public_parts(project, &attempt)?);
        ensure!(
            pairs == 2,
            "the driver reads {pairs} tool pairs of the product's parts"
        );
        Ok(())
    })
    .await?;
    assert!(problems.is_empty(), "{problems:#?}");
    Ok(())
}

/// The claude turn of (g): `tool-success`, held open after its tool pair until the test releases it.
const HELD_OPEN: &[Case] = &[Case {
    family: "claude-stream-json-v1",
    task: "T-E2E-PREFIX",
    role: "developer",
    agent: "claude",
    recording: TOOL_SUCCESS,
    raw: "stdout.jsonl",
    reply: "HOH_SAMPLE_OK",
    files: &[("echo hoh", "hoh")],
    tools: 1,
    fails: &[],
}];

/// (g)'s scripted claude turn: the frames of `argv[1]` up to the first tool_result, then nothing until the file
/// `argv[2]` exists (at most 60 s), then the rest; exit 0.
const HOLD_OPEN: &str = r#"import json, os, sys, time
frames = open(sys.argv[1], encoding="utf-8").read().splitlines(True)
cut = next(i for i, l in enumerate(frames) if json.loads(l).get("type") == "user") + 1
sys.stdout.write("".join(frames[:cut]))
sys.stdout.flush()
deadline = time.time() + 60
while not os.path.exists(sys.argv[2]) and time.time() < deadline:
    time.sleep(0.05)
sys.stdout.write("".join(frames[cut:]))
sys.stdout.flush()
"#;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn s2c3_e2e_g_a_counted_read_while_the_turn_runs_is_a_prefix_before_its_end() -> R {
    let case = &HELD_OPEN[0];
    let world = World::new()?;
    world.claude(None)?;
    let body = world.claude_body(None)?;
    let cases = "case \"$HOH_ATTEMPT_ID\" in\n";
    ensure!(body.matches(cases).count() == 1, "the fake's turn cases");
    let recorded = Path::new(world::PROTOCOL)
        .join(TOOL_SUCCESS)
        .join("stdout.jsonl");
    let (standin, release) = (
        world.bin().join("claude.d/hold-open.py"),
        world.dir.path().join("release"),
    );
    std::fs::write(&standin, HOLD_OPEN)?;
    let ours = format!(
        "{cases}                  */{}/attempt-*) exec python3 '{}' '{}' '{}';;\n",
        case.task,
        standin.display(),
        recorded.display(),
        release.display()
    );
    world.script("claude", &body.replace(cases, &ours))?;
    world.bind_installed()?;
    let host = world::start_when_free(world.config()).await?;
    let project = world.project();
    let attempt = format!("{}/attempt-1", case.task);
    let outcome = async {
        let run = start(&host, &project, "e2e-prefix").await?;
        world::ready(&project, &run, &[(case.task, case.role)])?;
        // The turn held open after its tool pair: RUNNING as its process, its tool's parts committed.
        let until = std::time::Instant::now() + Duration::from_secs(60);
        let (pid, started) = loop {
            let rows = driver::attempts(&project, &run)?;
            let row = rows.iter().find(|r| r["attempt_id"] == attempt.as_str());
            let pid = row
                .filter(|r| r["state"] == "RUNNING")
                .and_then(|r| r["pid"].as_u64())
                .and_then(|p| u32::try_from(p).ok());
            if let Some(pid) = pid
                && let Some((_, started)) = observe::stat(pid)
                && driver::public_parts(&project, &attempt)?
                    .iter()
                    .any(|p| p.kind == "public.tool_completed")
            {
                break (pid, started);
            }
            ensure!(
                std::time::Instant::now() < until,
                "the turn was not held open with its tool's parts: {rows:?}"
            );
            tokio::time::sleep(Duration::from_millis(100)).await;
        };
        let read = driver::counted_read(&host, &project, &run, &attempt, pid, started).await?;
        std::fs::write(&release, "")?;
        let read = read.ok_or(
            "the driver's counted read did not count: the turn was not RUNNING through it",
        )?;
        ensure!(
            read.2
                .iter()
                .any(|x| x["attempt_id"] == attempt.as_str() || x.to_string().contains(&attempt)),
            "the counted read's timeline has no item of {attempt}: H {} {:?}",
            read.0,
            read.2
        );
        R::Ok(
            arbiter_with(
                &host,
                &world,
                &run,
                HELD_OPEN,
                &[CLAUDE],
                BTreeMap::from([(case.task, vec![read])]),
            )
            .await,
        )
    }
    .await;
    // Released whatever happened (a turn never held stays no longer than its own deadline).
    let _ = std::fs::write(&release, "");
    host.shutdown().await;
    world.stop_fakes()?;
    let problems = outcome?;
    assert!(problems.is_empty(), "{problems:#?}");
    Ok(())
}
