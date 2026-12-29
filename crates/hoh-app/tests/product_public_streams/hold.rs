//! M4-T11 S2-b' (CR-054, owner option A; AC-011-05's CR-054 clause, TEST-011-05) through the product runner, the host's
//! public drain, the writer and the project database, read back from Persistence (public events, their objects and the
//! run's public timeline; never UI events injected by the test): a codex 0.174.0 (the recorded helps and App Server
//! schema of the agent snapshot's copy, which select `codex-app-server-v2`) whose final answer is held until its
//! `item/completed` and published whole by the display decision that frame carries (section 3.4); hide, block and an
//! unreadable decision never put any part of the answer in public storage; a held answer whose completion never comes
//! (the stream's end, the process killed, the run cancelled, the turn ending first) or whose completion frame is over
//! the frame limit (REQ-027 behaviour 7) is never published: its block has the registration its first frame stored
//! before any end and the one withheld gap the attempt's end wrote (section 3.6), while a block published whole has
//! no gap (fix 1); a streamed commentary whose own completion hides it keeps what it published and never completes
//! (section 3.7). Protocol fakes, never live agents: the turns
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

/// The run's public timeline as the API serves it: every page of it, `attempt`'s blocks alone when it is given.
pub(super) async fn timeline(host: &Host, run: &str, attempt: Option<&str>) -> R<Vec<Value>> {
    let mut route = format!("/v1/runs/{run}/timeline?limit=500");
    if let Some(attempt) = attempt {
        route.push_str(&format!("&attempt_id={}", attempt.replace('/', "%2F")));
    }
    let (mut pages, mut next) = (Vec::new(), route.clone());
    loop {
        let (status, body) = exchange(host, "GET", &next, None).await?;
        assert_eq!(status, 200, "{body}");
        let cursor = body["next_cursor"].as_str().map(str::to_owned);
        let watermark = body["watermark"].clone();
        pages.push(body);
        let Some(cursor) = cursor else {
            return Ok(pages);
        };
        next = format!("{route}&watermark={watermark}&cursor={cursor}");
    }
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
    let timeline = json!(timeline(host, run, None).await?).to_string();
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

/// The one registration of the held answer (section 3.6, fix 1 DC-S2BP-REG): a body-less diagnostic on its block,
/// stored at its first frame, never complete, never a gap; its block.
fn registration<'a>(rows: &'a [Value], attempt: &str) -> R<&'a Value> {
    let raw = serde_json::to_string(rows)?;
    let registered = of(rows, "public.diagnostic", "final_answer_withheld");
    assert_eq!(registered.len(), 1, "{attempt}: one registration: {raw}");
    let r = registered[0];
    assert_ne!(r["payload"]["complete"], true, "{attempt}: {raw}");
    assert!(
        r["payload"]["block_id"]
            .as_str()
            .is_some_and(|b| b.contains("/message/")),
        "{attempt}: the registration is on the answer's block: {raw}"
    );
    Ok(&r["payload"]["block_id"])
}

/// Before its item/completed: the answer's block has its registration and nothing else, no gap (the gap goes on it
/// only when the attempt ends without it published).
fn registered(rows: &[Value], attempt: &str) -> R {
    let raw = serde_json::to_string(rows)?;
    let block = registration(rows, attempt)?;
    assert!(
        !rows.iter().any(|r| r["payload"]["block_id"] == *block
            && matches!(r["kind"].as_str(), Some("public.message" | "public.gap"))),
        "{attempt}: only the registration on the held answer's block: {raw}"
    );
    Ok(())
}

/// The decided answer's `part` is on the block its first frame registered, after the registration, and that block has
/// no gap (fix 1, S2-b' review A (f): a block published whole reads complete).
fn registered_on(rows: &[Value], part: &Value, attempt: &str) -> R {
    let raw = serde_json::to_string(rows)?;
    let block = registration(rows, attempt)?;
    assert_eq!(*block, part["payload"]["block_id"], "{attempt}: {raw}");
    let registered = of(rows, "public.diagnostic", "final_answer_withheld");
    assert!(
        registered[0]["seq"].as_i64() < part["seq"].as_i64(),
        "{attempt}: {raw}"
    );
    assert!(
        !rows
            .iter()
            .any(|r| r["kind"] == "public.gap" && r["payload"]["block_id"] == *block),
        "{attempt}: a block published whole has no gap: {raw}"
    );
    Ok(())
}

/// An answer whose completion never came: its registration, the one withheld gap after it on the same block (written
/// when the attempt ended), never complete, nothing published on the block.
fn withheld(rows: &[Value], attempt: &str) -> R {
    let raw = serde_json::to_string(rows)?;
    let block = registration(rows, attempt)?;
    let gaps = of(rows, "public.gap", "final_answer_withheld");
    assert_eq!(gaps.len(), 1, "{attempt}: one withheld gap: {raw}");
    assert_eq!(gaps[0]["payload"]["block_id"], *block, "{attempt}: {raw}");
    assert_ne!(gaps[0]["payload"]["complete"], true, "{attempt}: {raw}");
    let registered = of(rows, "public.diagnostic", "final_answer_withheld");
    assert!(
        registered[0]["seq"].as_i64() < gaps[0]["seq"].as_i64(),
        "{attempt}: {raw}"
    );
    assert!(
        !rows.iter().any(|r| r["payload"]["block_id"] == *block
            && (r["kind"] == "public.message" || r["payload"]["complete"] == true)),
        "{attempt}: nothing published on the held answer's block: {raw}"
    );
    Ok(())
}

