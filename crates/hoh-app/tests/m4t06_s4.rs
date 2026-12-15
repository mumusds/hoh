//! M4-T06 S4: end-to-end host + PTY proof of AC-014-04 (activity states, times, conflicting summary
//! as `analysis`, `process_alive` unknown, Commander `monitoring`, three context cases, `known_partial`
//! cost without total, and `role_epoch` rebind clearing old usage).
//!
//! 100% real producers (real Host, real adapters/normalizers, real `hoh attach` PTY); zero SQL
//! seeding, zero hand-written event payloads, zero `#[cfg(debug_assertions)]` guards.

#![forbid(clippy::disallowed_methods)]
#![forbid(unsafe_code)]

mod pty;
mod s4;
mod s4_rebind_race;
mod world;

use s4::{S4Hold, s4_await_quiescent};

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

fn approve_first_and_start_run(
    runtime: &tokio::runtime::Runtime,
    host: &hoh_app::host::Host,
    key: &str,
    sha: &str,
) -> R<(String, String)> {
    let first = start_run(runtime, host, &format!("{key}-bootstrap"))?;
    approve_spec(runtime, host, &first, &format!("{key}-approve-r1"), sha)?;
    Ok((first, start_run(runtime, host, key)?))
}

fn open_gate(world: &world::World, name: &str) -> R {
    std::fs::write(world.fakes().join(name), "go\n")?;
    Ok(())
}

/// Drain acceptance, its three wakes and STALLED supervision all the way to the unanswered
/// BLOCKED question. An idle RUNNING gap can still produce another wake (fix9 red #451).
fn await_supervision_before_menu(world: &world::World, run: &str) -> R {
    s4_await_quiescent(world, run, None, 1, true)
}

/// The caller keeps this role's fake gate closed. Drain all other work and bookkeeping before
/// recording the boundary; every following screen/menu poll checks that boundary.
fn hold_role<'a>(world: &'a world::World, run: &str, role: &str) -> R<S4Hold<'a>> {
    let tasks = world.rows(&format!(
        "SELECT t.task_id FROM tasks t JOIN attempts a ON a.task_id = t.task_id \
         WHERE t.run_id = '{run}' AND t.role = '{role}' \
           AND a.state IN ('PREPARED', 'STARTING', 'RUNNING')"
    ))?;
    assert_eq!(tasks.len(), 1, "one gated {role} attempt: {tasks:?}");
    let task = tasks[0]["task_id"].as_str().ok_or("held task id")?;
    s4_await_quiescent(world, run, Some(task), 0, false)?;
    S4Hold::capture(world, run)
}

/// AC-014-04 full host + PTY end-to-end proof through real adapters, normalizers, scheduler and PTY.
#[test]
fn test_014_04_activity_states_times_analysis_context_partial_cost_and_rebind() -> R {
    activity_scenario(false)
}

/// FLAKE-20: put the bootstrap run's real rebind delivery at the final hold boundary.
/// Admission must refuse the pending producer. Without that guard, deliver it inside the
/// admitted window and report the very same first-breaking-event error as CI.
#[test]
fn test_014_04_hold_refuses_pending_other_run_handoff() -> R {
    activity_scenario(true)
}

