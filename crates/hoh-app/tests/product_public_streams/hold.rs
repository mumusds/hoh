//! M4-T11 S2-b' (CR-054, owner option A; AC-011-05's CR-054 clause, TEST-011-05) through the product runner, the host's
//! public drain, the writer and the project database, read back from Persistence (public events, their objects and the
//! run's public timeline; never UI events injected by the test): a codex 0.174.0 (the recorded helps and App Server
//! schema of the agent snapshot's copy, which select `codex-app-server-v2`) whose final answer is held until its
//! `item/completed` and published whole by the display decision that frame carries (section 3.4); hide, block and an
//! unreadable decision never put any part of the answer in public storage; a held answer whose completion never comes
//! (the stream's end, the process killed, the run cancelled, the turn ending first) or whose completion frame is over
//! the frame limit (REQ-027 behaviour 7) is never published: its block has only the withheld gap its item/started
//! registered, stored before any end (section 3.6); a streamed commentary whose own completion hides it keeps what it
//! published and never completes (section 3.7). Protocol fakes, never live agents: the turns
//! are synthetic, the recorded `codex/0.174.0/app-server-read-file-success` up to its final answer replayed as
//! recorded, then the test's final answer (its text and its moderation; no recording with a non-null moderation
//! exists); a fake's `hoh_hold`/`hoh_kill` pseudo-record is an instruction to the fake, not sent.
use super::chain::{object_bytes, public_rows};
use super::*;

/// The held answer's deltas of a variant's task (each its own: the run's timeline holds every attempt's blocks); none
/// of them may be public before its item/completed, nor ever under hide, block, an unreadable decision or a completion
/// that never comes.
fn chain_lines(task: &str) -> [String; 3] {
    ["ONE\n", "TWO\n", "TAIL"].map(|piece| format!("S2BP_CHAIN_{task}_{piece}"))
}
/// A block decision's protection type: never public either.
const CHAIN_PROTECTION: &str = "S2BP_CHAIN_PROTECTION_4b1e";
const RECORDING: &str = "codex/0.174.0/app-server-read-file-success";

fn chain_text(task: &str) -> String {
    chain_lines(task).concat()
}

/// Whether `text` holds any piece of the held answer of `attempt`'s task (`<task>/attempt-<n>`, or the task) or the
/// protection type.
fn leak(attempt: &str, text: &str) -> Option<String> {
    let task = attempt.split('/').next().unwrap_or(attempt);
    chain_lines(task)
        .iter()
        .map(|l| l.trim_end_matches('\n').to_owned())
        .chain([CHAIN_PROTECTION.to_owned()])
        .find(|piece| text.contains(piece.as_str()))
}

/// Replace every string equal to `from` in `value` by `to`.
fn replace_strings(value: &mut Value, from: &str, to: &str) {
    match value {
        Value::String(s) if s == from => *s = to.to_owned(),
        Value::Array(items) => items.iter_mut().for_each(|v| replace_strings(v, from, to)),
        Value::Object(map) => map.values_mut().for_each(|v| replace_strings(v, from, to)),
        _ => {}
    }
}

/// How a variant's turn goes on after the held answer's last delta.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum End {
    /// The fake waits for `release-<task>`, then sends the completion with `moderation` and the rest of the turn.
    HeldThenCompleted,
    /// The completion with `moderation`, then the rest of the turn.
    Completed,
    /// The stream ends (`--exit-when-done`).
    Eof,
    /// The fake kills itself (SIGKILL).
    Kill,
    /// The rest of the turn (turn/completed among it), then the completion.
    TurnFirst,
    /// A completion whose frame is over the frame limit.
    Huge,
    /// The fake waits for `release-<task>` (the test cancels the run meanwhile).
    Held,
    /// As [`End::Completed`], the streamed commentary's own item/completed carrying a hide decision (section 3.7).
    CommentaryHidden,
}

struct Variant {
    task: &'static str,
    end: End,
    moderation: Value,
}