#[tokio::test]
async fn test_011_05_s2bp_a_held_final_answer_reaches_public_storage_only_whole_through_product_runner()
-> R {
    // With them one answer for each display decision, and a turn read after each of its frames (`decisions`).
    let tasks: Vec<&str> = variants()
        .iter()
        .map(|v| v.task)
        .chain([decisions::DECIDED, decisions::STEPPED])
        .collect();
    let world = world_174(&tasks)?;
    decisions::install(&world)?;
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
        // Section 3.6: the held block is registered at item/started, before any end; no gap while it is held.
        registered(&before, show)?;
        streamed_as_before(&before, show);
        std::fs::write(d.join("release-S2BP-SHOW"), "")?;
        decisions::stepped(&world, &host, &run).await?;
        decisions::decided(&world, &host, &run).await?;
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
    let _ = decisions::release(&world);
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
        registered(&before, &attempt)?;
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

/// The run's SSE stream as a client reads it (`GET /v1/events?run_id=`), up to the replay's `: upto H` mark.
pub(super) async fn client_sse(host: &Host, run: &str) -> R<String> {
    use tokio::io::AsyncWriteExt as _;
    let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", host.port)).await?;
    let request = format!(
        "GET /v1/events?run_id={run} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nX-HoH-Token: {}\r\n\r\n",
        host.port, host.token
    );
    stream.write_all(request.as_bytes()).await?;
    read_sse_stream(&mut stream).await
}

async fn read_sse_stream<S: tokio::io::AsyncRead + Unpin>(stream: &mut S) -> R<String> {
    use tokio::io::AsyncReadExt as _;
    let mut raw = Vec::new();
    let mut head_end = None;
    let mut chunked = false;
    let mut chunk_remaining = 0usize;
    let mut expect_chunk_crlf = false;
    let mut chunk_eof = false;
    let mut body_buf = Vec::new();
    let mut decoded = Vec::new();
    let mut saw_replay_mark = false;

    tokio::time::timeout(Duration::from_secs(30), async {
        let mut buf = [0u8; 16384];
        loop {
            let n = stream.read(&mut buf).await?;
            if n == 0 {
                break;
            }
            if head_end.is_none() {
                raw.extend_from_slice(&buf[..n]);
                let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") else {
                    continue;
                };
                let head = std::str::from_utf8(&raw[..pos])?;
                let status = head.lines().next().unwrap_or_default();
                if !status.starts_with("HTTP/1.1 200") {
                    return Err(format!("SSE: {status}").into());
                }
                chunked = head.lines().any(|l| {
                    let lower = l.to_ascii_lowercase();
                    lower.starts_with("transfer-encoding:") && lower.contains("chunked")
                });
                body_buf.extend_from_slice(&raw[pos + 4..]);
                head_end = Some(pos);
            } else {
                body_buf.extend_from_slice(&buf[..n]);
            }

            drain_sse_body(
                &mut body_buf,
                chunked,
                &mut chunk_remaining,
                &mut expect_chunk_crlf,
                &mut chunk_eof,
                &mut decoded,
            )?;
            if has_complete_replay_mark(&decoded) {
                saw_replay_mark = true;
                break;
            }
            if chunk_eof {
                break;
            }
        }
        R::Ok(())
    })
    .await??;

    if head_end.is_none() {
        let head = String::from_utf8_lossy(&raw);
        return Err(format!("SSE: {}", head.lines().next().unwrap_or_default()).into());
    }
    if !saw_replay_mark {
        return Err("SSE ended before the replay mark".into());
    }
    let end = complete_sse_prefix_len(&decoded);
    Ok(String::from_utf8(decoded[..end].to_vec())?)
}

fn has_complete_replay_mark(decoded: &[u8]) -> bool {
    const PREFIX: &[u8] = b": upto ";
    let mut pos = 0usize;
    while pos < decoded.len() {
        if decoded[pos..].starts_with(PREFIX) {
            let digits_start = pos + PREFIX.len();
            let mut j = digits_start;
            while j < decoded.len() && decoded[j].is_ascii_digit() {
                j += 1;
            }
            if j > digits_start
                && (decoded[j..].starts_with(b"\n\n") || decoded[j..].starts_with(b"\r\n\r\n"))
            {
                return true;
            }
        }
        match decoded[pos..].iter().position(|&b| b == b'\n') {
            Some(rel) => pos += rel + 1,
            None => break,
        }
    }
    false
}

fn drain_sse_body(
    body_buf: &mut Vec<u8>,
    chunked: bool,
    chunk_remaining: &mut usize,
    expect_chunk_crlf: &mut bool,
    chunk_eof: &mut bool,
    decoded: &mut Vec<u8>,
) -> R {
    if !chunked {
        decoded.extend_from_slice(body_buf);
        body_buf.clear();
        return Ok(());
    }
    loop {
        if *chunk_eof {
            break;
        }
        if *expect_chunk_crlf {
            if body_buf.len() < 2 {
                break;
            }
            if &body_buf[..2] != b"\r\n" {
                return Err("SSE chunked: missing CRLF after chunk".into());
            }
            body_buf.drain(..2);
            *expect_chunk_crlf = false;
        }
        if *chunk_remaining > 0 {
            if body_buf.is_empty() {
                break;
            }
            let take = (*chunk_remaining).min(body_buf.len());
            decoded.extend_from_slice(&body_buf[..take]);
            body_buf.drain(..take);
            *chunk_remaining -= take;
            if *chunk_remaining == 0 {
                *expect_chunk_crlf = true;
            }
            continue;
        }
        let Some(pos) = body_buf.windows(2).position(|w| w == b"\r\n") else {
            break;
        };
        let line = std::str::from_utf8(&body_buf[..pos])?;
        let hex = line.split(';').next().unwrap_or("").trim();
        let size = usize::from_str_radix(hex, 16)
            .map_err(|e| format!("SSE chunked: bad chunk size {hex:?}: {e}"))?;
        body_buf.drain(..pos + 2);
        if size == 0 {
            *chunk_eof = true;
            break;
        }
        *chunk_remaining = size;
    }
    Ok(())
}

fn complete_sse_prefix_len(decoded: &[u8]) -> usize {
    let lf = decoded
        .windows(2)
        .rposition(|w| w == b"\n\n")
        .map_or(0, |i| i + 2);
    let crlf = decoded
        .windows(4)
        .rposition(|w| w == b"\r\n\r\n")
        .map_or(0, |i| i + 4);
    lf.max(crlf)
}

/// Every surface a client reads for `run` (its SSE stream, getRun, its inputs, its timeline) holds no piece of
/// `task`'s held answer.
async fn no_client_surface_leaks(host: &Host, run: &str, tasks: &[&str], when: &str) -> R {
    let sse = client_sse(host, run).await?;
    let (status, got) = exchange(host, "GET", &format!("/v1/runs/{run}"), None).await?;
    assert_eq!(status, 200, "{got}");
    let (status, inputs) = exchange(host, "GET", &format!("/v1/runs/{run}/inputs"), None).await?;
    assert_eq!(status, 200, "{inputs}");
    let timeline = json!(timeline(host, run, None).await?).to_string();
    for task in tasks {
        for (surface, text) in [
            ("SSE", sse.clone()),
            ("getRun", got.to_string()),
            ("inputs", inputs.to_string()),
            ("timeline", timeline.clone()),
        ] {
            if let Some(piece) = leak(task, &text) {
                let at = text.find(&piece).unwrap_or(0);
                let line_start = text[..at].rfind('\n').map_or(0, |i| i + 1);
                let line: String = text[line_start..].chars().take(400).collect();
                return Err(format!("{task} {when}: {surface} carries {piece}: {line}").into());
            }
        }
    }
    Ok(())
}

