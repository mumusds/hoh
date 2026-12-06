//! M4-T06 S4: end-to-end host + PTY proof of AC-014-04 (activity states, times, conflicting summary
//! as `analysis`, `process_alive` unknown, Commander `monitoring`, three context cases, `known_partial`
//! cost without total, and `role_epoch` rebind clearing old usage).
//!
//! 100% real producers (real Host, real adapters/normalizers, real `hoh attach` PTY); zero SQL
//! seeding, zero hand-written event payloads, zero `#[cfg(debug_assertions)]` guards.

#![forbid(clippy::disallowed_methods)]
#![forbid(unsafe_code)]

mod pty;
mod world;

use pty::{Pty, R, exit_within, signal};
use rustix::process::Signal;
use serde_json::{Value, json};
use std::time::{Duration, Instant};

const WAIT: Duration = Duration::from_secs(15);

fn start_run(
    runtime: &tokio::runtime::Runtime,
    host: &hoh_app::host::Host,
    key: &str,
) -> R<String> {
    let body = json!({
        "schema_version": "1.0",
        "command_id": format!("cmd-{key}"),
        "idempotency_key": key,
        "expected_revision": 0,
        "kind": "StartRun",
        "run_id": null,
        "payload": {"goal": key, "mode": "BUILD", "interactive": true}
    });
    let (status, accepted) =
        runtime.block_on(world::exchange(host, "POST", "/v1/commands", Some(&body)))?;
    assert_eq!(status, 202, "StartRun {key}: {accepted}");
    Ok(accepted["run_id"].as_str().ok_or("run_id")?.to_owned())
}

fn approve_spec(
    runtime: &tokio::runtime::Runtime,
    host: &hoh_app::host::Host,
    run: &str,
    key: &str,
    sha: &str,
) -> R {
    let (st, snap) = runtime.block_on(world::exchange(
        host,
        "GET",
        &format!("/v1/runs/{run}"),
        None,
    ))?;
    assert_eq!(st, 200, "getRun: {snap}");
    let body = json!({
        "schema_version": "1.0",
        "command_id": format!("cmd-{key}"),
        "idempotency_key": key,
        "expected_revision": snap["revision"],
        "kind": "ApproveSpec",
        "run_id": run,
        "payload": {"spec_sha256": sha, "decision": "APPROVE_ONLY"}
    });
    let (status, reply) =
        runtime.block_on(world::exchange(host, "POST", "/v1/commands", Some(&body)))?;
    assert_eq!(status, 202, "ApproveSpec {key}: {reply}");
    Ok(())
}

fn wait_run(
    runtime: &tokio::runtime::Runtime,
    host: &hoh_app::host::Host,
    run: &str,
    limit: Duration,
    mut ready: impl FnMut(&Value) -> bool,
) -> R<Value> {
    let end = Instant::now() + limit;
    let mut last = Value::Null;
    while Instant::now() < end {
        let (status, snap) = runtime.block_on(world::exchange(
            host,
            "GET",
            &format!("/v1/runs/{run}"),
            None,
        ))?;
        if status == 200 {
            if ready(&snap) {
                return Ok(snap);
            }
            last = snap;
        }
        std::thread::sleep(Duration::from_millis(120));
    }
    Err(format!("timed out waiting for run {run}: {last}").into())
}

fn binding<'a>(snap: &'a Value, role: &str) -> Option<&'a Value> {
    snap["projection"]["activity"]["bindings"]
        .as_array()?
        .iter()
        .find(|row| row["role"].as_str() == Some(role))
}

fn assert_no_total(cost: &Value) {
    let keys: Vec<&str> = cost
        .as_object()
        .map(|o| o.keys().map(String::as_str).collect())
        .unwrap_or_default();
    assert!(
        !keys.iter().any(|k| *k == "total" || k.contains("total")),
        "cost must not carry a total field: {cost}"
    );
}