fn variants() -> Vec<Variant> {
    vec![
        Variant {
            task: "S2BP-SHOW",
            end: End::HeldThenCompleted,
            moderation: Value::Null,
        },
        Variant {
            task: "S2BP-HIDE",
            end: End::Completed,
            moderation: json!({"moderated": true, "promptWellbeingResults": null, "display": {"mode": "hide",
                "version": 1, "replacement": {"kind": "wellbeingPromptHelpline"}}}),
        },
        Variant {
            task: "S2BP-BLOCK",
            end: End::Completed,
            moderation: json!({"moderated": true, "display": {"mode": "block", "version": 1,
                "reason": {"kind": "protection", "protectionType": CHAIN_PROTECTION}}}),
        },
        Variant {
            task: "S2BP-RESTRICT",
            end: End::Completed,
            moderation: json!({"moderated": true, "display": null}),
        },
        Variant {
            task: "S2BP-EOF",
            end: End::Eof,
            moderation: Value::Null,
        },
        Variant {
            task: "S2BP-KILL",
            end: End::Kill,
            moderation: Value::Null,
        },
        Variant {
            task: "S2BP-TURNEND",
            end: End::TurnFirst,
            moderation: Value::Null,
        },
        Variant {
            task: "S2BP-STREAMHIDE",
            end: End::CommentaryHidden,
            moderation: Value::Null,
        },
        Variant {
            task: "S2BP-HUGE",
            end: End::Huge,
            moderation: Value::Null,
        },
    ]
}

/// The recorded 0.174.0 turn with the test's final answer: up to its final answer as recorded, the answer's
/// item/started (no text), the three [`chain_lines`] deltas of `task`, then `end`.
fn turn(d: &Path, task: &str, end: End, moderation: &Value) -> R<String> {
    let recorded: Vec<Value> =
        std::fs::read_to_string(format!("{PROTOCOL}/{RECORDING}/stdout.jsonl"))?
            .lines()
            .map(serde_json::from_str)
            .collect::<Result<_, _>>()?;
    let is_final = |f: &Value, method: &str| {
        f["method"] == method
            && f["params"]["item"]["type"] == "agentMessage"
            && f["params"]["item"]["phase"] == "final_answer"
    };
    let first = recorded
        .iter()
        .position(|f| is_final(f, "item/started"))
        .ok_or("no final answer item/started")?;
    let done = recorded
        .iter()
        .position(|f| is_final(f, "item/completed"))
        .ok_or("no final answer item/completed")?;
    let answer = recorded[done]["params"]["item"]["text"]
        .as_str()
        .ok_or("no recorded answer")?
        .to_owned();
    let mut frames: Vec<Value> = recorded[..first].to_vec();
    if end == End::CommentaryHidden {
        let commentary = frames
            .iter_mut()
            .find(|f| {
                f["method"] == "item/completed"
                    && f["params"]["item"]["type"] == "agentMessage"
                    && f["params"]["item"]["phase"] == "commentary"
            })
            .ok_or("no commentary item/completed")?;
        commentary["params"]["item"]["moderation"] = json!({"moderated": true, "display": {"mode": "hide",
            "version": 1, "replacement": {"kind": "wellbeingPromptHelpline"}}});
    }
    let mut started = recorded[first].clone();
    started["params"]["item"]["text"] = json!("");
    frames.push(started);
    let shape = recorded[first + 1].clone();
    assert_eq!(shape["method"], "item/agentMessage/delta", "{shape}");
    for line in chain_lines(task) {
        let mut delta = shape.clone();
        delta["params"]["delta"] = json!(line);
        frames.push(delta);
    }
    let mut completed = recorded[done].clone();
    completed["params"]["item"]["text"] = json!(chain_text(task));
    completed["params"]["item"]["moderation"] = moderation.clone();
    let mut rest: Vec<Value> = recorded[done + 1..].to_vec();
    for frame in &mut rest {
        replace_strings(frame, &answer, &chain_text(task));
    }
    let release = json!({"hoh_hold": d.join(format!("release-{task}")).display().to_string()});
    match end {
        End::HeldThenCompleted => {
            frames.push(release);
            frames.push(completed);
            frames.extend(rest);
        }
        End::Completed | End::CommentaryHidden => {
            frames.push(completed);
            frames.extend(rest);
        }
        End::Eof => {}
        End::Kill => frames.push(json!({"hoh_kill": true})),
        End::TurnFirst => {
            frames.extend(rest);
            frames.push(completed);
        }
        End::Huge => {
            completed["params"]["item"]["text"] =
                json!(format!("{}{}", chain_text(task), "x".repeat(1 << 20)));
            frames.push(completed);
            frames.extend(rest);
        }
        End::Held => {
            frames.push(release);
            frames.push(completed);
            frames.extend(rest);
        }
    }
    Ok(frames.iter().map(|f| format!("{f}\n")).collect())
}

/// The codex role of a variant's task: its own (`s2bp_show`, ...), so its attempt starts its own thread (one role's
/// attempts resume the role's session, which no recorded turn answers).
fn role(task: &str) -> String {
    task.to_lowercase().replace('-', "_")
}