#[tokio::test]
async fn test_011_05_s2bp_fix1_a_no_client_readable_surface_carries_a_held_answer() -> R {
    // M4-T11 S2-b' fix 1 (review A probe reviewer_a_sse_and_gap_surface_probes, probe-sse.txt): an oversized hidden
    // completion's adapter.diagnostic (its first 4 KiB, AC-027-03) and an unregistered frame's adapter.unknown_event
    // (the whole frame, AC-027-02) carried the held answer over SSE. No event a client reads (SSE, getRun, inputs,
    // timeline) carries any byte of a held, hidden or blocked answer: raw frame bytes stay in the store's event and the
    // raw audit (the attempt's raw logs), never in what a client is sent. The oversized frame's diagnosis keeps its
    // length, prefix digest and first 4 KiB in the store (AC-027-03 unchanged). (f): an answer published whole (here
    // one larger than a public event, segmented) has no gap on its block; one never completed has its one gap.
    let tasks = ["S2BP-FXA-SHOW", "S2BP-FXA-HUGE", "S2BP-FXA-UNKNOWN"];
    let world = world_174(&tasks)?;
    let hidden = json!({"moderated": true, "display": {"mode": "hide", "version": 1,
        "replacement": {"kind": "wellbeingPromptHelpline"}}});
    write_turn(&world, tasks[0], End::Completed, &Value::Null)?;
    let show_file = world.bin().join(format!("codex.d/{}.jsonl", tasks[0]));
    let mut frames: Vec<Value> = std::fs::read_to_string(&show_file)?
        .lines()
        .map(serde_json::from_str)
        .collect::<Result<_, _>>()?;
    for f in &mut frames {
        if f["method"] == "item/completed" && f["params"]["item"]["phase"] == "final_answer" {
            f["params"]["item"]["text"] = json!(chain_text(tasks[0]).repeat(400));
        }
    }
    std::fs::write(
        &show_file,
        frames.iter().map(|f| format!("{f}\n")).collect::<String>(),
    )?;
    write_turn(&world, tasks[1], End::Huge, &hidden)?;
    write_turn(&world, tasks[2], End::Completed, &hidden)?;
    let unknown_file = world.bin().join(format!("codex.d/{}.jsonl", tasks[2]));
    let mut frames: Vec<Value> = std::fs::read_to_string(&unknown_file)?
        .lines()
        .map(serde_json::from_str)
        .collect::<Result<_, _>>()?;
    let end = frames
        .iter()
        .position(|f| f["method"] == "turn/completed")
        .ok_or("no turn end")?;
    let thread = frames[end]["params"]["threadId"].clone();
    frames.insert(
        end,
        json!({"method": "future/summary", "params": {"threadId": thread, "items": [{"type": "agentMessage",
            "id": "msg_fx1_unknown", "text": chain_text(tasks[2])}]}}),
    );
    std::fs::write(
        &unknown_file,
        frames.iter().map(|f| format!("{f}\n")).collect::<String>(),
    )?;
    let host = start_when_free(world.config()).await?;
    let project = world.project();
    let outcome = async {
        let run = started(&host, &project, "s2bp-fix1-surfaces").await?;
        let roles: Vec<String> = tasks.iter().map(|t| role(t)).collect();
        let pairs: Vec<(&str, &str)> = tasks.iter().zip(&roles).map(|(t, r)| (*t, r.as_str())).collect();
        ready(&project, &run, &pairs)?;
        for task in tasks {
            let attempt = format!("{task}/attempt-1");
            until(
                &project,
                &format!(
                    "SELECT count(*) FROM attempts WHERE attempt_id='{attempt}' AND \
                     state NOT IN ('PREPARED','STARTING','RUNNING')"
                ),
                "1",
                Duration::from_secs(90),
            )
            .await
            .map_err(|e| format!("{attempt}: {e}; {}", seen(&project, &attempt)))?;
        }
        // The raw bytes are kept where AC-027-02/03 keep them: in the store's events.
        let head = query(
            &project,
            &format!(
                "SELECT length(json_extract(payload_json,'$.head')) FROM events WHERE kind='adapter.diagnostic' AND \
                 json_extract(payload_json,'$.attempt_id')='{}/attempt-1' AND \
                 json_extract(payload_json,'$.reason')='PROTOCOL_FRAME_TOO_LARGE'",
                tasks[1]
            ),
        )?;
        assert_eq!(head, "4096", "the oversized frame's diagnosis keeps its head in the store");
        let frame = query(
            &project,
            &format!(
                "SELECT count(*) FROM events WHERE kind='adapter.unknown_event' AND \
                 json_extract(payload_json,'$.attempt_id')='{}/attempt-1' AND \
                 json_extract(payload_json,'$.frame.method')='future/summary'",
                tasks[2]
            ),
        )?;
        assert_eq!(frame, "1", "the unregistered frame is kept in the store");
        no_client_surface_leaks(&host, &run, &tasks[1..], "after the attempts ended").await?;
        // The SSE events still say what was diagnosed (length, digests), without the bytes.
        let sse = client_sse(&host, &run).await?;
        assert!(sse.contains("PROTOCOL_FRAME_TOO_LARGE") && sse.contains("prefix_sha256"), "diagnosis kept");
        assert!(sse.contains("future/summary") && sse.contains("frame_sha256"), "unknown event kept");
        // (f) A block published whole reads complete: no gap on it; the oversized one has its one withheld gap.
        let show = format!("{}/attempt-1", tasks[0]);
        let rows = public_rows(&project, &show)?;
        let whole: Vec<&Value> = rows
            .iter()
            .filter(|r| r["kind"] == "public.message" && r["payload"]["complete"] == true
                && r["payload"]["block_id"].as_str().is_some_and(|b| b.contains("/message/msg_")))
            .collect();
        let answer: Vec<&&Value> = whole
            .iter()
            .filter(|r| {
                of(&rows, "public.diagnostic", "final_answer_withheld")
                    .iter()
                    .any(|g| g["payload"]["block_id"] == r["payload"]["block_id"])
            })
            .collect();
        assert_eq!(answer.len(), 1, "{show}: {}", serde_json::to_string(&rows)?);
        registered_on(&rows, answer[0], &show)?;
        let of_it: Vec<Value> = rows
            .iter()
            .filter(|r| r["kind"] == "public.message" && r["payload"]["block_id"] == answer[0]["payload"]["block_id"])
            .cloned()
            .collect();
        let published = object_bytes(&project, &of_it)?;
        assert!(published == chain_text(tasks[0]).repeat(400), "published whole, once: {} bytes", published.len());
        // And no other public block of the attempt holds a copy of it (T04GB1-R-251).
        let copies = object_bytes(&project, &rows)?.matches(&chain_text(tasks[0])).count();
        assert_eq!(copies, 400, "in the whole attempt");
        let huge = format!("{}/attempt-1", tasks[1]);
        withheld(&public_rows(&project, &huge)?, &huge)?;
        R::Ok(())
    }
    .await;
    host.shutdown().await;
    world.stop_fakes()?;
    outcome
}