fn activity_scenario(delay_other_handoff: bool) -> R {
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
            "assistant_usage": {"input_tokens": 25, "cache_creation_input_tokens": 0, "cache_read_input_tokens": 0},
            "result_usage": {"input_tokens": 25, "output_tokens": 5},
            "result_context_limit": 100,
            "result_cost_usd": 1.25,
            "hold_gate": "dev-finish.gate",
            "stream_steps": [
                {"done": "dev-at-gate"},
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
            "result_usage": {"input": 10, "totalTokens": 10},
            "result_cost_usd": null,
            "hold_gate": "qa-finish.gate",
            "stream_steps": [
                {"done": "qa-at-gate"},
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
            "hold_gate": "reviewer-finish.gate",
            "stream_steps": [{"done": "reviewer-at-gate"}],
            "assistant_usage": null,
            "result_usage": {"output_tokens": 5},
            "result_context_limit": 100,
            "result_cost_usd": null
        }),
    )?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    let ticks = std::sync::Arc::new(s4_rebind_race::RebindTicks::default());
    let mut config = world.host_config()?;
    config.hooks = ticks.clone();
    let executor = config
        .runner
        .as_ref()
        .ok_or("product runner missing")?
        .executor
        .clone();
    let host = runtime.block_on(world.start_host_with(config))?;
    let _release_ticks = s4_rebind_race::ReleaseOnDrop(ticks.clone());
    let outcome = (|| -> R {
        let (bootstrap, run) = approve_first_and_start_run(&runtime, &host, "s4-01404", &sha)?;
        eprintln!("S4 runs: bootstrap={bootstrap} measured={run}");

        // Phase 1: Developer attempt is RUNNING with pid, no classifying public fact yet ->
        // unknown / process_alive + unknown time.
        let s_alive = wait_run(&runtime, &host, &run, Duration::from_secs(60), |s| {
            binding(s, "developer").is_some_and(|b| {
                b["state"].as_str() == Some("unknown")
                    && b["reason"].as_str() == Some("process_alive")
            }) && world.fakes().join("dev-at-gate").exists()
        })?;
        assert_eq!(
            binding(&s_alive, "developer").and_then(|b| b["last_activity_at"].as_str()),
            Some("unknown")
        );

        let hold = hold_role(&world, &run, "developer")?;
        let mut pty = Pty::new(32, 140)?;
        let mut child = world.hoh_pty(&pty, &["attach", &run])?;
        hold.screen_until(&pty, 32, 140, WAIT, |s| s.contains(&run))?;

        // Observe Developer process_alive in Focus (never 空闲).
        let dev_alive = hold.focus_role(&mut pty, 32, 140, "developer")?;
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
        let hold = hold_role(&world, &run, "developer")?;
        let dev_tool = hold.screen_until(&pty, 32, 140, WAIT, |s| {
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
        let hold = hold_role(&world, &run, "developer")?;
        let dev_sum = hold.screen_until(&pty, 32, 140, WAIT, |s| {
            s.contains("工具运行") && s.contains("分析：任务已完成")
        })?;
        assert!(dev_sum.contains("0/1 accepted"), "{dev_sum}");

        // Phase 4: Wait >1s so RFC3339 timestamp advances, then emit tool_result -> idle at
        // committed public.tool_completed time t2 != t1.
        hold.check()?;
        std::thread::sleep(Duration::from_millis(1100));
        hold.check()?;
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
        let hold = hold_role(&world, &run, "developer")?;
        let dev_idle = hold.screen_until(&pty, 32, 140, WAIT, |s| {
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
            let rev_running = binding(s, "reviewer").is_some_and(|b| {
                b["state"].as_str() == Some("unknown")
                    && b["reason"].as_str() == Some("process_alive")
            });
            (qa_running && rev_queued && world.fakes().join("qa-at-gate").exists())
                || (rev_running && qa_queued && world.fakes().join("reviewer-at-gate").exists())
        })?;
        let held_role = if binding(&s_verify, "reviewer")
            .is_some_and(|b| b["state"].as_str() == Some("queued"))
        {
            "qa"
        } else {
            "reviewer"
        };
        let hold = hold_role(&world, &run, held_role)?;
        // Developer usage is stable while the first verifier holds the sole reader slot.
        let dev_usage = hold.screen_until(&pty, 32, 140, WAIT, |s| {
            s.contains("25% (25/100)") && s.contains("$1.25")
        })?;
        assert!(dev_usage.contains("claude-s4-dev"), "{dev_usage}");

        if binding(&s_verify, "reviewer").is_some_and(|b| b["state"].as_str() == Some("queued")) {
            let rev_q = hold.focus_role(&mut pty, 32, 140, "reviewer")?;
            assert!(rev_q.contains("活动 排队"), "Reviewer queued:\n{rev_q}");
        } else {
            let qa_q = hold.focus_role(&mut pty, 32, 140, "qa")?;
            assert!(qa_q.contains("活动 排队"), "QA queued:\n{qa_q}");
        }

        // Only now release Reviewer: either queued identity was held throughout its Focus.
        hold.check()?;
        open_gate(&world, "reviewer-finish.gate")?;
        // If Reviewer went first, QA starts after its controlled release.
        wait_run(&runtime, &host, &run, Duration::from_secs(45), |s| {
            binding(s, "qa").is_some_and(|b| {
                b["state"].as_str() == Some("unknown")
                    && b["reason"].as_str() == Some("process_alive")
            }) && world.fakes().join("qa-at-gate").exists()
        })?;
        let hold = hold_role(&world, &run, "qa")?;
        hold.focus_role(&mut pty, 32, 140, "qa")?;

        // QA compaction_start -> 压缩.
        open_gate(&world, "qa-compact.gate")?;
        wait_run(&runtime, &host, &run, WAIT, |s| {
            binding(s, "qa").is_some_and(|b| b["state"].as_str() == Some("compacting"))
        })?;
        let hold = hold_role(&world, &run, "qa")?;
        hold.screen_until(&pty, 32, 140, WAIT, |s| s.contains("活动 压缩"))?;

        // QA auto_retry_start -> 等待服务.
        open_gate(&world, "qa-retry.gate")?;
        wait_run(&runtime, &host, &run, WAIT, |s| {
            binding(s, "qa").is_some_and(|b| b["state"].as_str() == Some("waiting_service"))
        })?;
        let hold = hold_role(&world, &run, "qa")?;
        hold.screen_until(&pty, 32, 140, WAIT, |s| s.contains("活动 等待服务"))?;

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

        // The unanswered stall question holds the completed facts. RUNNING with no attempt
        // was only a gap before the stall producer; drain it before any menu or rebind.
        await_supervision_before_menu(&world, &run)?;
        let hold = S4Hold::capture(&world, &run)?;

        // QA Focus: missing context_limit + missing cost_usd -> explicit unknown with reason.
        let qa_done = hold.focus_role(&mut pty, 32, 140, "qa")?;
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
        let rev_done = hold.focus_role(&mut pty, 32, 140, "reviewer")?;
        assert!(
            rev_done.contains("未知（reviewer/claude，缺已用量）"),
            "Reviewer missing used reason:\n{rev_done}"
        );

        // Status page: known_partial cost lists $1.25 and missing identities, never a total.
        let status_all = hold.status_page(&mut pty, 32, 140)?;
        assert!(status_all.contains("费用 已知部分"), "{status_all}");
        assert!(status_all.contains("$1.25"), "{status_all}");
        assert!(status_all.contains("缺项 未知（qa/pi，"), "{status_all}");
        assert!(
            !status_all.contains("总计"),
            "must never show a total:\n{status_all}"
        );

        // Phase 7: Rebind developer & commander via real ConfigureTeam + team_checkpoint (epoch 1 -> 2):
        // developer clears epoch 1 usage/cost; commander has no epoch 2 attempt -> monitoring (`事件监测中`).
        eprintln!("S4 phase 7 rebind: bootstrap={bootstrap} measured={run}");
        if delay_other_handoff {
            ticks.arm(1);
            ticks.wait(1)?;
        }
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
        if delay_other_handoff {
            // The runner is held before delivery. Commit the bootstrap checkpoint through the
            // real store too, then let exactly one tick staff both new bindings and park again.
            runtime.block_on(
                host.store()
                    .team_checkpoint(&bootstrap, std::collections::BTreeSet::<String>::new()),
            )?;
            ticks.arm(2);
            ticks.release(1);
            ticks.wait(2)?;
            let project = world.query("SELECT project_id FROM projects")?;
            let starts = runtime.block_on(host.store().session_starts(&project))?;
            let start = starts
                .iter()
                .find(|s| s.run_id == bootstrap && s.role == "commander")
                .ok_or("bootstrap commander delivery missing at rebind barrier")?;
            let session = start
                .session_id
                .as_deref()
                .ok_or("rebound bootstrap session missing")?;
            eprintln!(
                "S4 delayed delivery: run={} message={} session={session}",
                start.run_id, start.message_id
            );
            let runs =
                world.rows("SELECT run_id, state, config_revision FROM runs ORDER BY run_id")?;
            assert_eq!(runs.len(), 2, "only bootstrap and measured runs: {runs:?}");
            eprintln!("S4 rebind runs: {runs:?}");
            eprintln!("S4 prepared handoffs: {:?}", world.rows("SELECT handoff_id, run_id, to_role, role_epoch, state FROM handoffs WHERE handoff_id LIKE '%session-start/%' ORDER BY handoff_id")?);
            match S4Hold::capture(&world, &run) {
                Err(error) => {
                    let error = error.to_string();
                    assert!(
                        error.contains("pending session.start")
                            && error.contains(&start.message_id),
                        "{error}"
                    );
                    eprintln!("refused pending producer: {error}");
                }
                Ok(hold) => {
                    // Red witness: actual executor publication + actual store delivery, no
                    // fabricated events. The primary run stays unchanged; global H must move.
                    runtime.block_on(executor.open_session(start))??;
                    assert!(
                        runtime.block_on(
                            host.store()
                                .deliver_session_start(&start.message_id, session)
                        )?
                    );
                    ticks.check();
                    hold.check()?;
                    return Err("a pending other-run delivery entered the hold undetected".into());
                }
            }
            ticks.release(2);
        }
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
        // ConfigureTeam affects the bootstrap too. A checkpoint is not a delivery barrier:
        // wait for every runtime session.start ACK and both runs' supervision before Focus.
        // The test never answers either question, so no new producer can start in the window.
        await_supervision_before_menu(&world, &run)?;
        for expected_run in [&bootstrap, &run] {
            let deliveries = world.rows(&format!(
                "SELECT h.handoff_id, h.run_id, h.to_role, h.state, o.state AS outbox_state, \
                 (SELECT count(*) FROM events e WHERE e.run_id = h.run_id AND e.kind = 'handoff.delivered' \
                  AND json_extract(e.payload_json, '$.message_id') = h.handoff_id) AS delivered_events, \
                 (SELECT count(*) FROM receipts r WHERE r.message_id = h.handoff_id \
                  AND json_extract(r.result_json, '$.session_id') = b.session_id \
                  AND json_extract(r.result_json, '$.role_epoch') = h.role_epoch) AS receipts \
                 FROM handoffs h JOIN outbox o ON o.message_id = h.handoff_id \
                 JOIN role_bindings b ON b.run_id = h.run_id AND b.role = h.to_role \
                 WHERE h.run_id = '{expected_run}' AND h.role_epoch = 2 \
                   AND h.to_role IN ('commander', 'developer') ORDER BY h.to_role"
            ))?;
            assert_eq!(
                deliveries.len(),
                2,
                "both rebound roles must deliver: {deliveries:?}"
            );
            for delivery in &deliveries {
                assert_eq!(delivery["state"], "DELIVERED", "{delivery}");
                assert_eq!(delivery["outbox_state"], "ACKED", "{delivery}");
                assert_eq!(delivery["delivered_events"], 1, "{delivery}");
                assert_eq!(delivery["receipts"], 1, "{delivery}");
            }
            eprintln!("S4 rebind delivery proof: {deliveries:?}");
        }
        assert_eq!(
            world.query(&format!(
                "SELECT count(*) FROM attempts a JOIN tasks t ON t.task_id = a.task_id \
             WHERE t.run_id = '{run}' AND t.role = 'commander' AND a.role_epoch = 2"
            ))?,
            "0",
            "the monitoring epoch must have no commander turn"
        );
        let hold = S4Hold::capture(&world, &run)?;
        let cmd_focus = hold.focus_role(&mut pty, 32, 140, "commander")?;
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

        let dev2_focus = hold.focus_role(&mut pty, 32, 140, "developer")?;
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
    ticks.release(usize::MAX);
    ticks.check();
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
        "reviewer-finish.gate",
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

        let focused = pty::focus_role(&mut pty, 32, 140, "qa")?;
        assert!(
            focused.contains("聚焦 qa"),
            "start_team_at={start_team_at} must focus qa, got:\n{focused}"
        );
        // Check closure must abort selection immediately without waiting for timeout.
        let aborted = pty::focus_role_checked(&mut pty, 32, 140, "qa", &|| {
            Err("hold broken by #1 test".into())
        });
        assert!(
            aborted
                .as_ref()
                .is_err_and(|e| e.to_string().contains("hold broken by #1 test")),
            "focus_role_checked must surface check error immediately: {aborted:?}"
        );
    }
    Ok(())
}