/// A world whose codex is 0.174.0 as recorded (helps, App Server schema), its App Server turns for an attempt of task
/// `S2BP-*` the test's `codex.d/<task>.jsonl`, run with `codex.d/<task>.opt`'s options; the project's team has a codex
/// role of each of `tasks` ([`role`], the reviewer's contract).
fn world_174(tasks: &[&str]) -> R<World> {
    let world = World::new()?;
    let project = world.project();
    std::fs::create_dir_all(project.join(".hoh"))?;
    let team: String = tasks
        .iter()
        .map(|task| {
            format!(
                "[team.{}]\nagent = \"codex\"\nprompt = \"builtin:reviewer\"\n",
                role(task)
            )
        })
        .collect();
    std::fs::write(
        project.join(".hoh/config.toml"),
        format!("config_version = \"1.0\"\n{team}"),
    )?;
    world.claude(None)?;
    world.pi()?;
    let body = world
        .codex_body("gpt-6-astra", "A")?
        .replace(
            &format!("{PROTOCOL}/codex/0.166.0'"),
            &format!("{PROTOCOL}/codex/0.174.0'"),
        )
        .replace("echo 'codex-cli 0.166.0'", "echo 'codex-cli 0.174.0'");
    assert_eq!(body.matches("0.174.0").count(), 2, "{body}");
    // The test's branch first: before the world's own (`*HUGE*` would take S2BP-HUGE). The marker is
    // `<project>/<task>/attempt-<n>`: the task is the part before `/attempt-`, after the project's id.
    let cases = "case \"$HOH_ATTEMPT_ID\" in\n";
    assert_eq!(body.matches(cases).count(), 1, "{body}");
    let body = body.replace(
        cases,
        &format!(
            "{cases}                    *S2BP-*) n=\"${{HOH_ATTEMPT_ID%/attempt-*}}\"; n=\"${{n##*/}}\"; frames=\"$d/$n.jsonl\"; opt=$(cat \"$d/$n.opt\");;\n"
        ),
    );
    world.script("codex", &body)?;
    world.bind_installed()?;
    Ok(world)
}

fn write_turn(world: &World, task: &str, end: End, moderation: &Value) -> R {
    let d = world.bin().join("codex.d");
    std::fs::write(
        d.join(format!("{task}.jsonl")),
        turn(&d, task, end, moderation)?,
    )?;
    std::fs::write(
        d.join(format!("{task}.opt")),
        if end == End::Eof {
            "--exit-when-done"
        } else {
            ""
        },
    )?;
    Ok(())
}

/// What `attempt` has when a wait for it fails: its state, its task's, and each public event's kind, activity and
/// leading text (fakes' synthetic text only).
fn seen(project: &Path, attempt: &str) -> String {
    let task = attempt.split('/').next().unwrap_or(attempt);
    let state = query(
        project,
        &format!(
            "SELECT coalesce((SELECT state||'/'||coalesce(failure_reason,'') FROM attempts WHERE attempt_id='{attempt}'),'none')||'; task '||\
             coalesce((SELECT state||'/'||coalesce(blocked_reason,'') FROM tasks WHERE task_id='{task}'),'none')"
        ),
    )
    .unwrap_or_else(|e| e.to_string());
    let rows = public_rows(project, attempt).unwrap_or_default();
    let parts: Vec<String> = rows
        .iter()
        .map(|r| {
            let text: String = r["payload"]["text"]
                .as_str()
                .unwrap_or_default()
                .chars()
                .take(240)
                .collect();
            format!("{} {} {text}", r["kind"], r["payload"]["activity"])
        })
        .collect();
    format!("attempt {state}; public: {}", parts.join(" | "))
}

/// The run's public timeline as the API serves it.
async fn timeline(host: &Host, run: &str) -> R<String> {
    let (status, body) = exchange(host, "GET", &format!("/v1/runs/{run}/timeline"), None).await?;
    assert_eq!(status, 200, "{body}");
    Ok(body.to_string())
}