#[tokio::test]
async fn test_011_05_s2bp_fix1_b_a_hidden_answer_is_never_the_input_answer() -> R {
    // M4-T11 S2-b' fix 1 (review A probe reviewer_a_commander_hidden_answer_is_not_input_answer, probe-ask-sse.txt):
    // the Commander's codex answer to an ASK was hidden (display hide), its public block had only the notice, yet
    // input.applied.answer carried the hidden text (the adapter's final text). The answer of an input is what the
    // display decision lets be published: here the notice; no client surface carries the text.
    let world = world_174(&[])?;
    let d = world.bin().join("codex.d");
    let hidden = json!({"moderated": true, "display": {"mode": "hide", "version": 1,
        "replacement": {"kind": "wellbeingPromptHelpline"}}});
    let mut frames: Vec<Value> = turn(&d, "S2BP-FXB-ASK", End::Completed, &hidden)?
        .lines()
        .map(serde_json::from_str)
        .collect::<Result<_, _>>()?;
    // A conversation-only turn: no tool item for a read-only Commander to claim.
    frames.retain(|f| {
        !(matches!(
            f["method"].as_str(),
            Some("item/started" | "item/completed")
        ) && f["params"]["item"]["type"] == "commandExecution")
    });
    std::fs::write(
        d.join("frames.jsonl"),
        frames.iter().map(|f| format!("{f}\n")).collect::<String>(),
    )?;
    // The Commander's ASK resumes its thread: this fake answers the resume with the same turn.
    let script = std::fs::read_to_string(world.bin().join("codex"))?;
    let body = script
        .strip_prefix("#!/bin/bash\n")
        .and_then(|b| b.strip_suffix('\n'))
        .ok_or("the codex script")?;
    let default = "*) frames=\"$d/frames.jsonl\"; opt=;;";
    assert_eq!(body.matches(default).count(), 1, "{body}");
    world.script(
        "codex",
        &body.replace(
            default,
            "*) frames=\"$d/frames.jsonl\"; opt=--resume-as-start;;",
        ),
    )?;
    let host = start_when_free(world.config()).await?;
    let project = world.project();
    let outcome = async {
        let run = started(&host, &project, "s2bp-fix1-ask").await?;
        ready(&project, &run, &[])?;
        until(
            &project,
            &format!(
                "SELECT count(*) FROM role_bindings WHERE run_id='{run}' AND role='commander' AND session_id IS NOT NULL"
            ),
            "1",
            Duration::from_secs(60),
        )
        .await?;
        let revision = query(&project, &format!("SELECT revision FROM runs WHERE run_id='{run}'"))?
            .parse::<i64>()?;
        let (status, answer) = common::fresh(json!(revision), |revision| {
            let host = &host;
            let body = json!({"schema_version": "1.0", "command_id": "fx1-ask", "idempotency_key": "fx1-ask",
                "expected_revision": revision, "kind": "SendInput", "run_id": run,
                "payload": {"input_kind": "ASK", "target_role": "commander",
                    "text": "Please answer this synthetic test question."}});
            async move { exchange(host, "POST", "/v1/commands", Some(&body)).await }
        })
        .await?;
        assert_eq!(status, 202, "{answer}");
        until(
            &project,
            "SELECT count(*)>0 FROM events WHERE kind IN ('input.applied','input.rejected')",
            "1",
            Duration::from_secs(90),
        )
        .await?;
        let applied = query(
            &project,
            "SELECT coalesce(json_extract(payload_json,'$.answer'),'') FROM events WHERE kind='input.applied'",
        )?;
        assert_eq!(leak("S2BP-FXB-ASK", &applied), None, "input.applied.answer: {applied}");
        assert!(applied.starts_with("回答已被替换"), "the notice is the answer: {applied}");
        no_client_surface_leaks(&host, &run, &["S2BP-FXB-ASK"], "after the answer").await?;
        R::Ok(())
    }
    .await;
    host.shutdown().await;
    world.stop_fakes()?;
    outcome
}

/// The turn of `task` cut after the held answer's first frame and `cut - 1` deltas (`cut` 1 to 4), the first frame's
/// phase removed (1), null (2), outside the enum (3) or final_answer (4), its seed the held text; then `ending`: EOF,
/// a kill, the turn's end, or a hold the test cancels during.
fn cut_turn(d: &Path, task: &str, ending: &str, cut: usize) -> R {
    let frames: Vec<Value> = turn(d, task, End::Completed, &Value::Null)?
        .lines()
        .map(serde_json::from_str)
        .collect::<Result<_, _>>()?;
    let first = frames
        .iter()
        .position(|f| {
            f["method"] == "item/started" && f["params"]["item"]["phase"] == "final_answer"
        })
        .ok_or("no final answer")?;
    let mut prefix = frames[..first + cut].to_vec();
    prefix[first]["params"]["item"]["text"] = json!(chain_text(task));
    match cut {
        1 => {
            prefix[first]["params"]["item"]
                .as_object_mut()
                .ok_or("item")?
                .remove("phase");
        }
        2 => prefix[first]["params"]["item"]["phase"] = Value::Null,
        3 => prefix[first]["params"]["item"]["phase"] = json!("future-phase"),
        _ => {}
    }
    match ending {
        "EOF" => {}
        "KILL" => prefix.push(json!({"hoh_kill": true})),
        "TURN" => prefix.extend(
            frames
                .iter()
                .filter(|f| f["method"] == "turn/completed")
                .cloned(),
        ),
        _ => prefix
            .push(json!({"hoh_hold": d.join(format!("release-{task}")).display().to_string()})),
    }
    std::fs::write(
        d.join(format!("{task}.jsonl")),
        prefix.iter().map(|f| format!("{f}\n")).collect::<String>(),
    )?;
    std::fs::write(
        d.join(format!("{task}.opt")),
        if ending == "EOF" {
            "--exit-when-done"
        } else {
            ""
        },
    )?;
    Ok(())
}

#[test]
fn test_011_05_s2bp_fix1_d_every_held_frame_ending_leaves_one_withheld_gap_through_product_runner()
-> R {
    // M4-T11 S2-b' fix 1 (review A probe reviewer_a_product_ends_at_each_held_frame): EOF, a kill, the turn's end and
    // a cancel after the held answer's first frame and after each held delta (each phase class of section 3.2):
    // nothing of the answer on any surface a client reads, no public segment of it, its block registered and given
    // its one withheld gap when the attempt ended, never complete. The probe's cancel run started four reviewer
    // attempts at once and waited for the third's registration, but only two reader slots exist
    // (hoh_core::decision READER_SLOTS = 2): the third never started. Here a cancel run has two attempts.
    // The twelve other endings are of one run, whose readers then have twelve registrations before them (INTSPD2-R-100).
    // The three runs, a host, a project and a thread each, go at the same time.
    let mut runs: Vec<Vec<(String, &str, usize)>> = Vec::new();
    runs.push(
        ["EOF", "KILL", "TURN"]
            .iter()
            .flat_map(|e| (1..=4).map(move |cut| (format!("S2BP-FXD-{e}-{cut}"), *e, cut)))
            .collect(),
    );
    runs.push(
        (1..=2)
            .map(|cut| (format!("S2BP-FXD-CANCEL-{cut}"), "CANCEL", cut))
            .collect(),
    );
    runs.push(
        (3..=4)
            .map(|cut| (format!("S2BP-FXD-CANCEL-{cut}"), "CANCEL", cut))
            .collect(),
    );
    let ran: Vec<Result<(), String>> = std::thread::scope(|scope| {
        let running: Vec<_> = runs
            .iter()
            .enumerate()
            .map(|(n, cases)| {
                // Its name is what a panic says of it.
                let name = format!("held frame endings, run {n}");
                std::thread::Builder::new()
                    .name(name.clone())
                    .spawn_scoped(scope, move || {
                        tokio::runtime::Builder::new_current_thread()
                            .enable_all()
                            .build()
                            .map_err(|e| format!("{name}: {e}"))?
                            .block_on(held_frame_endings(n, cases))
                            .map_err(|e| format!("{name}: {e}"))
                    })
                    .expect("a thread")
            })
            .collect();
        running
            .into_iter()
            .map(|run| {
                run.join()
                    .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
            })
            .collect()
    });
    assert_eq!(ran.len(), 3);
    ran.into_iter().collect::<Result<(), _>>()?;
    Ok(())
}