fn focus_role(pty: &mut Pty, rows: u16, cols: u16, role: &str) -> R<String> {
    let want = format!("> {role}");
    let focused_head = format!("聚焦 {role}");
    pty.send(&[0x10])?;
    pty.send(b"\x1b[B")?;
    pty.send(b"\r")?;
    pty::screen_until(pty, rows, cols, WAIT, |s| s.contains("团队"))?;
    for _ in 0..10 {
        pty.send(b"\x1b[A")?;
    }
    std::thread::sleep(Duration::from_millis(80));
    let mut screen = pty::snapshot(&pty.output(), rows, cols)?;
    for _ in 0..16 {
        if screen.contains(&want) {
            break;
        }
        pty.send(b"\x1b[B")?;
        std::thread::sleep(Duration::from_millis(80));
        screen = pty::snapshot(&pty.output(), rows, cols)?;
    }
    assert!(
        screen.contains(&want),
        "could not select {want} in:\n{screen}"
    );
    pty.send(b"\r")?;
    let after = pty::screen_until(pty, rows, cols, WAIT, |s| {
        s.contains(&focused_head) || s.contains("选择聚焦")
    })?;
    if after.contains(&focused_head) {
        return Ok(after);
    }
    let mut picker = after;
    for _ in 0..16 {
        if picker.contains(&want) {
            break;
        }
        pty.send(b"\x1b[B")?;
        std::thread::sleep(Duration::from_millis(80));
        picker = pty::snapshot(&pty.output(), rows, cols)?;
    }
    assert!(
        picker.contains(&want),
        "could not pick {want} in focus picker:\n{picker}"
    );
    pty.send(b"\r")?;
    pty::screen_until(pty, rows, cols, WAIT, |s| s.contains(&focused_head))
}

fn read_status_page(pty: &mut Pty, rows: u16, cols: u16) -> R<String> {
    pty.send(&[0x10])?;
    for _ in 0..4 {
        pty.send(b"\x1b[B")?;
    }
    pty.send(b"\r")?;
    let mut screen = pty::screen_until(pty, rows, cols, WAIT, |s| s.contains("mode "))?;
    let mut seen: Vec<String> = Vec::new();
    let mut add = |text: &str| {
        for line in text.lines() {
            let trimmed = line.trim();
            if !trimmed.is_empty() && !seen.iter().any(|existing| existing == trimmed) {
                seen.push(trimmed.to_owned());
            }
        }
    };
    add(&screen);
    for _ in 0..45 {
        let prev = screen.clone();
        pty.send(b"\x1b[B")?;
        std::thread::sleep(Duration::from_millis(80));
        screen = pty::snapshot(&pty.output(), rows, cols)?;
        add(&screen);
        if screen == prev {
            break;
        }
    }
    pty.send(b"\x1b")?;
    std::thread::sleep(Duration::from_millis(120));
    Ok(seen.join("\n"))
}

fn approve_first_and_start_run(
    runtime: &tokio::runtime::Runtime,
    host: &hoh_app::host::Host,
    key: &str,
    sha: &str,
) -> R<String> {
    let first = start_run(runtime, host, &format!("{key}-bootstrap"))?;
    approve_spec(runtime, host, &first, &format!("{key}-approve-r1"), sha)?;
    start_run(runtime, host, key)
}

fn open_gate(world: &world::World, name: &str) -> R {
    std::fs::write(world.fakes().join(name), "go\n")?;
    Ok(())
}