/// Every public surface of `attempt` holds no piece of the held answer: its public events, their objects, the run's
/// timeline.
async fn nothing_leaks(
    host: &Host,
    project: &Path,
    run: &str,
    attempt: &str,
    when: &str,
) -> R<Vec<Value>> {
    let rows = public_rows(project, attempt)?;
    let raw = serde_json::to_string(&rows)?;
    assert_eq!(
        leak(attempt, &raw),
        None,
        "{attempt} {when}: public events: {raw}"
    );
    let objects = object_bytes(project, &rows)?;
    assert_eq!(
        leak(attempt, &objects),
        None,
        "{attempt} {when}: public objects"
    );
    let timeline = timeline(host, run).await?;
    assert_eq!(
        leak(attempt, &timeline),
        None,
        "{attempt} {when}: timeline: {timeline}"
    );
    Ok(rows)
}

fn of<'a>(rows: &'a [Value], kind: &str, activity: &str) -> Vec<&'a Value> {
    rows.iter()
        .filter(|r| {
            r["kind"] == kind
                && (r["payload"]["activity"] == activity || r["payload"]["reason"] == activity)
        })
        .collect()
}

/// The commentary, the command's start and end, usage: what streamed as before (section 3.8).
fn streamed_as_before(rows: &[Value], attempt: &str) {
    let raw = serde_json::to_string(rows).unwrap_or_default();
    assert!(
        rows.iter().any(|r| r["kind"] == "public.message"
            && r["payload"]["text"].as_str().is_some_and(|t| !t.is_empty())
            && leak(attempt, r["payload"]["text"].as_str().unwrap_or_default()).is_none()),
        "{attempt}: the commentary streams: {raw}"
    );
    assert!(
        rows.iter().any(|r| r["kind"] == "public.tool_started"),
        "{attempt}: tool start: {raw}"
    );
    assert!(
        rows.iter().any(|r| r["kind"] == "public.tool_completed"),
        "{attempt}: tool end: {raw}"
    );
}

/// The decided answer's `part` is on the block its item/started registered with the one withheld gap (section 3.6).
fn registered_on(rows: &[Value], part: &Value, attempt: &str) -> R {
    let raw = serde_json::to_string(rows)?;
    let gaps = of(rows, "public.gap", "final_answer_withheld");
    assert_eq!(gaps.len(), 1, "{attempt}: one registration gap: {raw}");
    assert_eq!(
        gaps[0]["payload"]["block_id"], part["payload"]["block_id"],
        "{attempt}: {raw}"
    );
    assert!(
        gaps[0]["seq"].as_i64() < part["seq"].as_i64(),
        "{attempt}: {raw}"
    );
    Ok(())
}

/// The one withheld gap of an answer whose completion never came, and no complete message on its block.
fn withheld(rows: &[Value], attempt: &str) -> R {
    let raw = serde_json::to_string(rows)?;
    let gaps = of(rows, "public.gap", "final_answer_withheld");
    assert_eq!(gaps.len(), 1, "{attempt}: one withheld gap: {raw}");
    let block = gaps[0]["payload"]["block_id"].as_str().ok_or("gap block")?;
    assert_ne!(gaps[0]["payload"]["complete"], true, "{attempt}: {raw}");
    assert!(
        !rows
            .iter()
            .any(|r| r["kind"] == "public.message" && r["payload"]["block_id"] == block),
        "{attempt}: nothing published on the held answer's block: {raw}"
    );
    Ok(())
}