/// The run `n` of the test above: its `cases` (task, ending, cut) in a world of their own.
async fn held_frame_endings(n: usize, cases: &[(String, &str, usize)]) -> R {
    let tasks: Vec<&str> = cases.iter().map(|(t, _, _)| t.as_str()).collect();
    let cancelling = cases.iter().any(|(_, e, _)| *e == "CANCEL");
    let world = world_174(&tasks)?;
    let d = world.bin().join("codex.d");
    for (task, ending, cut) in cases {
        cut_turn(&d, task, ending, *cut)?;
    }
    let host = start_when_free(world.config()).await?;
    let project = world.project();
    let outcome = async {
        let run = started(&host, &project, &format!("s2bp-fix1-ends-{n}")).await?;
        let roles: Vec<String> = tasks.iter().map(|t| role(t)).collect();
        let pairs: Vec<(&str, &str)> = tasks.iter().zip(&roles).map(|(t, r)| (*t, r.as_str())).collect();
        ready(&project, &run, &pairs)?;
        if cancelling {
            for task in &tasks {
                let attempt = format!("{task}/attempt-1");
                until(
                    &project,
                    &format!(
                        "SELECT count(*) FROM events WHERE kind='public.diagnostic' AND \
                         json_extract(payload_json,'$.attempt_id')='{attempt}' AND \
                         json_extract(payload_json,'$.activity')='final_answer_withheld'"
                    ),
                    "1",
                    Duration::from_secs(60),
                )
                .await
                .map_err(|e| format!("{attempt} registered: {e}; {}", seen(&project, &attempt)))?;
            }
            let revision = query(&project, &format!("SELECT revision FROM runs WHERE run_id='{run}'"))?
                .parse::<i64>()?;
            let (status, body) = common::fresh(json!(revision), |revision| {
                let host = &host;
                let body = json!({"schema_version": "1.0", "command_id": format!("fx1-stop-{n}"),
                    "idempotency_key": format!("fx1-stop-{n}"), "expected_revision": revision,
                    "kind": "CancelRun", "run_id": run, "payload": {"reason": "cancel at a held frame"}});
                async move { exchange(host, "POST", "/v1/commands", Some(&body)).await }
            })
            .await?;
            assert_eq!(status, 202, "{body}");
        }
        for task in &tasks {
            let attempt = format!("{task}/attempt-1");
            until(
                &project,
                &format!(
                    "SELECT count(*) FROM attempts WHERE attempt_id='{attempt}' AND \
                     state NOT IN ('PREPARED','STARTING','RUNNING')"
                ),
                "1",
                Duration::from_secs(90),
            )
            .await
            .map_err(|e| format!("{attempt}: {e}; {}", seen(&project, &attempt)))?;
            let rows = nothing_leaks(&host, &project, &run, &attempt, "after its end").await?;
            withheld(&rows, &attempt)?;
            assert_eq!(
                query(&project, &format!("SELECT count(*) FROM public_segments WHERE attempt_id='{attempt}'"))?,
                "0",
                "{attempt}"
            );
        }
        no_client_surface_leaks(&host, &run, &tasks, "after every end").await?;
        R::Ok(())
    }
    .await;
    for task in &tasks {
        let _ = std::fs::write(d.join(format!("release-{task}")), "");
    }
    host.shutdown().await;
    world.stop_fakes()?;
    outcome
}

