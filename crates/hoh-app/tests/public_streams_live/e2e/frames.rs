//! M4-T11 S2-c4, ADR-045 DC-S2C-FRAMES on what the PRODUCT wrote: each family the live test covers fed a recording
//! DERIVED at run time from its committed one (into the test's own directory; a committed recording is never edited or
//! added) with the frames a live log can contain and the committed ones do not: an empty line, a line that is no JSON,
//! a frame ended by CRLF, and an oversized frame the family's reader knows (claude's `user`, pi's `agent_end`, the App
//! Server's `turn/diff/updated`, each over the product's frame limit and skipped by the reader the live host installs
//! for its family, CR-040). The real host of TEST-011-05's world (its scripted agents on the world's own PATH, never an
//! agent installed on this machine) reads them with its own frame reader and writes what it writes (process.rs
//! `normalise`: `gap/<ordinal>/invalid_native_frame` for the empty and the non-JSON line,
//! `gap/<ordinal>/native_frame_incomplete_or_skipped` for the skipped one); the driver's own read path and its judge
//! must hold on it exactly as on the committed recordings ([`super::arbiter`]: reads, verdict, forgeries).
//!
//! Two more frames of the oversized one's kind follow it (claude's internal `user` text, the App Server's diff
//! notifications): the product counts only the frames its reader yielded as JSON, so a judge that reads the skipped
//! frame as JSON counts one more (S2C2-R-101). codex exec gets the empty, non-JSON and CRLF lines and two
//! `command_execution` items completed over the frame limit (from the committed 0.171.0 `exec-read-file-success`, their
//! outputs padded): exec's reader reduces each (codex/exec.rs `REDUCE`, exposed as `codex::EXEC_REDUCE`,
//! S2C4-EXEC-REDUCE), the reviewed-key guard rejects its reduced `aggregated_output` object (no tool completion part is
//! written), and the product writes `gap/<ordinal>/unreviewed_native_shape/tool/<id>` and the `unreviewed_native_shape`
//! diagnostic beside `gap/<ordinal>/native_frame_reduced`.

use super::super::app_common::world::{self, World};
use super::super::host_io::{self, R};
use super::{Case, arbiter, exec_run_with, start};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

/// More than the product's frame limit (hoh_agents::frame::FRAME_LIMIT, 1 MiB).
const OVERSIZED: usize = (1 << 20) + (64 << 10);
/// The line that is no JSON.
const NOT_JSON: &str = "s2c4: a stdout line that is not JSON";
const INVALID: &str = "invalid_native_frame";
const SKIPPED: &str = "native_frame_incomplete_or_skipped";
const REDUCED: &str = "native_frame_reduced";