#[tokio::test]
async fn test_011_05_s2bp_a_held_final_answer_reaches_public_storage_only_whole_through_product_runner()
-> R {
    let tasks: Vec<&str> = variants().iter().map(|v| v.task).collect();
    let world = world_174(&tasks)?;
    for v in variants() {
        write_turn(&world, v.task, v.end, &v.moderation)?;
    }
    let d = world.bin().join("codex.d");
    let host = start_when_free(world.config()).await?;
    let project = world.project();
    let outcome = async {
        let run = started(&host, &project, "s2bp-hold").await?;
        let roles: Vec<String> = tasks.iter().map(|task| role(task)).collect();
        let tasks: Vec<(&str, &str)> = tasks
            .iter()
            .zip(&roles)
            .map(|(task, role)| (*task, role.as_str()))
            .collect();
        ready(&project, &run, &tasks)?;
        // Section 3.2: while the held answer's deltas have come and its completion has not, nothing of it is public;
        // the commentary, the command and the usage before it are.
        let show = "S2BP-SHOW/attempt-1";
        until(
            &project,
            &format!(
                "SELECT count(*)>0 FROM events WHERE kind='public.diagnostic' AND \
                 json_extract(payload_json,'$.attempt_id')='{show}' AND \
                 json_extract(payload_json,'$.activity')='final_answer_held'"
            ),
            "1",
            Duration::from_secs(60),
        )
        .await
        .map_err(|e| format!("the held answer's diagnostic: {e}; {}", seen(&project, show)))?;
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert_eq!(
            query(&project, &format!("SELECT state FROM attempts WHERE attempt_id='{show}'"))?,
            "RUNNING"
        );
        let before = nothing_leaks(&host, &project, &run, show, "before item/completed").await?;
        // Section 3.6: the held block is registered at item/started with its gap, before any end.
        withheld(&before, show)?;
        streamed_as_before(&before, show);
        std::fs::write(d.join("release-S2BP-SHOW"), "")?;
        for v in variants() {
            let attempt = format!("{}/attempt-1", v.task);
            until(
                &project,
                &format!(
                    "SELECT count(*) FROM attempts WHERE attempt_id='{attempt}' AND \
                     state NOT IN ('PREPARED','STARTING','RUNNING')"
                ),
                "1",
                Duration::from_secs(60),
            )
            .await
            .map_err(|e| format!("{attempt}: {e}"))?;
        }
        // Section 3.4, show: the answer whole, once, complete, on its own block.
        let rows = public_rows(&project, show)?;
        let raw = serde_json::to_string(&rows)?;
        let whole: Vec<&Value> = rows
            .iter()
            .filter(|r| r["kind"] == "public.message" && leak(show, r["payload"]["text"].as_str().unwrap_or_default()).is_some())
            .collect();
        assert_eq!(whole.len(), 1, "{show}: one part: {raw}");
        assert_eq!(whole[0]["payload"]["text"], json!(chain_text("S2BP-SHOW")), "{raw}");
        assert_eq!(whole[0]["payload"]["complete"], true, "{raw}");
        registered_on(&rows, whole[0], show)?;
        streamed_as_before(&rows, show);
        // Hide, block and an unreadable decision: a notice naming the category (none for unreadable), no original.
        for (task, says, category, diagnostic) in [
            ("S2BP-HIDE", "回答已被替换", Some("wellbeingPromptHelpline"), false),
            ("S2BP-BLOCK", "回答已被拦截", Some("protection"), false),
            ("S2BP-RESTRICT", "回答已被拦截", None, true),
        ] {
            let attempt = format!("{task}/attempt-1");
            let rows = nothing_leaks(&host, &project, &run, &attempt, "after item/completed").await?;
            let raw = serde_json::to_string(&rows)?;
            assert!(!raw.contains("protectionType") && !raw.contains("trustedAccess"), "{raw}");
            let notices: Vec<&Value> = rows
                .iter()
                .filter(|r| {
                    r["kind"] == "public.message"
                        && r["payload"]["text"].as_str().is_some_and(|t| t.contains(says))
                })
                .collect();
            assert_eq!(notices.len(), 1, "{attempt}: one notice: {raw}");
            let notice = notices[0]["payload"]["text"].as_str().unwrap_or_default();
            assert!(!notice.is_empty());
            if let Some(category) = category {
                assert!(notice.contains(category), "{attempt}: {notice}");
            }
            assert_eq!(
                !of(&rows, "public.diagnostic", "final_answer_display_unrecognised").is_empty(),
                diagnostic,
                "{attempt}: {raw}"
            );
            registered_on(&rows, notices[0], &attempt)?;
            streamed_as_before(&rows, &attempt);
        }
        // Section 3.7: the streamed commentary whose completion hides it keeps what it published, never completes, has
        // the restriction's gap and diagnostic; the final answer of the same turn is still published whole.
        let restricted = "S2BP-STREAMHIDE/attempt-1";
        let rows = public_rows(&project, restricted)?;
        let raw = serde_json::to_string(&rows)?;
        let gaps = of(&rows, "public.gap", "streamed_answer_display_restricted");
        assert_eq!(gaps.len(), 1, "{restricted}: {raw}");
        let commentary = gaps[0]["payload"]["block_id"].clone();
        assert!(
            rows.iter().any(|r| r["kind"] == "public.message"
                && r["payload"]["block_id"] == commentary
                && r["payload"]["text"].as_str().is_some_and(|t| !t.is_empty())),
            "{restricted}: what it published stays: {raw}"
        );
        assert!(
            !rows
                .iter()
                .any(|r| r["payload"]["block_id"] == commentary && r["payload"]["complete"] == true),
            "{restricted}: never complete: {raw}"
        );
        assert!(
            !of(&rows, "public.diagnostic", "streamed_answer_display_restricted").is_empty(),
            "{restricted}: {raw}"
        );
        let whole: Vec<&Value> = rows
            .iter()
            .filter(|r| r["kind"] == "public.message" && r["payload"]["complete"] == true
                && r["payload"]["text"] == json!(chain_text("S2BP-STREAMHIDE")))
            .collect();
        assert_eq!(whole.len(), 1, "{restricted}: the answer whole: {raw}");
        // Section 3.6: the stream's end, the process killed, the turn ending first: no body, one gap, never complete.
        for task in ["S2BP-EOF", "S2BP-KILL", "S2BP-TURNEND"] {
            let attempt = format!("{task}/attempt-1");
            let rows = nothing_leaks(&host, &project, &run, &attempt, "after the stream's end").await?;
            withheld(&rows, &attempt)?;
            streamed_as_before(&rows, &attempt);
        }
        // REQ-027 behaviour 7: an item/completed over the frame limit fails the attempt; its body is never published.
        let huge = "S2BP-HUGE/attempt-1";
        assert_eq!(
            query(
                &project,
                &format!("SELECT state||'/'||coalesce(failure_reason,'') FROM attempts WHERE attempt_id='{huge}'")
            )?,
            "FAILED/PROTOCOL_FRAME_TOO_LARGE"
        );
        let rows = nothing_leaks(&host, &project, &run, huge, "after the oversized frame").await?;
        withheld(&rows, huge)?;
        let raw = serde_json::to_string(&rows)?;
        assert!(
            !rows.iter().any(|r| r["kind"] == "public.message" && r["payload"]["complete"] == true
                && r["payload"]["text"].as_str().is_some_and(|t| t.contains('x') && t.len() > 4096)),
            "{raw}"
        );
        R::Ok(())
    }
    .await;
    for v in variants() {
        let _ = std::fs::write(d.join(format!("release-{}", v.task)), "");
    }
    host.shutdown().await;
    world.stop_fakes()?;
    outcome
}