#[tokio::test]
async fn test_011_05_s2bp_fix1_c_a_cancel_while_the_registration_waits_for_storage_keeps_its_gap()
-> R {
    // M4-T11 S2-b' fix 1 (review A probe reviewer_a_cancel_with_registration_waiting_for_storage): with public storage
    // busy when the held answer's first frame comes, its registration waits in the drain; a cancel aborts the drain.
    // The held block's own registration and gap (its identity: attempt, native item id, phase) must survive in the
    // cancel's own transaction, not only the attempt's interrupted gap (CR-054 section 3.6). The probe waited for an
    // adapter.item of the answer before cancelling, but the runner writes adapter events at the attempt's end, so it
    // never cancelled (its failure, "adapter.item ... 0, not 1", was that wait); here the wait is for the drain to hit
    // the injected DB_BUSY after the answer's first frame.
    use std::sync::{Arc, atomic::Ordering};
    let task = "S2BP-FXC-BUSY";
    let world = world_174(&[task])?;
    write_turn(&world, task, End::Held, &Value::Null)?;
    let path = world.bin().join(format!("codex.d/{task}.jsonl"));
    let mut frames: Vec<Value> = std::fs::read_to_string(&path)?
        .lines()
        .map(serde_json::from_str)
        .collect::<Result<_, _>>()?;
    let first = frames
        .iter()
        .position(|f| {
            f["method"] == "item/started" && f["params"]["item"]["phase"] == "final_answer"
        })
        .ok_or("no final answer")?;
    let release = world.bin().join("codex.d/release-fx1-first");
    frames.insert(first, json!({"hoh_hold": release.display().to_string()}));
    std::fs::write(
        &path,
        frames.iter().map(|f| format!("{f}\n")).collect::<String>(),
    )?;
    let faults = Arc::new(PublicBusy::default());
    let mut config = world.config();
    config.store.faults = faults.clone();
    let host = start_when_free(config).await?;
    let project = world.project();
    let attempt = format!("{task}/attempt-1");
    let outcome = async {
        let run = started(&host, &project, "s2bp-fix1-busy").await?;
        ready(&project, &run, &[(task, &role(task))])?;
        until(
            &project,
            &format!(
                "SELECT count(*)>0 FROM events WHERE kind='public.tool_completed' AND \
                 json_extract(payload_json,'$.attempt_id')='{attempt}'"
            ),
            "1",
            Duration::from_secs(60),
        )
        .await?;
        tokio::time::sleep(Duration::from_millis(300)).await;
        faults.busy.store(true, Ordering::SeqCst);
        let seen_before = faults.seen.load(Ordering::SeqCst);
        std::fs::write(&release, "")?;
        let deadline = Instant::now() + Duration::from_secs(20);
        while faults.seen.load(Ordering::SeqCst) <= seen_before + 2 {
            if Instant::now() > deadline {
                return Err("the drain never met the injected DB_BUSY".into());
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(
            query(
                &project,
                &format!(
                    "SELECT count(*) FROM events WHERE json_extract(payload_json,'$.attempt_id')='{attempt}' AND \
                     json_extract(payload_json,'$.activity')='final_answer_withheld'"
                )
            )?,
            "0",
            "the registration is still waiting for storage"
        );
        let revision = query(&project, &format!("SELECT revision FROM runs WHERE run_id='{run}'"))?
            .parse::<i64>()?;
        let (status, body) = common::fresh(json!(revision), |revision| {
            let host = &host;
            let body = json!({"schema_version": "1.0", "command_id": "fx1-busy-stop", "idempotency_key": "fx1-busy-stop",
                "expected_revision": revision, "kind": "CancelRun", "run_id": run,
                "payload": {"reason": "cancel while the registration waits for storage"}});
            async move { exchange(host, "POST", "/v1/commands", Some(&body)).await }
        })
        .await?;
        assert_eq!(status, 202, "{body}");
        until(
            &project,
            &format!("SELECT count(*) FROM attempts WHERE attempt_id='{attempt}' AND state='CANCELLED'"),
            "1",
            Duration::from_secs(30),
        )
        .await
        .map_err(|e| format!("{e}; {}", seen(&project, &attempt)))?;
        let rows = nothing_leaks(&host, &project, &run, &attempt, "after the cancel").await?;
        withheld(&rows, &attempt)?;
        let registered = of(&rows, "public.diagnostic", "final_answer_withheld");
        let native = registered[0]["payload"]["native_item_id"].as_str().unwrap_or_default();
        assert!(
            native.contains("/final_answer/") && native.contains("msg_"),
            "the registration names the message and its phase: {native}"
        );
        R::Ok(())
    }
    .await;
    faults.busy.store(false, Ordering::SeqCst);
    let _ = std::fs::write(world.bin().join(format!("codex.d/release-{task}")), "");
    let _ = std::fs::write(&release, "");
    host.shutdown().await;
    world.stop_fakes()?;
    outcome
}

#[tokio::test]
async fn test_011_05_s2bp_fix2_reuse_a_final_answer_reusing_the_commentarys_id_reaches_no_client_surface()
-> R {
    // DC-S2BP-REUSE (S2BP-R-300, review A3's product probe S2BP-RVA3-REUSE): the recorded 0.174.0 turn whose final
    // answer (hidden by its display decision) reuses the item id of the commentary completed before it. Through the
    // product runner (coalescing), the host's drain, the writer and Persistence: no byte of the hidden answer in the
    // run's SSE stream, its public events, their objects, getRun, its inputs or its timeline; the commentary stays as
    // it was published, and the reuse is diagnosed (ID_REUSED). Before the fix the answer's deltas streamed under the
    // completed commentary's class.
    let task = "S2BP-FX2-REUSE";
    let world = world_174(&[task])?;
    let hidden = json!({"moderated": true, "display": {"mode": "hide", "version": 1,
        "replacement": {"kind": "wellbeingPromptHelpline"}}});
    write_turn(&world, task, End::Completed, &hidden)?;
    let path = world.bin().join(format!("codex.d/{task}.jsonl"));
    let mut frames: Vec<Value> = std::fs::read_to_string(&path)?
        .lines()
        .map(serde_json::from_str)
        .collect::<Result<_, _>>()?;
    let commentary = frames
        .iter()
        .find(|f| {
            f["method"] == "item/completed"
                && f["params"]["item"]["type"] == "agentMessage"
                && f["params"]["item"]["phase"] == "commentary"
        })
        .map(|f| f["params"]["item"]["id"].clone())
        .ok_or("no commentary")?;
    let answer = frames
        .iter()
        .find(|f| f["method"] == "item/started" && f["params"]["item"]["phase"] == "final_answer")
        .map(|f| f["params"]["item"]["id"].clone())
        .ok_or("no final answer")?;
    assert_ne!(commentary, answer);
    for f in &mut frames {
        if f["params"]["item"]["id"] == answer {
            f["params"]["item"]["id"] = commentary.clone();
        }
        if f["params"]["itemId"] == answer {
            f["params"]["itemId"] = commentary.clone();
        }
    }
    std::fs::write(
        &path,
        frames.iter().map(|f| format!("{f}\n")).collect::<String>(),
    )?;
    let host = start_when_free(world.config()).await?;
    let project = world.project();
    let attempt = format!("{task}/attempt-1");
    let outcome = async {
        let run = started(&host, &project, "s2bp-fix2-reuse").await?;
        ready(&project, &run, &[(task, &role(task))])?;
        until(
            &project,
            &format!(
                "SELECT count(*) FROM attempts WHERE attempt_id='{attempt}' AND \
                 state NOT IN ('PREPARED','STARTING','RUNNING')"
            ),
            "1",
            Duration::from_secs(90),
        )
        .await
        .map_err(|e| format!("{attempt}: {e}; {}", seen(&project, &attempt)))?;
        let rows = nothing_leaks(&host, &project, &run, &attempt, "after its end").await?;
        no_client_surface_leaks(&host, &run, &[task], "after its end").await?;
        let raw = serde_json::to_string(&rows)?;
        assert!(
            !of(&rows, "public.diagnostic", "final_answer_item_id_reused").is_empty(),
            "the reuse is diagnosed: {raw}"
        );
        assert!(
            rows.iter().any(|r| r["kind"] == "public.message"
                && r["payload"]["complete"] == true
                && r["payload"]["text"].as_str().is_some_and(|t| !t.is_empty())),
            "the commentary stays published: {raw}"
        );
        R::Ok(())
    }
    .await;
    host.shutdown().await;
    world.stop_fakes()?;
    outcome
}

/// The product's executor whose turn of `target` (an attempt id) loses its end when `lose` is notified: the runner then
/// settles that attempt as one whose executor lost its process (`executor_lost`). Every other call goes to the product's.
#[derive(Debug)]
struct Losing {
    inner: std::sync::Arc<dyn hoh_app::host::Executor>,
    target: String,
    lose: std::sync::Arc<tokio::sync::Notify>,
}

impl hoh_app::host::Executor for Losing {
    fn registry(&self) -> Option<std::sync::Arc<hoh_app::host::agents::Registry>> {
        self.inner.registry()
    }
    fn check_gate(&self) -> Option<PathBuf> {
        self.inner.check_gate()
    }
    fn deliver(
        &self,
        work: &hoh_app::host::Work,
    ) -> tokio::sync::oneshot::Receiver<Result<(), String>> {
        self.inner.deliver(work)
    }
    fn start(
        &self,
        work: &hoh_app::host::Work,
    ) -> Result<hoh_app::host::Started, hoh_app::host::Refusal> {
        let mut started = self.inner.start(work)?;
        if work.attempt_id == self.target {
            let (end, ended) = tokio::sync::oneshot::channel();
            let inner = std::mem::replace(&mut started.ended, ended);
            let lose = self.lose.clone();
            tokio::spawn(async move {
                tokio::select! {
                    outcome = inner => {
                        if let Ok(outcome) = outcome {
                            let _ = end.send(outcome);
                        }
                    }
                    () = lose.notified() => drop(end),
                }
            });
        }
        Ok(started)
    }
    fn open_session(
        &self,
        start: &hoh_core::persistence::SessionStart,
    ) -> tokio::sync::oneshot::Receiver<Result<(), String>> {
        self.inner.open_session(start)
    }
    fn steer(
        &self,
        work: &hoh_app::host::Work,
        input: &hoh_core::persistence::InputRow,
    ) -> tokio::sync::oneshot::Receiver<hoh_agents::codex::SteerReceipt> {
        self.inner.steer(work, input)
    }
    fn cancel(&self, work: &hoh_app::host::Work) -> bool {
        self.inner.cancel(work)
    }
    fn release_public_stream(&self, work: &hoh_app::host::Work) {
        self.inner.release_public_stream(work)
    }
    fn local_backpressure(&self, work: &hoh_app::host::Work) -> (Duration, bool) {
        self.inner.local_backpressure(work)
    }
    fn output_bytes(&self, work: &hoh_app::host::Work) -> Option<u64> {
        self.inner.output_bytes(work)
    }
    fn stop(&self) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send + '_>> {
        self.inner.stop()
    }
}

#[tokio::test]
async fn test_011_05_s2bp_fix2_r303_an_executor_lost_with_a_registration_queued_keeps_its_gap() -> R
{
    // S2BP-R-303 (review A3): with public storage busy when the held answer's first frame comes, its registration
    // waits in the drain; then the executor loses the turn (its end never comes). The runner settles the attempt as
    // executor_lost; the drain must be finished or dropped first, its waiting registration handed over, so the attempt's
    // end writes the registration and the block's one withheld gap (CR-054 section 3.6), as a cancel does (fix 1 c).
    // Before the fix the attempt ended first and the registration was handed over after it: never written, no gap.
    use std::sync::{Arc, atomic::Ordering};
    let task = "S2BP-FX2-LOST";
    let world = world_174(&[task])?;
    write_turn(&world, task, End::Held, &Value::Null)?;
    let path = world.bin().join(format!("codex.d/{task}.jsonl"));
    let mut frames: Vec<Value> = std::fs::read_to_string(&path)?
        .lines()
        .map(serde_json::from_str)
        .collect::<Result<_, _>>()?;
    let first = frames
        .iter()
        .position(|f| {
            f["method"] == "item/started" && f["params"]["item"]["phase"] == "final_answer"
        })
        .ok_or("no final answer")?;
    let release = world.bin().join("codex.d/release-fx2-first");
    frames.insert(first, json!({"hoh_hold": release.display().to_string()}));
    std::fs::write(
        &path,
        frames.iter().map(|f| format!("{f}\n")).collect::<String>(),
    )?;
    let faults = Arc::new(PublicBusy::default());
    let lose = Arc::new(tokio::sync::Notify::new());
    let attempt = format!("{task}/attempt-1");
    let mut config = world.config();
    config.store.faults = faults.clone();
    let runner = config.runner.as_mut().ok_or("a runner")?;
    runner.executor = Arc::new(Losing {
        inner: runner.executor.clone(),
        target: attempt.clone(),
        lose: lose.clone(),
    });
    let host = start_when_free(config).await?;
    let project = world.project();
    let outcome = async {
        let run = started(&host, &project, "s2bp-fix2-lost").await?;
        ready(&project, &run, &[(task, &role(task))])?;
        until(
            &project,
            &format!(
                "SELECT count(*)>0 FROM events WHERE kind='public.tool_completed' AND \
                 json_extract(payload_json,'$.attempt_id')='{attempt}'"
            ),
            "1",
            Duration::from_secs(60),
        )
        .await?;
        tokio::time::sleep(Duration::from_millis(300)).await;
        faults.busy.store(true, Ordering::SeqCst);
        let seen_before = faults.seen.load(Ordering::SeqCst);
        std::fs::write(&release, "")?;
        let deadline = Instant::now() + Duration::from_secs(20);
        while faults.seen.load(Ordering::SeqCst) <= seen_before + 2 {
            if Instant::now() > deadline {
                return Err("the drain never met the injected DB_BUSY".into());
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(
            query(
                &project,
                &format!(
                    "SELECT count(*) FROM events WHERE json_extract(payload_json,'$.attempt_id')='{attempt}' AND \
                     json_extract(payload_json,'$.activity')='final_answer_withheld'"
                )
            )?,
            "0",
            "the registration is still waiting for storage"
        );
        lose.notify_one();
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
        .map_err(|e| format!("{e}; {}", seen(&project, &attempt)))?;
        let rows = nothing_leaks(&host, &project, &run, &attempt, "after the executor lost it").await?;
        withheld(&rows, &attempt)?;
        R::Ok(())
    }
    .await;
    faults.busy.store(false, Ordering::SeqCst);
    let _ = std::fs::write(world.bin().join(format!("codex.d/release-{task}")), "");
    let _ = std::fs::write(&release, "");
    host.shutdown().await;
    world.stop_fakes()?;
    outcome
}

#[tokio::test]
async fn test_011_05_s2bp_fix2_r302_an_exec_fallback_turn_on_0_174_0_answers_with_the_diagnosed_notice()
-> R {
    // S2BP-R-302 (CR-054 sections 1 and 4): 0.174.0's App Server cannot start the turn (initialize is "method not
    // found"), so the task's next attempt runs on exec through the product runner. 0.174.0's exec admission has not
    // proven display_decision_absent (its record says FAIL): exec prints a hidden or blocked answer verbatim, so the
    // turn's final text (input.applied.answer, supervision decision lines, verifiers' reports) is the unknown decision's
    // notice, diagnosed by one adapter.diagnostic final_text_withheld of the attempt; the agent still runs and its
    // attempt ends. Before the fix the exec turn's agent_message text was its final text, undiagnosed.
    let task = "S2BP-FX2-EXEC";
    let world = world_174(&[task])?;
    let d = world.bin().join("codex.d");
    std::fs::write(
        d.join(format!("{task}.jsonl")),
        format!(
            "{}\n",
            json!({"id": 0, "error": {"code": -32601, "message": "Method not found"}})
        ),
    )?;
    std::fs::write(d.join(format!("{task}.opt")), "")?;
    let host = start_when_free(world.config()).await?;
    let project = world.project();
    let second = format!("{task}/attempt-2");
    let outcome = async {
        let run = started(&host, &project, "s2bp-fix2-exec").await?;
        ready(&project, &run, &[(task, &role(task))])?;
        until(
            &project,
            &format!(
                "SELECT count(*) FROM attempts WHERE attempt_id='{second}' AND \
                 state NOT IN ('PREPARED','STARTING','RUNNING')"
            ),
            "1",
            Duration::from_secs(90),
        )
        .await
        .map_err(|e| format!("{second}: {e}; {}", seen(&project, &second)))?;
        let calls = std::fs::read_to_string(d.join("calls"))?;
        assert!(
            calls
                .lines()
                .any(|l| l.contains(&format!("/{second} exec")) && !l.contains("--help")),
            "the second attempt ran on exec: {calls}"
        );
        let diagnosed = query(
            &project,
            &format!(
                "SELECT count(*) FROM events WHERE kind='adapter.diagnostic' AND \
                 json_extract(payload_json,'$.attempt_id')='{second}' AND \
                 json_extract(payload_json,'$.reason')='final_text_withheld'"
            ),
        )?;
        assert_eq!(
            diagnosed,
            "1",
            "the exec turn's final text is the diagnosed notice: {}",
            seen(&project, &second)
        );
        // Section 4: the agent ran to its end, and its exec public channel is unsupported: no block of it is public,
        // and the diagnostic says for which version and transport and why.
        assert_eq!(
            query(&project, &ended(&second))?,
            "SETTLED/",
            "{}",
            seen(&project, &second)
        );
        // The manifest of this project says the suite set this test works out by itself (T04GB1-R-252).
        let set = admission::suite_set(None);
        let manifest: Value =
            serde_json::from_slice(&std::fs::read(project.join(".hoh/compat-manifest.json"))?)?;
        assert_eq!(manifest["agents"]["codex"]["suite"]["fixture_set_sha256"], set.as_str());
        let want = admission::diagnosis(
            "codex codex-cli 0.174.0 / exec",
            "codex-exec-v1",
            (&world.bin().join("codex"), &set),
            "公开组 FAIL；FAIL: display_decision_absent；",
            "exec drops the final-answer display decision (show, hide with a replacement, block) this implementation \
             makes, so a hidden or blocked answer's text would be published (docs/adr/ADR-043.md decision 4; \
             display_decision_absent FAIL)",
        )?;
        let frames = [
            ("thread.started", 1),
            ("turn.started", 1),
            ("item.completed/error", 2),
            ("item.started/command_execution", 1),
            ("item.completed/command_execution", 1),
            ("item.completed/agent_message", 2),
            ("turn.completed", 1),
        ];
        admission::unsupported(&project, &second, &want, &frames)?;
        R::Ok(())
    }
    .await;
    host.shutdown().await;
    world.stop_fakes()?;
    outcome
}

fn chunked_wire(chunks: &[&[u8]]) -> Vec<u8> {
    let mut out =
        b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ntransfer-encoding: chunked\r\n\r\n"
            .to_vec();
    for c in chunks {
        out.extend_from_slice(format!("{:x}\r\n", c.len()).as_bytes());
        out.extend_from_slice(c);
        out.extend_from_slice(b"\r\n");
    }
    out.extend_from_slice(b"0\r\n\r\n");
    out
}

#[tokio::test]
async fn test_011_05_flake40_sse_reader_decodes_chunk_split_data_line() -> R {
    // FLAKE-40: a chunk boundary inside a `data: ` line must be decoded before callers split lines,
    // `: upto` must match on the decoded stream even if split across chunks, and a complete event
    // with invalid JSON must still fail strict JSON parsing.
    let wire = chunked_wire(&[
        b"id: 1\ndata: {\"kind\":\"adapter.item\",\"text\":\"split ",
        b"across chunk\"}\n\n: up",
        b"to 1\n\n",
    ]);
    let sse = read_sse_stream(&mut std::io::Cursor::new(wire)).await?;
    let events: Vec<Value> = sse
        .lines()
        .filter_map(|line| line.strip_prefix("data: "))
        .map(serde_json::from_str)
        .collect::<Result<_, _>>()?;
    assert_eq!(events.len(), 1);
    assert_eq!(events[0]["text"], "split across chunk");

    // A complete event that is not valid JSON must still be returned and fail parsing.
    let bad_wire = chunked_wire(&[b"id: 2\ndata: {not valid json}\n\n: upto 2\n\n"]);
    let bad_sse = read_sse_stream(&mut std::io::Cursor::new(bad_wire)).await?;
    let parsed: Result<Vec<Value>, _> = bad_sse
        .lines()
        .filter_map(|line| line.strip_prefix("data: "))
        .map(serde_json::from_str)
        .collect();
    assert!(
        parsed.is_err(),
        "complete invalid-JSON event must still fail"
    );
    Ok(())
}

#[tokio::test]
async fn test_011_05_flake40_sse_reader_drops_incomplete_trailing_event() -> R {
    // FLAKE-40: an SSE event ends at a blank line; an incomplete trailing event after the replay
    // mark without a blank line terminator must not be returned to callers.
    let wire = chunked_wire(&[
        b"id: 1\ndata: {\"seq\":1}\n\n: upto 1\n\nid: 2\ndata: {\"seq\":2,\"cut\":\"abc",
    ]);
    let sse = read_sse_stream(&mut std::io::Cursor::new(wire)).await?;
    let events: Vec<Value> = sse
        .lines()
        .filter_map(|line| line.strip_prefix("data: "))
        .map(serde_json::from_str)
        .collect::<Result<_, _>>()?;
    assert_eq!(events.len(), 1);
    assert_eq!(events[0]["seq"], 1);
    Ok(())
}

#[tokio::test]
async fn test_011_05_flake40_sse_reader_errors_on_final_chunk_before_replay_mark() -> R {
    // FLAKE40-R-100: a zero-size final chunk before a complete `: upto <digits>` replay mark must
    // fail rather than returning a truncated replay as success.
    let wire = chunked_wire(&[b"id: 1\ndata: {\"seq\":1}\n\n"]);
    let err = read_sse_stream(&mut std::io::Cursor::new(wire))
        .await
        .expect_err("final chunk before replay mark must fail");
    assert!(
        err.to_string().contains("replay mark"),
        "error should name the missing replay mark: {err}"
    );
    Ok(())
}

#[tokio::test]
async fn test_011_05_flake40_sse_reader_errors_on_eof_mid_event_before_replay_mark() -> R {
    // FLAKE40-R-100: EOF in the middle of an event before the replay mark must fail.
    let mut wire =
        b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ntransfer-encoding: chunked\r\n\r\n"
            .to_vec();
    let body = b"id: 1\ndata: {\"seq\":1}\n\nid: 2\ndata: {\"seq\":2,\"cut\":\"abc";
    wire.extend_from_slice(format!("{:x}\r\n", body.len()).as_bytes());
    wire.extend_from_slice(body);
    let err = read_sse_stream(&mut std::io::Cursor::new(wire))
        .await
        .expect_err("EOF mid-event before replay mark must fail");
    assert!(
        err.to_string().contains("replay mark"),
        "error should name the missing replay mark: {err}"
    );
    Ok(())
}

#[tokio::test]
async fn test_011_05_flake40_sse_reader_ignores_upto_inside_data_line() -> R {
    // FLAKE40-R-100: `: upto` inside a `data:` line is payload text, not a line-anchored replay
    // mark; ending after it without a real mark must fail.
    let wire = chunked_wire(&[b"id: 1\ndata: {\"text\":\": upto 9\"}\n\n"]);
    let err = read_sse_stream(&mut std::io::Cursor::new(wire))
        .await
        .expect_err("`: upto` inside a data line must not satisfy the replay mark");
    assert!(
        err.to_string().contains("replay mark"),
        "error should name the missing replay mark: {err}"
    );
    Ok(())
}

#[tokio::test]
async fn test_011_05_flake40_sse_reader_observes_split_replay_mark_and_all_events_without_eof() -> R
{
    // FLAKE40-R-101: with a live-open stream (no EOF, no final chunk), `: upto <digits>` split
    // across chunks and reads must be matched on decoded bytes and all complete events before it
    // must be returned.
    use tokio::io::AsyncWriteExt as _;
    let (mut writer, mut reader) = tokio::io::duplex(4096);
    let mut part1 =
        b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ntransfer-encoding: chunked\r\n\r\n"
            .to_vec();
    let c1 = b"id: 1\ndata: {\"seq\":1,\"text\":\"first\"}\n\n";
    let c2 = b"id: 2\ndata: {\"seq\":2,\"text\":\"second\"}\n\n: up";
    let c3 = b"to 2\n\n";
    for c in [c1.as_slice(), c2.as_slice()] {
        part1.extend_from_slice(format!("{:x}\r\n", c.len()).as_bytes());
        part1.extend_from_slice(c);
        part1.extend_from_slice(b"\r\n");
    }
    let mut part2 = Vec::new();
    part2.extend_from_slice(format!("{:x}\r\n", c3.len()).as_bytes());
    part2.extend_from_slice(c3);
    part2.extend_from_slice(b"\r\n");

    let feeder = tokio::spawn(async move {
        writer.write_all(&part1).await?;
        writer.flush().await?;
        tokio::time::sleep(Duration::from_millis(50)).await;
        writer.write_all(&part2).await?;
        writer.flush().await?;
        // Keep the writer alive until the reader returns so EOF is never observed.
        tokio::time::sleep(Duration::from_secs(60)).await;
        std::io::Result::Ok(())
    });

    let sse = read_sse_stream(&mut reader).await?;
    feeder.abort();
    let events: Vec<Value> = sse
        .lines()
        .filter_map(|line| line.strip_prefix("data: "))
        .map(serde_json::from_str)
        .collect::<Result<_, _>>()?;
    assert_eq!(
        events.len(),
        2,
        "all complete events must be returned: {sse}"
    );
    assert_eq!(events[0]["seq"], 1);
    assert_eq!(events[1]["seq"], 2);
    Ok(())
}