/// Supervision has settled for `run`: state is BLOCKED or RUNNING, zero PENDING triggers, and
/// zero attempts still PREPARED, STARTING or RUNNING (T06S4-302).
fn await_supervision_before_menu(world: &world::World, run: &str) -> R {
    let quiet = format!(
        "SELECT CASE WHEN \
         (SELECT state FROM runs WHERE run_id = '{run}') IN ('BLOCKED', 'RUNNING') \
         AND (SELECT count(*) FROM supervisor_triggers WHERE run_id = '{run}' AND state = 'PENDING') = 0 \
         AND (SELECT count(*) FROM attempts a JOIN tasks t ON t.task_id = a.task_id \
              WHERE t.run_id = '{run}' AND a.state IN ('PREPARED', 'STARTING', 'RUNNING')) = 0 \
         THEN '1' ELSE '0' END"
    );
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        if world.query(&quiet)? == "1" {
            return Ok(());
        }
        if Instant::now() > deadline {
            let state = world.query(&format!("SELECT state FROM runs WHERE run_id = '{run}'"))?;
            let pending = world.query(&format!(
                "SELECT count(*) FROM supervisor_triggers WHERE run_id = '{run}' AND state = 'PENDING'"
            ))?;
            let inflight = world.query(&format!(
                "SELECT count(*) FROM attempts a JOIN tasks t ON t.task_id = a.task_id \
                 WHERE t.run_id = '{run}' AND a.state IN ('PREPARED', 'STARTING', 'RUNNING')"
            ))?;
            return Err(format!(
                "supervision not settled before the menu: state={state} pending_triggers={pending} inflight_attempts={inflight}"
            )
            .into());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// AC-014-04 full host + PTY end-to-end proof through real adapters, normalizers, scheduler and PTY.
#[test]
fn test_014_04_activity_states_times_analysis_context_partial_cost_and_rebind() -> R {
    let world = world::World::named("m4t06-01404")?;
    let spec = world::fixture_spec();
    let sha = world.commit_project(&spec)?;
    // reader_slots = 1 so when QA runs on C1, Reviewer is genuinely queued in schedule.round{waited}!
    world.configure(
        &[
            ("commander", "codex"),
            ("cto", "claude"),
            ("developer", "claude"),
            ("qa", "pi"),
            ("researcher", "pi"),
            ("reviewer", "claude"),
        ],
        "[execution]\nreader_slots = 1\n",
    )?;
    world.setting(&["pi_state_model"], json!("pi-s4-qa"))?;
    world.setting(
        &["developer"],
        json!({
            "resolved_model": "claude-s4-dev",
            "result_usage": {"input_tokens": 25, "output_tokens": 5},
            "result_context_limit": 100,
            "result_cost_usd": 1.25,
            "hold_gate": "dev-finish.gate",
            "stream_steps": [
                {
                    "gate": "dev-tool-start.gate",
                    "frames": [{
                        "type": "assistant",
                        "message": {
                            "model": "claude-s4-dev",
                            "id": "msg_s4_tool",
                            "type": "message",
                            "role": "assistant",
                            "content": [{
                                "type": "tool_use",
                                "id": "call_s4_1",
                                "name": "Bash",
                                "input": {"command": "echo s4"}
                            }]
                        },
                        "parent_tool_use_id": null,
                        "uuid": "u-s4-tool-start"
                    }]
                },
                {
                    "gate": "dev-summary.gate",
                    "frames": [{
                        "type": "assistant",
                        "message": {
                            "model": "claude-s4-dev",
                            "id": "msg_s4_txt",
                            "type": "message",
                            "role": "assistant",
                            "content": [{
                                "type": "text",
                                "text": "任务已完成"
                            }]
                        },
                        "parent_tool_use_id": null,
                        "uuid": "u-s4-summary"
                    }]
                },
                {
                    "gate": "dev-tool-end.gate",
                    "frames": [{
                        "type": "user",
                        "message": {
                            "role": "user",
                            "content": [{
                                "type": "tool_result",
                                "tool_use_id": "call_s4_1",
                                "content": "ok",
                                "is_error": false
                            }]
                        },
                        "uuid": "u-s4-tool-end"
                    }]
                }
            ]
        }),
    )?;
    // QA on Pi: emits compaction_start -> auto_retry_start -> auto_retry_end + compaction_end,
    // finishes with input=10, no context_limit, no cost_usd.
    world.setting(
        &["verifiers", "qa"],
        json!({
            "checks": ["check-ac-901-01"],
            "report": "PASS",
            "scope": ["AC-901-01"],
            "resolved_model": "pi-s4-qa",
            "result_usage": {"input": 10},
            "result_cost_usd": null,
            "hold_gate": "qa-finish.gate",
            "stream_steps": [
                {
                    "gate": "qa-compact.gate",
                    "frames": [{"type": "compaction_start", "reason": "threshold"}]
                },
                {
                    "gate": "qa-retry.gate",
                    "frames": [{"type": "auto_retry_start", "attempt": 1, "maxAttempts": 3, "delayMs": 1000, "errorMessage": "HTTP 429"}]
                },
                {
                    "gate": "qa-end-ops.gate",
                    "frames": [
                        {"type": "auto_retry_end", "success": true, "attempt": 1},
                        {"type": "compaction_end", "aborted": false}
                    ]
                }
            ]
        }),
    )?;
    // Reviewer on Claude: usage has output_tokens only (missing input_tokens -> missing_used),
    // contextWindow=100, no cost_usd.
    world.setting(
        &["verifiers", "reviewer"],
        json!({
            "report": "PASS",
            "scope": ["AC-901-01"],
            "resolved_model": "claude-s4-rev",
            "result_usage": {"output_tokens": 5},
            "result_context_limit": 100,
            "result_cost_usd": null
        }),
    )?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    let host = runtime.block_on(world.start_host())?;
    let outcome = (|| -> R {
        let run = approve_first_and_start_run(&runtime, &host, "s4-01404", &sha)?;

        // Phase 1: Developer attempt is RUNNING with pid, no classifying public fact yet ->
        // unknown / process_alive + unknown time.
        let s_alive = wait_run(&runtime, &host, &run, Duration::from_secs(60), |s| {
            binding(s, "developer").is_some_and(|b| {
                b["state"].as_str() == Some("unknown")
                    && b["reason"].as_str() == Some("process_alive")
            })
        })?;
        assert_eq!(
            binding(&s_alive, "developer").and_then(|b| b["last_activity_at"].as_str()),
            Some("unknown")
        );

        let mut pty = Pty::new(32, 140)?;
        let mut child = world.hoh_pty(&pty, &["attach", &run])?;
        pty::screen_until(&pty, 32, 140, WAIT, |s| s.contains(&run))?;

        // Observe Developer process_alive in Focus (never 空闲).
        let dev_alive = focus_role(&mut pty, 32, 140, "developer")?;
        assert!(
            dev_alive.contains("进程存活；活动未知") && dev_alive.contains("最近活动 未知"),
            "Developer Focus must show 进程存活；活动未知 and 最近活动 未知:\n{dev_alive}"
        );
        assert!(
            !dev_alive.contains("活动 空闲"),
            "process_alive must never be shown as 空闲:\n{dev_alive}"
        );

        // Phase 2: Emit tool_use -> tool_running at committed public.tool_started time t1.
        open_gate(&world, "dev-tool-start.gate")?;
        let s_tool = wait_run(&runtime, &host, &run, WAIT, |s| {
            binding(s, "developer").is_some_and(|b| b["state"].as_str() == Some("tool_running"))
        })?;
        let committed_t1 = world.query(&format!(
            "SELECT created_at FROM events WHERE run_id = '{run}' AND kind = 'public.tool_started' AND json_extract(payload_json, '$.role') = 'developer' ORDER BY seq DESC LIMIT 1"
        ))?;
        assert!(
            !committed_t1.is_empty() && committed_t1 != "unknown",
            "committed public.tool_started created_at missing"
        );
        assert_eq!(
            binding(&s_tool, "developer").and_then(|b| b["last_activity_at"].as_str()),
            Some(committed_t1.as_str()),
            "getRun last_activity_at must match committed public.tool_started created_at"
        );
        let dev_tool = pty::screen_until(&pty, 32, 140, WAIT, |s| {
            s.contains("工具运行") && s.contains(&format!("最近活动 {committed_t1}"))
        })?;
        assert!(
            dev_tool.contains("工具运行") && dev_tool.contains(&format!("最近活动 {committed_t1}")),
            "Developer Focus must show committed tool_started time {committed_t1}:\n{dev_tool}"
        );

        // Phase 3: Emit conflicting assistant summary "任务已完成" while tool is still open ->
        // state stays tool_running, analysis is "任务已完成", requirements_accepted stays 0.
        open_gate(&world, "dev-summary.gate")?;
        let s_sum = wait_run(&runtime, &host, &run, WAIT, |s| {
            binding(s, "developer").is_some_and(|b| {
                b["state"].as_str() == Some("tool_running")
                    && b["analysis"].as_str() == Some("任务已完成")
            })
        })?;
        assert_eq!(s_sum["projection"]["progress"]["requirements_accepted"], 0);
        let dev_sum = pty::screen_until(&pty, 32, 140, WAIT, |s| {
            s.contains("工具运行") && s.contains("分析：任务已完成")
        })?;
        assert!(dev_sum.contains("0/1 accepted"), "{dev_sum}");

        // Phase 4: Wait >1s so RFC3339 timestamp advances, then emit tool_result -> idle at
        // committed public.tool_completed time t2 != t1.
        std::thread::sleep(Duration::from_millis(1100));
        open_gate(&world, "dev-tool-end.gate")?;
        let s_idle = wait_run(&runtime, &host, &run, WAIT, |s| {
            binding(s, "developer").is_some_and(|b| b["state"].as_str() == Some("idle"))
        })?;
        let committed_t2 = world.query(&format!(
            "SELECT created_at FROM events WHERE run_id = '{run}' AND kind = 'public.tool_completed' AND json_extract(payload_json, '$.role') = 'developer' ORDER BY seq DESC LIMIT 1"
        ))?;
        assert!(
            !committed_t2.is_empty() && committed_t2 != "unknown",
            "committed public.tool_completed created_at missing"
        );
        assert_ne!(
            committed_t2, committed_t1,
            "committed tool_completed must advance last_activity_at t1={committed_t1} t2={committed_t2}"
        );
        assert_eq!(
            binding(&s_idle, "developer").and_then(|b| b["last_activity_at"].as_str()),
            Some(committed_t2.as_str()),
            "getRun last_activity_at must match committed public.tool_completed created_at"
        );
        assert!(binding(&s_idle, "developer").is_some_and(|b| b["analysis"].is_null()));
        let dev_idle = pty::screen_until(&pty, 32, 140, WAIT, |s| {
            s.contains("活动 空闲") && s.contains(&format!("最近活动 {committed_t2}"))
        })?;
        assert!(
            !dev_idle.contains("分析：任务已完成"),
            "analysis clears after tool ends:\n{dev_idle}"
        );

        // Phase 5: Finish developer turn -> usage (25/100=25%) and known_partial cost ($1.25).
        open_gate(&world, "dev-finish.gate")?;
        let s_dev_done = wait_run(&runtime, &host, &run, Duration::from_secs(45), |s| {
            binding(s, "developer").is_some_and(|b| b["context"]["percent"].as_u64() == Some(25))
                && s["projection"]["activity"]["cost"]["status"].as_str() == Some("known_partial")
        })?;
        assert_no_total(&s_dev_done["projection"]["activity"]["cost"]);
        let dev_usage = pty::screen_until(&pty, 32, 140, WAIT, |s| {
            s.contains("25% (25/100)") && s.contains("$1.25")
        })?;
        assert!(dev_usage.contains("claude-s4-dev"), "{dev_usage}");

        // Phase 6: Verification round opens with reader_slots=1. Wait until one verifier runs and
        // the other is queued (`排队`). Handle whichever of qa/reviewer was leased first; if qa
        // runs first, reviewer is queued right now!
        let s_verify = wait_run(&runtime, &host, &run, Duration::from_secs(45), |s| {
            let qa_running = binding(s, "qa").is_some_and(|b| {
                b["state"].as_str() == Some("unknown")
                    && b["reason"].as_str() == Some("process_alive")
            });
            let rev_queued =
                binding(s, "reviewer").is_some_and(|b| b["state"].as_str() == Some("queued"));
            let qa_queued = binding(s, "qa").is_some_and(|b| b["state"].as_str() == Some("queued"));
            (qa_running && rev_queued) || qa_queued
        })?;
        if binding(&s_verify, "reviewer").is_some_and(|b| b["state"].as_str() == Some("queued")) {
            let rev_q = focus_role(&mut pty, 32, 140, "reviewer")?;
            assert!(rev_q.contains("活动 排队"), "Reviewer queued:\n{rev_q}");
        } else {
            let qa_q = focus_role(&mut pty, 32, 140, "qa")?;
            assert!(qa_q.contains("活动 排队"), "QA queued:\n{qa_q}");
        }

        // Wait until QA is running (if Reviewer went first, it finishes immediately without gate).
        wait_run(&runtime, &host, &run, Duration::from_secs(45), |s| {
            binding(s, "qa").is_some_and(|b| {
                b["state"].as_str() == Some("unknown")
                    && b["reason"].as_str() == Some("process_alive")
            })
        })?;
        focus_role(&mut pty, 32, 140, "qa")?;

        // QA compaction_start -> 压缩.
        open_gate(&world, "qa-compact.gate")?;
        wait_run(&runtime, &host, &run, WAIT, |s| {
            binding(s, "qa").is_some_and(|b| b["state"].as_str() == Some("compacting"))
        })?;
        pty::screen_until(&pty, 32, 140, WAIT, |s| s.contains("活动 压缩"))?;

        // QA auto_retry_start -> 等待服务.
        open_gate(&world, "qa-retry.gate")?;
        wait_run(&runtime, &host, &run, WAIT, |s| {
            binding(s, "qa").is_some_and(|b| b["state"].as_str() == Some("waiting_service"))
        })?;
        pty::screen_until(&pty, 32, 140, WAIT, |s| s.contains("活动 等待服务"))?;

        // Close QA retry + compaction and finish QA (and let Reviewer finish too).
        open_gate(&world, "qa-end-ops.gate")?;
        open_gate(&world, "qa-finish.gate")?;
        let s_verified = wait_run(&runtime, &host, &run, Duration::from_secs(60), |s| {
            s["projection"]["progress"]["requirements_accepted"].as_i64() == Some(1)
        })?;
        assert!(binding(&s_verified, "qa").is_some_and(|b| b["context"].is_null()));
        assert!(binding(&s_verified, "reviewer").is_some_and(|b| b["context"].is_null()));
        assert_eq!(
            s_verified["projection"]["activity"]["cost"]["status"],
            "known_partial"
        );
        assert_no_total(&s_verified["projection"]["activity"]["cost"]);

        // T06S4-302: the stall question is posted after acceptance and covers the menu if the
        // keys go out while Commander supervision is still in flight. Wait until the run is
        // BLOCKED or RUNNING, with no PENDING trigger and no in-flight attempt, then use the menu.
        await_supervision_before_menu(&world, &run)?;

        // QA Focus: missing context_limit + missing cost_usd -> explicit unknown with reason.
        let qa_done = focus_role(&mut pty, 32, 140, "qa")?;
        assert!(
            qa_done.contains("未知（qa/pi，缺上下文上限）"),
            "QA missing limit reason:\n{qa_done}"
        );
        assert!(
            qa_done.contains("未知（qa/pi，底座未提供费用）"),
            "QA missing cost reason:\n{qa_done}"
        );
        assert!(
            !qa_done.contains("$0") && !qa_done.contains("0%"),
            "{qa_done}"
        );

        // Reviewer Focus: missing input_tokens -> explicit unknown with reason.
        let rev_done = focus_role(&mut pty, 32, 140, "reviewer")?;
        assert!(
            rev_done.contains("未知（reviewer/claude，缺已用量）"),
            "Reviewer missing used reason:\n{rev_done}"
        );

        // Status page: known_partial cost lists $1.25 and missing identities, never a total.
        let status_all = read_status_page(&mut pty, 32, 140)?;
        assert!(status_all.contains("费用 已知部分"), "{status_all}");
        assert!(status_all.contains("$1.25"), "{status_all}");
        assert!(status_all.contains("缺项 未知（qa/pi，"), "{status_all}");
        assert!(
            !status_all.contains("总计"),
            "must never show a total:\n{status_all}"
        );

        // Phase 7: Rebind developer & commander via real ConfigureTeam + team_checkpoint (epoch 1 -> 2):
        // developer clears epoch 1 usage/cost; commander has no epoch 2 attempt -> monitoring (`事件监测中`).
        let team_rev: i64 = world
            .query("SELECT coalesce(max(revision),0) FROM team_revisions")?
            .parse()?;
        let cfg_cmd = json!({
            "schema_version": "1.0",
            "command_id": "cmd-rebind-dev-s4",
            "idempotency_key": "rebind-dev-s4",
            "expected_revision": team_rev,
            "kind": "ConfigureTeam",
            "run_id": null,
            "payload": {
                "bindings": {
                    "developer": {"agent": "codex", "prompt": "builtin:developer"},
                    "commander": {"agent": "claude", "prompt": "builtin:commander"}
                },
                "apply_at": "checkpoint"
            }
        });
        let (st, reply) = runtime.block_on(world::exchange(
            &host,
            "POST",
            "/v1/commands",
            Some(&cfg_cmd),
        ))?;
        assert_eq!(st, 202, "ConfigureTeam rebind: {reply}");
        runtime.block_on(
            host.store()
                .team_checkpoint(&run, std::collections::BTreeSet::<String>::new()),
        )?;
        let s_rebound = wait_run(&runtime, &host, &run, WAIT, |s| {
            binding(s, "developer").is_some_and(|b| b["role_epoch"].as_i64() == Some(2))
                && binding(s, "commander").is_some_and(|b| {
                    b["role_epoch"].as_i64() == Some(2) && b["state"].as_str() == Some("monitoring")
                })
        })?;
        assert_eq!(
            binding(&s_rebound, "commander").and_then(|b| b["last_activity_at"].as_str()),
            Some("unknown")
        );
        let cmd_focus = focus_role(&mut pty, 32, 140, "commander")?;
        assert!(
            cmd_focus.contains("事件监测中") && cmd_focus.contains("最近活动 未知"),
            "Commander Focus must show 事件监测中 and 最近活动 未知:\n{cmd_focus}"
        );
        let dev2 = binding(&s_rebound, "developer").ok_or("developer epoch 2")?;
        assert!(
            dev2["context"].is_null(),
            "epoch 2 must clear epoch 1 context: {dev2}"
        );
        assert_no_total(&s_rebound["projection"]["activity"]["cost"]);
        assert!(
            !s_rebound["projection"]["activity"]["cost"]["known"]
                .as_array()
                .is_some_and(|arr| arr.iter().any(|r| r["role"] == "developer")),
            "epoch 2 must clear epoch 1 cost: {}",
            s_rebound["projection"]["activity"]["cost"]
        );

        let dev2_focus = focus_role(&mut pty, 32, 140, "developer")?;
        assert!(
            dev2_focus.contains("epoch 2")
                && !dev2_focus.contains("25% (25/100)")
                && !dev2_focus.contains("$1.25"),
            "Focus on epoch 2 must not keep epoch 1 usage/cost:\n{dev2_focus}"
        );

        signal(&child, Signal::TERM)?;
        assert_eq!(exit_within(&mut child, WAIT)?.code(), Some(143));
        pty.drained(WAIT)?;
        Ok(())
    })();
    // Always open gates on exit so no fake agent stays blocked on shutdown.
    for gate in [
        "dev-tool-start.gate",
        "dev-summary.gate",
        "dev-tool-end.gate",
        "dev-finish.gate",
        "qa-compact.gate",
        "qa-retry.gate",
        "qa-end-ops.gate",
        "qa-finish.gate",
    ] {
        let _ = open_gate(&world, gate);
    }
    runtime.block_on(host.shutdown());
    outcome
}

/// Deterministic DC-T06S4-SELECT reproduction: a simulated slow TUI on a real PTY whose frames
/// arrive every `render_delay` (> 80 ms) while coalescing keys that arrived during the slow draw,
/// just like `hoh` under CI load. A fixed-sleep selection loop sends keys faster than frames
/// arrive and overshoots `> qa`; a frame-synchronised helper waits for each row transition.
#[test]
fn test_014_04_focus_role_does_not_overshoot_when_frames_lag_behind_keys() -> R {
    use rustix::event::{PollFd, PollFlags, Timespec};
    use std::io::{Read as _, Write as _};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    const ROLES: [(&str, &str); 6] = [
        ("commander", "codex"),
        ("cto", "claude"),
        ("developer", "claude"),
        ("qa", "pi"),
        ("researcher", "pi"),
        ("reviewer", "claude"),
    ];
    const PICKER: [(&str, &str); 2] = [("researcher", "pi"), ("qa", "pi")];

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Mode {
        Workspace,
        Palette(usize),
        Team,
        FocusPicker(usize),
        Focused(&'static str),
    }

    fn render(mode: Mode, team_at: usize) -> String {
        let mut out = String::from("\x1b[2J\x1b[1;1H");
        match mode {
            Mode::Workspace => {
                out.push_str("hoh demo · run R\r\n");
            }
            Mode::Palette(sel) => {
                out.push_str("┌ 命令面板 · ↑↓ 选择 · Enter 执行 · Esc 返回 ┐\r\n");
                for (i, label) in ["工作区", "团队", "聚焦", "分屏", "状态"]
                    .iter()
                    .enumerate()
                {
                    let mark = if i == sel { ">" } else { " " };
                    out.push_str(&format!("│ {mark} {label} │\r\n"));
                }
            }
            Mode::Team => {
                out.push_str("┌ 团队 · ↑↓ 选择 · Enter 聚焦 · Esc 工作区 ┐\r\n");
                for (i, (role, agent)) in ROLES.iter().enumerate() {
                    let mark = if i == team_at { ">" } else { " " };
                    out.push_str(&format!(
                        "│ {mark} {role} · {agent} · epoch 1 · session s-{i} │\r\n"
                    ));
                }
            }
            Mode::FocusPicker(sel) => {
                out.push_str("┌ 聚焦内容为空 · 选择聚焦 · 未选择 ┐\r\n");
                for (i, (role, agent)) in PICKER.iter().enumerate() {
                    let mark = if i == sel { ">" } else { " " };
                    out.push_str(&format!(
                        "│ {mark} {role} · {agent} · epoch 1 · session s-pi │\r\n"
                    ));
                }
            }
            Mode::Focused(role) => {
                out.push_str(&format!("聚焦 {role} · epoch 1\r\n"));
            }
        }
        out.push_str("\x1b[?25h");
        out
    }

    struct Stop(Arc<AtomicBool>, Option<std::thread::JoinHandle<()>>);
    impl Drop for Stop {
        fn drop(&mut self) {
            self.0.store(true, Ordering::SeqCst);
            if let Some(handle) = self.1.take() {
                let _ = handle.join();
            }
        }
    }

    for start_team_at in [0usize, 5usize] {
        let mut pty = Pty::new(32, 140)?;
        let mut slave = pty.raw_slave()?;
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = Arc::clone(&stop);
        // 340 ms > 4 × 80 ms: while a single frame is delayed under load, a fixed-80 ms loop
        // queues 4+ Down keys that drain together and overshoot row 3 (`> qa`) to `> researcher`.
        let render_delay = Duration::from_millis(340);

        let handle = std::thread::spawn(move || {
            let mut mode = Mode::Workspace;
            let mut team_at = start_team_at;
            let _ = slave.write_all(render(mode, team_at).as_bytes());
            let _ = slave.flush();

            let mut buf = [0u8; 256];
            let mut pending = Vec::<u8>::new();
            let tick = Timespec {
                tv_sec: 0,
                tv_nsec: 10_000_000,
            };
            while !stopped.load(Ordering::SeqCst) {
                let mut fds = [PollFd::new(&slave, PollFlags::IN)];
                match rustix::event::poll(&mut fds, Some(&tick)) {
                    Ok(0) => continue,
                    Err(rustix::io::Errno::INTR) => continue,
                    Ok(_) => {}
                    Err(_) => break,
                }
                let Ok(n @ 1..) = slave.read(&mut buf) else {
                    break;
                };
                pending.extend_from_slice(&buf[..n]);
                // Slow render under load: keys sent faster than frames queue in the PTY and
                // drain together before the frame is drawn, just as `hoh` drains stdin per tick.
                std::thread::sleep(render_delay);
                loop {
                    let mut more = [PollFd::new(&slave, PollFlags::IN)];
                    let zero = Timespec {
                        tv_sec: 0,
                        tv_nsec: 0,
                    };
                    if matches!(rustix::event::poll(&mut more, Some(&zero)), Ok(1..)) {
                        match slave.read(&mut buf) {
                            Ok(m @ 1..) => pending.extend_from_slice(&buf[..m]),
                            _ => break,
                        }
                    } else {
                        break;
                    }
                }
                let mut i = 0usize;
                while i < pending.len() {
                    if pending[i] == 0x10 {
                        mode = Mode::Palette(0);
                        i += 1;
                    } else if pending[i] == b'\r' {
                        mode = match mode {
                            Mode::Palette(1) => Mode::Team,
                            Mode::Team => {
                                let (role, agent) = ROLES[team_at];
                                if agent == "pi" {
                                    Mode::FocusPicker(0)
                                } else {
                                    Mode::Focused(role)
                                }
                            }
                            Mode::FocusPicker(sel) => Mode::Focused(PICKER[sel].0),
                            other => other,
                        };
                        i += 1;
                    } else if pending[i..].starts_with(b"\x1b[A") {
                        match &mut mode {
                            Mode::Palette(sel) | Mode::FocusPicker(sel) => {
                                *sel = sel.saturating_sub(1);
                            }
                            Mode::Team => team_at = team_at.saturating_sub(1),
                            _ => {}
                        }
                        i += 3;
                    } else if pending[i..].starts_with(b"\x1b[B") {
                        match &mut mode {
                            Mode::Palette(sel) => *sel = (*sel + 1).min(4),
                            Mode::Team => team_at = (team_at + 1).min(ROLES.len() - 1),
                            Mode::FocusPicker(sel) => *sel = (*sel + 1).min(PICKER.len() - 1),
                            _ => {}
                        }
                        i += 3;
                    } else {
                        i += 1;
                    }
                }
                pending.clear();
                let _ = slave.write_all(render(mode, team_at).as_bytes());
                let _ = slave.flush();
            }
        });
        let _guard = Stop(stop, Some(handle));

        let focused = focus_role(&mut pty, 32, 140, "qa")?;
        assert!(
            focused.contains("聚焦 qa"),
            "start_team_at={start_team_at} must focus qa, got:\n{focused}"
        );
    }
    Ok(())
}