#[tokio::test]
async fn test_011_05_s2bp_a_cancelled_held_final_answer_is_never_published_through_product_runner()
-> R {
    // Section 3.6: CancelRun while the answer is held: the attempt ends cancelled, nothing of the answer is public, its
    // block has the withheld gap and is never complete.
    let task = "S2BP-CANCEL";
    let world = world_174(&[task])?;
    write_turn(&world, task, End::Held, &Value::Null)?;
    let d = world.bin().join("codex.d");
    let host = start_when_free(world.config()).await?;
    let project = world.project();
    let attempt = format!("{task}/attempt-1");
    let outcome = async {
        let run = started(&host, &project, "s2bp-cancel").await?;
        ready(&project, &run, &[(task, &role(task))])?;
        until(
            &project,
            &format!(
                "SELECT count(*)>0 FROM events WHERE kind='public.diagnostic' AND \
                 json_extract(payload_json,'$.attempt_id')='{attempt}' AND \
                 json_extract(payload_json,'$.activity')='final_answer_held'"
            ),
            "1",
            Duration::from_secs(60),
        )
        .await
        .map_err(|e| format!("the held answer's diagnostic: {e}; {}", seen(&project, &attempt)))?;
        let before = nothing_leaks(&host, &project, &run, &attempt, "before the cancel").await?;
        // Registered at item/started: the cancel stops the reader before the stream's end could add anything.
        withheld(&before, &attempt)?;
        let revision = query(&project, &format!("SELECT revision FROM runs WHERE run_id='{run}'"))?
            .parse::<i64>()?;
        let (status, answer) = common::fresh(json!(revision), |revision| {
            let body = json!({"schema_version": "1.0", "command_id": "cancel-s2bp", "idempotency_key": "cancel-s2bp",
                "expected_revision": revision, "kind": "CancelRun", "run_id": run,
                "payload": {"reason": "stop the held answer"}});
            let host = &host;
            async move { exchange(host, "POST", "/v1/commands", Some(&body)).await }
        })
        .await?;
        assert_eq!(status, 202, "{answer}");
        until(
            &project,
            &format!(
                "SELECT count(*) FROM attempts WHERE attempt_id='{attempt}' AND \
                 state IN ('SETTLED','FAILED','CANCELLED')"
            ),
            "1",
            Duration::from_secs(30),
        )
        .await?;
        let rows = nothing_leaks(&host, &project, &run, &attempt, "after the cancel").await?;
        withheld(&rows, &attempt)?;
        R::Ok(())
    }
    .await;
    let _ = std::fs::write(d.join(format!("release-{task}")), "");
    host.shutdown().await;
    world.stop_fakes()?;
    outcome
}