/// The claude, pi and App Server v1 turns of one team run (the main E2E's TEAM), each on its derived recording.
const TEAM: &[Case] = &[
    Case {
        family: "claude-stream-json-v1",
        task: "T-S2C4-DEV",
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
        task: "T-S2C4-QA",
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
        task: "T-S2C4-RV",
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

/// The admitted exec turn (the main E2E's EXEC) on its derived recording. Its derived `command_execution` item makes no
/// tool pair: the product reads its reduced completion (the output a `{"truncated": true, ...}` object,
/// frame/reduce.rs) as an unreviewed shape of the family's reviewed keys (codex-exec-v1 `aggregated_output: string`)
/// and ends the tool with that gap (`gap/<ordinal>/unreviewed_native_shape/tool/<id>`) beside the reduced frame's own,
/// never complete.
const EXEC: &[Case] = &[Case {
    family: "codex-exec-v1",
    task: "T-S2C4-EXEC",
    role: "developer",
    agent: "codex",
    recording: "codex/0.166.0/exec",
    raw: "exec.stdout.jsonl",
    reply: "HOH_SAMPLE_OK",
    files: &[],
    tools: 0,
    fails: &[],
}];

/// The committed exec recording with a `command_execution` item (its `item.started` and `item.completed`).
const EXEC_TOOL: &str = "codex/0.171.0/exec-read-file-success";

/// The held App Server v2 turn (the main E2E's HELD) on its derived recording.
const HELD: &[Case] = &[Case {
    family: "codex-app-server-v2",
    task: "S2BP-S2C4-FRAMES",
    role: "s2bp_s2c4_frames",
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

/// The committed recording's stdout lines, as recorded (bytes and key order kept: the reader's skip rules know a
/// frame by its exact start).
fn lines(recording: &str) -> R<Vec<String>> {
    let text = std::fs::read_to_string(
        Path::new(world::PROTOCOL)
            .join(recording)
            .join("stdout.jsonl"),
    )?;
    Ok(text.lines().map(str::to_owned).collect())
}

/// `text` repeated past the frame limit.
fn padding() -> String {
    "x".repeat(OVERSIZED)
}

/// A stdout the fake prints as it is (claude, exec): the lines, each ended by its own terminator.
fn printed(lines: &[(String, &str)]) -> Vec<u8> {
    lines
        .iter()
        .flat_map(|(line, end)| [line.as_bytes(), end.as_bytes()].concat())
        .collect()
}

/// What a derived recording asks of the product's reader: the frames (by the ordinal the reader gives them) the
/// product must have written a reader's gap for, with its reason.
type Expected = Vec<(u64, &'static str)>;

/// claude's `tool-success` with an empty line, a CRLF frame, a non-JSON line, an internal `user` text frame over the
/// frame limit (skipped: claude.rs `SKIP` knows `{"type":"user",`) and two small ones after it, the final message
/// ended by CRLF.
fn claude_derived(world: &World) -> R<(PathBuf, Expected)> {
    let l = lines(TEAM[0].recording)?;
    let tool_result: Value = serde_json::from_str(&l[3])?;
    let session = tool_result["session_id"].as_str().ok_or("no session_id")?;
    let user = |n: usize, text: &str| {
        // Built as text: "type" first, as claude writes it (the skip rule reads the frame's start).
        format!(
            "{{\"type\":\"user\",\"message\":{{\"role\":\"user\",\"content\":[{{\"type\":\"text\",\"text\":{}}}]}},\
             \"parent_tool_use_id\":null,\"session_id\":{},\"uuid\":\"s2c4-internal-{n}\",\
             \"timestamp\":\"2026-11-04T15:12:20.949Z\"}}",
            json!(text),
            json!(session)
        )
    };
    let frames = vec![
        (l[0].clone(), "\n"),
        (l[1].clone(), "\n"),
        (String::new(), "\n"),
        (l[2].clone(), "\r\n"),
        (NOT_JSON.to_owned(), "\n"),
        (user(0, &padding()), "\n"),
        (user(1, "s2c4 internal note one"), "\n"),
        (user(2, "s2c4 internal note two"), "\n"),
        (l[3].clone(), "\n"),
        (l[4].clone(), "\r\n"),
        (l[5].clone(), "\n"),
    ];
    let path = derived_file(world, "claude-frames.jsonl", &printed(&frames))?;
    Ok((path, vec![(2, INVALID), (4, INVALID), (5, SKIPPED)]))
}

/// pi's `rpc-prompt` through its fake's pseudo-records ([`world::PI_RPC`]: `hoh_raw` sends text as it is): an empty
/// line after `turn_start`, a non-JSON line and a CRLF `message_update`, its `agent_end` over the frame limit (skipped:
/// pi.rs `SKIP` knows `{"type":"agent_end",`).
fn pi_derived(world: &World) -> R<Expected> {
    let l = lines(TEAM[1].recording)?;
    let raw = |text: String| json!({"hoh_raw": [text, 1]}).to_string();
    let end = "{\"type\":\"agent_end\",\"messages\":[{\"role\":\"system\",\"content\":\"";
    if !l[15].starts_with(end) {
        return Err(format!("pi's agent_end starts {:?}", &l[15][..80.min(l[15].len())]).into());
    }
    let agent_end = format!("{end}{}{}", padding(), &l[15][end.len()..]);
    let mut out: Vec<String> = l[..4].to_vec();
    out.push(raw("\n".into()));
    out.extend(l[4..9].iter().cloned());
    out.push(raw(format!("{NOT_JSON}\n")));
    out.push(raw(format!("{}\r\n", l[9])));
    out.extend(l[10..15].iter().cloned());
    out.push(agent_end);
    out.push(l[16].clone());
    // The fake's own copy (World::pi_body), which every pi turn of this world replays.
    std::fs::write(
        world.bin().join("pi.d/frames.jsonl"),
        out.iter().map(|f| format!("{f}\n")).collect::<String>(),
    )?;
    Ok(vec![(4, INVALID), (10, INVALID), (17, SKIPPED)])
}

/// An App Server recording's lines (`lines`, the fake's frames file: one JSON frame or pseudo-frame per line) with an
/// empty line, a non-JSON line, a `turn/diff/updated` over the frame limit (skipped: app_server.rs `SKIP` knows
/// `{"method":"turn/diff/updated","params":`) and two small ones after the frame at `after`, and the frame at `crlf`
/// (after them) sent ended by CRLF ([`world::APP_SERVER`]'s `hoh_raw` writes its text as it is).
fn app_server_derived(lines: &[String], after: usize, crlf: usize) -> R<(Vec<String>, Expected)> {
    let started = lines
        .iter()
        .find_map(|l| {
            serde_json::from_str::<Value>(l)
                .ok()
                .filter(|v| v["method"] == "turn/started")
        })
        .ok_or("no turn/started")?;
    let (thread, turn) = (
        started["params"]["threadId"].clone(),
        started["params"]["turn"]["id"].clone(),
    );
    let diff = |text: &str| {
        // "method" first, as codex writes it (the skip rule reads the frame's start).
        format!(
            "{{\"method\":\"turn/diff/updated\",\"params\":{{\"threadId\":{thread},\"turnId\":{turn},\"diff\":{}}}}}",
            json!(text)
        )
    };
    let raw = |text: String| json!({"hoh_raw": {"byte": text, "count": 1}}).to_string();
    let mut out: Vec<String> = lines[..=after].to_vec();
    out.push(raw("\n".into()));
    out.push(raw(format!("{NOT_JSON}\n")));
    out.push(diff(&padding()));
    out.push(diff("diff --git a/s2c4 b/s2c4\n+one\n"));
    out.push(diff("diff --git a/s2c4 b/s2c4\n+one\n+two\n"));
    for (i, l) in lines.iter().enumerate().skip(after + 1) {
        out.push(if i == crlf {
            raw(format!("{l}\r\n"))
        } else {
            l.clone()
        });
    }
    let at = after as u64 + 1;
    Ok((
        out,
        vec![(at, INVALID), (at + 1, INVALID), (at + 2, SKIPPED)],
    ))
}

/// codex exec's recording with an empty line, its `turn.started` ended by CRLF, a non-JSON line, then [`EXEC_TOOL`]'s
/// `command_execution` item started and completed, its completion's output padded over the frame limit (reduced:
/// codex/exec.rs `REDUCE` knows `{"type":"item.completed","item":{"id":"<id>","type":"command_execution",`), and the
/// same item again under another id: two reduced frames of one kind, so the product's aggregated diagnostic of their
/// shape counts both (its first entry and its summary, judged by the arbiter's seq_order: S2C4-R-100).
fn exec_derived(world: &World) -> R<(PathBuf, Expected)> {
    let l = lines(EXEC[0].recording)?;
    let tool = lines(EXEC_TOOL)?;
    let started = tool
        .iter()
        .find(|f| f.starts_with("{\"type\":\"item.started\",\"item\":{\"id\":\"item_3\",\"type\":\"command_execution\","))
        .ok_or("no command_execution item.started")?;
    let completed = tool
        .iter()
        .find(|f| f.starts_with("{\"type\":\"item.completed\",\"item\":{\"id\":\"item_3\",\"type\":\"command_execution\","))
        .ok_or("no command_execution item.completed")?;
    // The output's value replaced in place (key order kept: the reduction rule reads the frame's start).
    let output = "\"aggregated_output\":\"";
    let at = completed.find(output).ok_or("no aggregated_output")? + output.len();
    let end = at
        + completed[at..]
            .find('"')
            .ok_or("an unended aggregated_output")?;
    let oversized = format!("{}{}{}", &completed[..at], padding(), &completed[end..]);
    let frames = vec![
        (l[0].clone(), "\n"),
        (String::new(), "\n"),
        (l[1].clone(), "\r\n"),
        (NOT_JSON.to_owned(), "\n"),
        (started.clone(), "\n"),
        (oversized.clone(), "\n"),
        (started.replace("\"item_3\"", "\"item_5\""), "\n"),
        (oversized.replace("\"item_3\"", "\"item_5\""), "\n"),
        (l[2].clone(), "\n"),
        (l[3].clone(), "\n"),
    ];
    let path = derived_file(world, "exec-frames.jsonl", &printed(&frames))?;
    Ok((
        path,
        vec![(1, INVALID), (3, INVALID), (5, REDUCED), (7, REDUCED)],
    ))
}

/// `bytes` in the test's own directory `<world>/derived/<name>`: its path.
fn derived_file(world: &World, name: &str, bytes: &[u8]) -> R<PathBuf> {
    let dir = world.dir.path().join("derived");
    std::fs::create_dir_all(&dir)?;
    let path = dir.join(name);
    std::fs::write(&path, bytes)?;
    Ok(path)
}

/// The test's precondition, not the judge: the product's reader met the derived frames as intended, i.e. the store
/// has the attempt's reader gap `gap/<ordinal>/<reason>` at each expected ordinal (else the derivation did not reach
/// the product's reader as it says).
fn reader_gaps(project: &Path, case: &Case, expected: &Expected) -> Vec<String> {
    let attempt = format!("{}/attempt-1", case.task);
    let found = host_io::rows(
        project,
        &format!(
            "SELECT json_extract(payload_json, '$.native_item_id') AS id, \
             json_extract(payload_json, '$.received_offset') AS at FROM events WHERE kind = 'public.gap' AND \
             json_extract(payload_json, '$.attempt_id') = {} ORDER BY seq",
            host_io::quoted(&attempt)
        ),
    );
    let gaps: Vec<(String, Option<u64>)> = match found {
        Ok(rows) => rows
            .as_array()
            .into_iter()
            .flatten()
            .map(|r| {
                (
                    r["id"].as_str().unwrap_or_default().to_owned(),
                    r["at"].as_u64(),
                )
            })
            .collect(),
        Err(e) => return vec![format!("{attempt}: the store's gaps: {e}")],
    };
    eprintln!(
        "{} ({}): the product's gaps {gaps:?}",
        case.task, case.family
    );
    expected
        .iter()
        .filter(|(at, reason)| !gaps.contains(&(format!("gap/{at}/{reason}"), Some(*at))))
        .map(|(at, reason)| {
            format!(
                "{attempt} ({}): the product wrote no gap/{at}/{reason}: {gaps:?}",
                case.family
            )
        })
        .collect()
}

/// claude, pi and codex's App Server v1 in one run, each turn on its derived recording.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn s2c4_e2e_frames_a_claude_pi_and_app_server_v1_on_derived_frames() -> R {
    let world = World::new()?;
    world.claude(None)?;
    let (claude, claude_gaps) = claude_derived(&world)?;
    let body = world.claude_body(None)?;
    let cases = "case \"$HOH_ATTEMPT_ID\" in\n";
    assert_eq!(body.matches(cases).count(), 1, "the fake's turn cases");
    let ours = format!(
        "{cases}                  */{}/attempt-*) cat '{}'; exit 0;;\n",
        TEAM[0].task,
        claude.display()
    );
    world.script("claude", &body.replace(cases, &ours))?;
    world.codex("gpt-6-astra")?;
    let frames = world.bin().join("codex.d/frames.jsonl");
    let v1: Vec<String> = std::fs::read_to_string(&frames)?
        .lines()
        .map(str::to_owned)
        .collect();
    // After the user message's item/completed (11); the agent message's first delta (13) by CRLF.
    let (derived, codex_gaps) = app_server_derived(&v1, 11, 13)?;
    std::fs::write(
        &frames,
        derived.iter().map(|f| format!("{f}\n")).collect::<String>(),
    )?;
    world.pi()?;
    let pi_gaps = pi_derived(&world)?;
    world.bind_installed()?;
    let host = world::start_when_free(world.config()).await?;
    let project = world.project();
    let mut problems = Vec::new();
    let outcome = async {
        let run = start(&host, &project, "s2c4-team").await?;
        let tasks: Vec<(&str, &str)> = TEAM.iter().map(|c| (c.task, c.role)).collect();
        world::ready(&project, &run, &tasks)?;
        let versions = [
            ("claude", "2.1.318 (Claude Code)"),
            ("pi", "1.5.0"),
            ("codex", "codex-cli 0.166.0"),
        ];
        let judged = arbiter(&host, &world, &run, TEAM, &versions).await;
        for (case, expected) in TEAM.iter().zip([&claude_gaps, &pi_gaps, &codex_gaps]) {
            problems.extend(reader_gaps(&project, case, expected));
        }
        problems.extend(judged);
        R::Ok(())
    }
    .await;
    host.shutdown().await;
    world.stop_fakes()?;
    outcome?;
    assert!(problems.is_empty(), "{problems:#?}");
    Ok(())
}

/// codex exec (TEST-011-05's codex-exec mode, admitted), its turn on its derived recording.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn s2c4_e2e_frames_b_codex_exec_on_derived_frames() -> R {
    let derive = |world: &World| -> R<Expected> {
        let (path, gaps) = exec_derived(world)?;
        let script = world.bin().join("codex");
        let text = std::fs::read_to_string(&script)?;
        let recorded = "cat \"$f/exec/stdout.jsonl\"";
        if text.matches(recorded).count() != 1 {
            return Err("the fake's exec turn".into());
        }
        std::fs::write(
            &script,
            text.replace(recorded, &format!("cat '{}'", path.display())),
        )?;
        Ok(gaps)
    };
    let problems = exec_run_with(EXEC, true, derive, |project, expected| {
        reader_gaps(project, &EXEC[0], &expected)
    })
    .await?;
    assert!(problems.is_empty(), "{problems:#?}");
    Ok(())
}

/// codex 0.174.0's App Server v2 with its final answer held, its turn on its derived recording.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn s2c4_e2e_frames_c_app_server_v2_held_on_derived_frames() -> R {
    let world = world::world_174(&[HELD[0].task])?;
    let d = world.bin().join("codex.d");
    // After the user message's item/completed (13); the commentary's first delta (15) by CRLF.
    let (derived, expected) = app_server_derived(&lines(HELD[0].recording)?, 13, 15)?;
    std::fs::write(
        d.join(format!("{}.jsonl", HELD[0].task)),
        derived.iter().map(|f| format!("{f}\n")).collect::<String>(),
    )?;
    std::fs::write(d.join(format!("{}.opt", HELD[0].task)), "")?;
    let host = world::start_when_free(world.config()).await?;
    let project = world.project();
    let mut problems = Vec::new();
    let outcome = async {
        let run = start(&host, &project, "s2c4-held").await?;
        world::ready(&project, &run, &[(HELD[0].task, HELD[0].role)])?;
        let judged = arbiter(&host, &world, &run, HELD, &[("codex", "codex-cli 0.174.0")]).await;
        problems.extend(reader_gaps(&project, &HELD[0], &expected));
        problems.extend(judged);
        R::Ok(())
    }
    .await;
    host.shutdown().await;
    world.stop_fakes()?;
    outcome?;
    assert!(problems.is_empty(), "{problems:#?}");
    Ok(())
}
