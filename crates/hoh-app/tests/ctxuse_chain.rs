//! T11S2D5-R-105 / dc-ctxuse A3: full-chain context-usage verification through the real host.
//!
//! Raw hand-built frames (Codex app-server frames 9 and 13; Claude main-loop step 1 dup /
//! sub-agent / step 2 / result) -> admitted product normalizer -> persisted public event (SQL)
//! -> getRun projection (HTTP) -> real PTY Focus/statusline text -> reconnect (second `hoh attach`
//! client). All expected values are hand-derived constants, never computed by calling the product
//! mapping.

#![forbid(clippy::disallowed_methods)]
#![forbid(unsafe_code)]

#[cfg(debug_assertions)]
mod pty;

#[cfg(debug_assertions)]
mod chain {
    use super::pty::{self, Pty, exit_within, signal, spawn_in};
    use hoh_agents::compat::{
        Agent, AgentEntry, CompatManifest, SUITE_SET_SHA256, SuiteCase, SuiteStatus, Transport,
        admission, fixtures, public,
    };
    use hoh_agents::public_stream::{Mode, Normalizer};
    use hoh_app::host::{Host, HostConfig};
    use hoh_core::persistence::selftest::{PROBE_ARG, ProbeCommand};
    use rustix::process::Signal;
    use serde_json::{Value, json};
    use std::path::Path;
    use std::time::{Duration, Instant};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

    const WAIT: Duration = Duration::from_secs(20);
    const ROWS: u16 = 32;
    const COLS: u16 = 140;

    fn tmp_dir(name: &str) -> R<tempfile::TempDir> {
        Ok(tempfile::Builder::new()
            .prefix(&format!("ctxuse-chain-{name}-"))
            .tempdir()?)
    }

    fn probe() -> ProbeCommand {
        ProbeCommand {
            program: env!("CARGO_BIN_EXE_hoh").into(),
            args: vec![PROBE_ARG.into()],
            env: Vec::new(),
            answer_timeout: Duration::from_secs(10),
        }
    }

    async fn start_host(project: &Path) -> R<Host> {
        let mut cfg = HostConfig::new(project);
        cfg.port = 0;
        cfg.store.wal_probe = Some(probe());
        Ok(Host::start(cfg).await?)
    }

    async fn http_req(
        host: &Host,
        method: &str,
        path: &str,
        body: Option<&[u8]>,
    ) -> R<(u16, Value)> {
        let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", host.port)).await?;
        let mut req = format!(
            "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nX-HoH-Token: {}\r\nConnection: close\r\n",
            host.port, host.token
        );
        if let Some(body) = body {
            req.push_str(&format!(
                "Content-Type: application/json\r\nContent-Length: {}\r\n",
                body.len()
            ));
        }
        req.push_str("\r\n");
        stream.write_all(req.as_bytes()).await?;
        if let Some(body) = body {
            stream.write_all(body).await?;
        }
        let mut raw = Vec::new();
        stream.read_to_end(&mut raw).await?;
        let split = raw
            .windows(4)
            .position(|w| w == b"\r\n\r\n")
            .ok_or("missing HTTP header terminator")?;
        let head = std::str::from_utf8(&raw[..split])?;
        let status = head
            .lines()
            .next()
            .and_then(|line| line.split_whitespace().nth(1))
            .and_then(|s| s.parse::<u16>().ok())
            .ok_or("missing HTTP status")?;
        let chunked = head.lines().any(|line| {
            let lower = line.to_ascii_lowercase();
            lower.starts_with("transfer-encoding:") && lower.contains("chunked")
        });
        let body_raw = &raw[split + 4..];
        let body = if chunked {
            decode_chunked(body_raw)?
        } else {
            body_raw.to_vec()
        };
        Ok((status, serde_json::from_slice(&body)?))
    }

    fn decode_chunked(mut src: &[u8]) -> R<Vec<u8>> {
        let mut out = Vec::new();
        loop {
            let pos = src
                .windows(2)
                .position(|w| w == b"\r\n")
                .ok_or("invalid chunked header")?;
            let line = std::str::from_utf8(&src[..pos])?.trim();
            let len = usize::from_str_radix(line.split(';').next().unwrap_or(""), 16)?;
            src = &src[pos + 2..];
            if len == 0 {
                break;
            }
            if src.len() < len + 2 {
                return Err("truncated chunk".into());
            }
            out.extend_from_slice(&src[..len]);
            src = &src[len + 2..];
        }
        Ok(out)
    }

    async fn start_run(host: &Host, key: &str) -> R<String> {
        let body = serde_json::to_vec(&json!({
            "schema_version": "1.0",
            "command_id": format!("cmd-{key}"),
            "idempotency_key": key,
            "expected_revision": 0,
            "run_id": null,
            "kind": "StartRun",
            "payload": { "goal": key, "mode": "BUILD", "interactive": true }
        }))?;
        let (status, reply) = http_req(host, "POST", "/v1/commands", Some(&body)).await?;
        assert_eq!(status, 202, "StartRun {key}: {reply}");
        Ok(reply["run_id"].as_str().ok_or("missing run_id")?.to_owned())
    }

    fn run_sql(db: &Path, sql: &str) -> R<String> {
        let out = std::process::Command::new("python3")
            .arg("-c")
            .arg(
                "import sqlite3, sys\n\
                 conn = sqlite3.connect(sys.argv[1], timeout=10.0)\n\
                 cur = conn.cursor()\n\
                 cur.execute(sys.argv[2])\n\
                 rows = cur.fetchall()\n\
                 conn.commit()\n\
                 conn.close()\n\
                 if rows: print(rows[0][0])\n",
            )
            .arg(db)
            .arg(sql)
            .output()?;
        if !out.status.success() {
            return Err(format!("sqlite3 failed: {}", String::from_utf8_lossy(&out.stderr)).into());
        }
        Ok(String::from_utf8(out.stdout)?.trim().to_owned())
    }

    fn seed_sql(db: &Path, sql: &str) -> R {
        let out = std::process::Command::new("python3")
            .arg("-c")
            .arg(
                "import sqlite3, sys\n\
                 conn = sqlite3.connect(sys.argv[1], timeout=10.0)\n\
                 conn.executescript(sys.argv[2])\n\
                 conn.commit()\n\
                 conn.close()\n",
            )
            .arg(db)
            .arg(sql)
            .output()?;
        if !out.status.success() {
            return Err(
                format!("seed_sql failed: {}", String::from_utf8_lossy(&out.stderr)).into(),
            );
        }
        Ok(())
    }

    async fn prepare_role(
        host: &Host,
        run: &str,
        task: &str,
        attempt: &str,
        role: &str,
        agent: &str,
        epoch: i64,
    ) -> R {
        host.store()
            .upsert_session(hoh_core::persistence::Session {
                session_id: format!("sess-{attempt}"),
                agent: agent.to_owned(),
                role: role.to_owned(),
                native_id: None,
                native_path: None,
                agent_version: "1".into(),
                capabilities: json!({}),
            })
            .await
            .map_err(|e| format!("session {attempt}: {e}"))?;
        host.store()
            .debug_insert_unplanned_task(run, task, role)
            .await
            .map_err(|e| format!("task {task}: {e}"))?;
        host.store()
            .create_attempt(hoh_core::persistence::NewAttempt {
                attempt_id: attempt.to_owned(),
                task_id: task.to_owned(),
                session_id: Some(format!("sess-{attempt}")),
                role_epoch: epoch,
                host_epoch: 1,
                config_revision: 1,
                agent: Some(agent.to_owned()),
            })
            .await
            .map_err(|e| format!("attempt {attempt}: {e}"))?;
        Ok(())
    }

    fn admitted_normalizer(mode: Mode, family_id: &str, version: &str) -> R<Normalizer> {
        let transport = mode.transport();
        let agent = match transport {
            Transport::StreamJson => Agent::Claude,
            Transport::AppServer | Transport::Exec => Agent::Codex,
            Transport::Rpc => Agent::Pi,
        };
        let family = public::table()?
            .family(family_id)
            .ok_or_else(|| format!("missing family {family_id}"))?;
        let cases: Vec<SuiteCase> = std::iter::once("probe".to_owned())
            .chain(fixtures::CASES.iter().map(|case| (*case).to_owned()))
            .chain(std::iter::once("read_only".to_owned()))
            .chain(
                family
                    .cases
                    .iter()
                    .map(|case| public::case_name(transport, &family.id, case)),
            )
            .map(|case| SuiteCase {
                case,
                status: SuiteStatus::Pass,
            })
            .chain(std::iter::once(SuiteCase {
                case: "live".to_owned(),
                status: SuiteStatus::NotRun,
            }))
            .collect();
        let entry: AgentEntry = serde_json::from_value(json!({
            "cli_version": version,
            "launcher_path": "/fixture/agent", "launcher_sha256": "1".repeat(64),
            "implementation_path": "/fixture/implementation", "implementation_sha256": "2".repeat(64),
            "transport": transport, "help_sha256": "3".repeat(64),
            "schema_sha256": null, "capabilities": {},
            "suite": {"status": "PASS", "fixture_set_sha256": *SUITE_SET_SHA256,
                      "run_at": "2026-12-15T00:00:00Z", "cases": cases}
        }))?;
        let manifest = CompatManifest::new([(agent, entry.clone())].into());
        let grant =
            admission::Admission::of(Some(&manifest), agent, &entry, &SUITE_SET_SHA256, None)
                .grant(transport);
        assert!(grant.granted().is_some(), "fixture admission: {grant:?}");
        Ok(Normalizer::admitted(&grant))
    }

    async fn record_frames(
        host: &Host,
        normalizer: &mut Normalizer,
        attempt: &str,
        epoch: i64,
        start_offset: u64,
        frames: &[Value],
    ) -> R<Vec<i64>> {
        let mut seqs = Vec::new();
        for (i, frame) in frames.iter().enumerate() {
            let parts = normalizer.feed(frame, start_offset + i as u64);
            for part in parts {
                if let Some(seq) = host
                    .store()
                    .record_public(attempt, epoch, part)
                    .await
                    .map_err(|e| format!("record_public {attempt}: {e}"))?
                {
                    seqs.push(seq);
                }
            }
        }
        Ok(seqs)
    }

    fn binding<'a>(snap: &'a Value, role: &str) -> R<&'a Value> {
        snap["projection"]["activity"]["bindings"]
            .as_array()
            .and_then(|rows| rows.iter().find(|r| r["role"].as_str() == Some(role)))
            .ok_or_else(|| format!("missing binding {role} in {snap}").into())
    }

    fn latest_usage_payload_sql(db: &Path, attempt: &str) -> R<Value> {
        let raw = run_sql(
            db,
            &format!(
                "SELECT payload_json FROM events \
                 WHERE kind = 'public.activity' \
                   AND json_extract(payload_json, '$.attempt_id') = '{attempt}' \
                   AND json_extract(payload_json, '$.activity') = 'usage' \
                 ORDER BY seq DESC LIMIT 1"
            ),
        )?;
        if raw.is_empty() {
            return Err(format!("no persisted usage event for {attempt}").into());
        }
        Ok(serde_json::from_str(&raw)?)
    }

    fn wait_focus_context(pty: &Pty, pred: impl Fn(&str) -> bool) -> R<String> {
        let end = Instant::now() + WAIT;
        loop {
            let screen = pty::snapshot(&pty.output(), ROWS, COLS)?;
            if pred(&screen) {
                return Ok(screen);
            }
            if Instant::now() > end {
                return Err(format!("timed out waiting for Focus screen:\n{screen}").into());
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// CTXUSE-R-102: the named role's context field is the whole `上下文 {exact}` token.
    /// A digit immediately before the percent (`上下文 112% …`) is not `12% …`.
    fn role_context_field(screen: &str, role: &str, exact: &str) -> Result<(), String> {
        let names_role = screen.lines().any(|line| {
            line.contains(&format!("聚焦 {role}")) || line.contains(&format!("活动 {role}"))
        });
        if !names_role {
            return Err(format!("screen does not name {role}:\n{screen}"));
        }
        let field = format!("上下文 {exact}");
        let Some(at) = screen.find(&field) else {
            return Err(format!("missing whole field `{field}`:\n{screen}"));
        };
        let bytes = screen.as_bytes();
        let prev_ok = at == 0 || bytes[at - 1].is_ascii_whitespace();
        let end = at + field.len();
        let next_ok = end == bytes.len() || bytes[end].is_ascii_whitespace();
        let pct = at + "上下文 ".len();
        let digit_before = pct > 0 && bytes[pct - 1].is_ascii_digit();
        if prev_ok && next_ok && !digit_before {
            Ok(())
        } else {
            Err(format!(
                "field `{field}` is not a whole token (left boundary fails):\n{screen}"
            ))
        }
    }

    #[test]
    fn ctxuse_r102_context_field_rejects_prefixed_percent() {
        let prefixed = "聚焦 reviewer\n上下文 112% (31506/258400)\n";
        assert!(
            role_context_field(prefixed, "reviewer", "12% (31506/258400)").is_err(),
            "a leading digit must not satisfy 12%"
        );
        let exact = "聚焦 reviewer\n上下文 12% (31506/258400)\n";
        assert!(role_context_field(exact, "reviewer", "12% (31506/258400)").is_ok());
        let activity = "活动 reviewer epoch 1 codex: 运行中 · 上下文 15% (39714/258400)\n";
        assert!(role_context_field(activity, "reviewer", "15% (39714/258400)").is_ok());
        let activity_bad = "活动 reviewer epoch 1 codex: 运行中 · 上下文 115% (39714/258400)\n";
        assert!(role_context_field(activity_bad, "reviewer", "15% (39714/258400)").is_err());
        let claude_bad = "聚焦 developer\n上下文 14% (40606/1000000)\n";
        assert!(role_context_field(claude_bad, "developer", "4% (40606/1000000)").is_err());
    }

    fn close_pty(mut child: pty::Hoh) {
        let _ = signal(&child, Signal::TERM);
        let _ = exit_within(&mut child, Duration::from_secs(5));
    }

    /// T11S2D5-R-105 (g) Codex chain: frame 9 (12%, today 97%) then frame 13 (15%, today 153%)
    /// checked at SQL, HTTP getRun, live PTY Focus, and a second client reconnect.
    #[test]
    fn ctxuse_chain_codex_frames_9_and_13_sql_http_pty_and_reconnect() -> R {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()?;
        let dir = tmp_dir("codex")?;
        let home = tmp_dir("codex-home")?;
        let host = runtime.block_on(start_host(dir.path()))?;
        let outcome = (|| -> R {
            let run = runtime.block_on(start_run(&host, "ctxuse-codex"))?;
            let db = dir.path().join(".hoh/state.db");
            let sha = "a".repeat(64);
            seed_sql(
                &db,
                &format!(
                    "INSERT INTO specs(spec_id,project_id,sha256,revision) VALUES('spec-ctx-c','{}','{sha}',1);\
                     UPDATE runs SET spec_id='spec-ctx-c' WHERE run_id='{run}';",
                    host.project_id
                ),
            )?;
            runtime.block_on(prepare_role(
                &host, &run, "task-rev", "att-rev", "reviewer", "codex", 1,
            ))?;
            seed_sql(
                &db,
                "UPDATE attempts SET state='RUNNING', pid=4901, started_at='2026-12-15T00:00:00Z' \
                 WHERE attempt_id='att-rev';",
            )?;

            let mut norm =
                admitted_normalizer(Mode::CodexAppServer, "codex-app-server-v2", "0.177.3")?;
            let mut mismatches = Vec::new();

            // Hand-built Codex app-server frame 9: total.inputTokens=252236, last.totalTokens=31506, window=258400 -> 12%
            let frame9 = json!({
                "method": "thread/tokenUsage/updated",
                "params": {
                    "threadId": "th-chain",
                    "turnId": "turn-chain",
                    "tokenUsage": {
                        "total": {
                            "inputTokens": 252_236,
                            "outputTokens": 2_070,
                            "totalTokens": 254_306,
                            "cachedInputTokens": 0,
                            "reasoningOutputTokens": 0,
                            "cacheWriteInputTokens": 0
                        },
                        "last": {
                            "inputTokens": 31_424,
                            "outputTokens": 82,
                            "totalTokens": 31_506,
                            "cachedInputTokens": 30_578,
                            "reasoningOutputTokens": 0,
                            "cacheWriteInputTokens": 0
                        },
                        "modelContextWindow": 258_400
                    }
                }
            });
            let seqs9 =
                runtime.block_on(record_frames(&host, &mut norm, "att-rev", 1, 1, &[frame9]))?;
            assert!(!seqs9.is_empty(), "frame 9 must persist a public event");

            let sql9 = latest_usage_payload_sql(&db, "att-rev")?;
            if sql9["usage"].get("context_used") != Some(&json!(31_506)) {
                mismatches.push(format!(
                    "frame9 SQL usage.context_used: got {:?}, want 31506 (payload={})",
                    sql9["usage"].get("context_used"),
                    sql9["usage"]
                ));
            }
            if sql9["usage"]["input_tokens"] != json!(252_236) {
                mismatches.push(format!(
                    "frame9 SQL usage.input_tokens: got {}, want 252236",
                    sql9["usage"]["input_tokens"]
                ));
            }
            let (st9, http9) =
                runtime.block_on(http_req(&host, "GET", &format!("/v1/runs/{run}"), None))?;
            assert_eq!(st9, 200);
            let rev9 = binding(&http9, "reviewer")?;
            let want_ctx9 = json!({"used": 31_506, "limit": 258_400, "percent": 12});
            if rev9["context"] != want_ctx9 {
                mismatches.push(format!(
                    "frame9 HTTP reviewer.context: got {}, want {want_ctx9}",
                    rev9["context"]
                ));
            }

            // Attach PTY client 1 and inspect Focus for reviewer after frame 9.
            let mut pty1 = Pty::new(ROWS, COLS)?;
            let child1 = spawn_in(&pty1, dir.path(), home.path(), &["attach", &run], &[])?;
            let _ = pty::screen_until(&pty1, ROWS, COLS, WAIT, |s| s.contains("host 已连接"))?;
            let _ = pty::focus_role(&mut pty1, ROWS, COLS, "reviewer")?;
            let screen9 = wait_focus_context(&pty1, |s| {
                s.contains("聚焦 reviewer") && s.contains("/258400)")
            })?;
            if let Err(why) = role_context_field(&screen9, "reviewer", "12% (31506/258400)") {
                mismatches.push(format!("frame9 PTY: {why}"));
            }

            // Hand-built Codex app-server frame 13: total.inputTokens=397490, last.totalTokens=39714, window=258400 -> 15%
            let frame13 = json!({
                "method": "thread/tokenUsage/updated",
                "params": {
                    "threadId": "th-chain",
                    "turnId": "turn-chain",
                    "tokenUsage": {
                        "total": {
                            "inputTokens": 397_490,
                            "outputTokens": 5_598,
                            "totalTokens": 403_088,
                            "cachedInputTokens": 0,
                            "reasoningOutputTokens": 0,
                            "cacheWriteInputTokens": 0
                        },
                        "last": {
                            "inputTokens": 39_045,
                            "outputTokens": 669,
                            "totalTokens": 39_714,
                            "cachedInputTokens": 37_099,
                            "reasoningOutputTokens": 7,
                            "cacheWriteInputTokens": 0
                        },
                        "modelContextWindow": 258_400
                    }
                }
            });
            let seqs13 =
                runtime.block_on(record_frames(&host, &mut norm, "att-rev", 1, 2, &[frame13]))?;
            assert!(!seqs13.is_empty(), "frame 13 must persist a public event");

            let sql13 = latest_usage_payload_sql(&db, "att-rev")?;
            if sql13["usage"].get("context_used") != Some(&json!(39_714)) {
                mismatches.push(format!(
                    "frame13 SQL usage.context_used: got {:?}, want 39714 (payload={})",
                    sql13["usage"].get("context_used"),
                    sql13["usage"]
                ));
            }
            if sql13["usage"]["input_tokens"] != json!(397_490) {
                mismatches.push(format!(
                    "frame13 SQL usage.input_tokens: got {}, want 397490",
                    sql13["usage"]["input_tokens"]
                ));
            }
            let (st13, http13) =
                runtime.block_on(http_req(&host, "GET", &format!("/v1/runs/{run}"), None))?;
            assert_eq!(st13, 200);
            let rev13 = binding(&http13, "reviewer")?;
            let want_ctx13 = json!({"used": 39_714, "limit": 258_400, "percent": 15});
            if rev13["context"] != want_ctx13 {
                mismatches.push(format!(
                    "frame13 HTTP reviewer.context: got {}, want {want_ctx13}",
                    rev13["context"]
                ));
            }

            let screen13 = wait_focus_context(&pty1, |s| {
                s.contains("聚焦 reviewer")
                    && (s.contains("39714/258400)") || s.contains("397490/258400)"))
            })?;
            if let Err(why) = role_context_field(&screen13, "reviewer", "15% (39714/258400)") {
                mismatches.push(format!("frame13 PTY: {why}"));
            }
            close_pty(child1);

            // Reconnect: a fresh client attach sees the same 15% (39714/258400).
            let mut pty2 = Pty::new(ROWS, COLS)?;
            let child2 = spawn_in(&pty2, dir.path(), home.path(), &["attach", &run], &[])?;
            let _ = pty::screen_until(&pty2, ROWS, COLS, WAIT, |s| s.contains("host 已连接"))?;
            let _ = pty::focus_role(&mut pty2, ROWS, COLS, "reviewer")?;
            let reconn = wait_focus_context(&pty2, |s| {
                s.contains("聚焦 reviewer") && s.contains("/258400)")
            })?;
            if let Err(why) = role_context_field(&reconn, "reviewer", "15% (39714/258400)") {
                mismatches.push(format!("reconnect PTY: {why}"));
            }
            close_pty(child2);

            assert!(
                mismatches.is_empty(),
                "Codex chain mismatches:\n{}",
                mismatches.join("\n---\n")
            );
            Ok(())
        })();
        assert!(runtime.block_on(host.shutdown()));
        outcome
    }

    /// T11S2D5-R-105 (g) Claude chain: step 1 dup + sub-agent + step 2 (40606) + result (10/1M)
    /// checked at SQL, HTTP getRun, live PTY Focus (4% vs today 0%), and a second client reconnect.
    #[test]
    fn ctxuse_chain_claude_steps_subagent_result_sql_http_pty_and_reconnect() -> R {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()?;
        let dir = tmp_dir("claude")?;
        let home = tmp_dir("claude-home")?;
        let host = runtime.block_on(start_host(dir.path()))?;
        let outcome = (|| -> R {
            let run = runtime.block_on(start_run(&host, "ctxuse-claude"))?;
            let db = dir.path().join(".hoh/state.db");
            let sha = "b".repeat(64);
            seed_sql(
                &db,
                &format!(
                    "INSERT INTO specs(spec_id,project_id,sha256,revision) VALUES('spec-ctx-cl','{}','{sha}',1);\
                     UPDATE runs SET spec_id='spec-ctx-cl' WHERE run_id='{run}';",
                    host.project_id
                ),
            )?;
            runtime.block_on(prepare_role(
                &host,
                &run,
                "task-dev",
                "att-dev",
                "developer",
                "claude",
                1,
            ))?;
            seed_sql(
                &db,
                "UPDATE attempts SET state='RUNNING', pid=4902, started_at='2026-12-15T00:00:00Z' \
                 WHERE attempt_id='att-dev';",
            )?;

            let mut norm = admitted_normalizer(Mode::Claude, "claude-stream-json-v1", "2.1.346")?;
            let frames = [
                json!({
                    "type": "assistant",
                    "uuid": "u-cl-1a",
                    "session_id": "sess-att-dev",
                    "parent_tool_use_id": null,
                    "message": {
                        "id": "msg_chain_1",
                        "model": "claude-opus-5-5",
                        "role": "assistant",
                        "type": "message",
                        "content": [{"type": "text", "text": "step 1"}],
                        "usage": {
                            "input_tokens": 2,
                            "cache_creation_input_tokens": 20_905,
                            "cache_read_input_tokens": 12_001,
                            "output_tokens": 17
                        }
                    }
                }),
                json!({
                    "type": "assistant",
                    "uuid": "u-cl-1b",
                    "session_id": "sess-att-dev",
                    "parent_tool_use_id": null,
                    "message": {
                        "id": "msg_chain_1",
                        "model": "claude-opus-5-5",
                        "role": "assistant",
                        "type": "message",
                        "content": [{"type": "tool_use", "id": "toolu_c1", "name": "Read", "input": {"file_path": "x.rs"}}],
                        "usage": {
                            "input_tokens": 2,
                            "cache_creation_input_tokens": 20_905,
                            "cache_read_input_tokens": 12_001,
                            "output_tokens": 17
                        }
                    }
                }),
                json!({
                    "type": "assistant",
                    "uuid": "u-cl-sub",
                    "session_id": "sess-att-dev",
                    "parent_tool_use_id": "toolu_c1",
                    "message": {
                        "id": "msg_chain_sub",
                        "model": "claude-opus-5-5",
                        "role": "assistant",
                        "type": "message",
                        "content": [{"type": "text", "text": "sub-agent"}],
                        "usage": {
                            "input_tokens": 500,
                            "cache_creation_input_tokens": 100_000,
                            "cache_read_input_tokens": 200_000,
                            "output_tokens": 50
                        }
                    }
                }),
                json!({
                    "type": "assistant",
                    "uuid": "u-cl-2",
                    "session_id": "sess-att-dev",
                    "parent_tool_use_id": null,
                    "message": {
                        "id": "msg_chain_2",
                        "model": "claude-opus-5-5",
                        "role": "assistant",
                        "type": "message",
                        "content": [{"type": "text", "text": "step 2"}],
                        "usage": {
                            "input_tokens": 2,
                            "cache_creation_input_tokens": 1_337,
                            "cache_read_input_tokens": 39_267,
                            "output_tokens": 527
                        }
                    }
                }),
                json!({
                    "type": "result",
                    "subtype": "success",
                    "uuid": "u-cl-res",
                    "session_id": "sess-att-dev",
                    "is_error": false,
                    "usage": {
                        "input_tokens": 10,
                        "cache_creation_input_tokens": 28_603,
                        "cache_read_input_tokens": 156_300,
                        "output_tokens": 4_254
                    },
                    "total_cost_usd": 0.42,
                    "modelUsage": {
                        "claude-opus-5-5": {
                            "canonicalModel": "claude-opus-5-5",
                            "contextWindow": 1_000_000
                        }
                    }
                }),
            ];
            let seqs =
                runtime.block_on(record_frames(&host, &mut norm, "att-dev", 1, 1, &frames))?;
            assert!(!seqs.is_empty(), "claude frames must persist public events");

            let mut mismatches = Vec::new();
            let sql_u = latest_usage_payload_sql(&db, "att-dev")?;
            if sql_u["usage"].get("context_used") != Some(&json!(40_606)) {
                mismatches.push(format!(
                    "claude SQL usage.context_used: got {:?}, want 40606 (payload={})",
                    sql_u["usage"].get("context_used"),
                    sql_u["usage"]
                ));
            }
            if sql_u["usage"]["input_tokens"] != json!(10) {
                mismatches.push(format!(
                    "claude SQL usage.input_tokens: got {}, want 10",
                    sql_u["usage"]["input_tokens"]
                ));
            }
            let (st, http) =
                runtime.block_on(http_req(&host, "GET", &format!("/v1/runs/{run}"), None))?;
            assert_eq!(st, 200);
            let dev = binding(&http, "developer")?;
            let want_ctx = json!({"used": 40_606, "limit": 1_000_000, "percent": 4});
            if dev["context"] != want_ctx {
                mismatches.push(format!(
                    "claude HTTP developer.context: got {}, want {want_ctx}",
                    dev["context"]
                ));
            }

            let mut pty1 = Pty::new(ROWS, COLS)?;
            let child1 = spawn_in(&pty1, dir.path(), home.path(), &["attach", &run], &[])?;
            let _ = pty::screen_until(&pty1, ROWS, COLS, WAIT, |s| s.contains("host 已连接"))?;
            let _ = pty::focus_role(&mut pty1, ROWS, COLS, "developer")?;
            let screen1 = wait_focus_context(&pty1, |s| {
                s.contains("聚焦 developer") && s.contains("/1000000)")
            })?;
            if let Err(why) = role_context_field(&screen1, "developer", "4% (40606/1000000)") {
                mismatches.push(format!("claude PTY: {why}"));
            }
            close_pty(child1);

            let mut pty2 = Pty::new(ROWS, COLS)?;
            let child2 = spawn_in(&pty2, dir.path(), home.path(), &["attach", &run], &[])?;
            let _ = pty::screen_until(&pty2, ROWS, COLS, WAIT, |s| s.contains("host 已连接"))?;
            let _ = pty::focus_role(&mut pty2, ROWS, COLS, "developer")?;
            let reconn = wait_focus_context(&pty2, |s| {
                s.contains("聚焦 developer") && s.contains("/1000000)")
            })?;
            if let Err(why) = role_context_field(&reconn, "developer", "4% (40606/1000000)") {
                mismatches.push(format!("claude reconnect PTY: {why}"));
            }
            close_pty(child2);

            assert!(
                mismatches.is_empty(),
                "Claude chain mismatches:\n{}",
                mismatches.join("\n---\n")
            );
            Ok(())
        })();
        assert!(runtime.block_on(host.shutdown()));
        outcome
    }

    /// CTXUSE-R-103: current 140+10+0 = 150, window 100, percent 150*100/100 = 150.
    /// Accounting input 200 + output 30 = 230 must not be the occupancy.
    /// Checked at SQL, HTTP, first PTY attach and reconnect. The field is the whole
    /// `上下文 150% (150/100)`, so a capped `100%` or a prefixed digit fails.
    #[test]
    fn ctxuse_r103_over_window_150_of_100_sql_http_and_both_pty_attaches() -> R {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()?;
        let dir = tmp_dir("over")?;
        let home = tmp_dir("over-home")?;
        let host = runtime.block_on(start_host(dir.path()))?;
        let outcome = (|| -> R {
            let run = runtime.block_on(start_run(&host, "ctxuse-over"))?;
            let db = dir.path().join(".hoh/state.db");
            let sha = "c".repeat(64);
            seed_sql(
                &db,
                &format!(
                    "INSERT INTO specs(spec_id,project_id,sha256,revision) VALUES('spec-ctx-over','{}','{sha}',1);\
                     UPDATE runs SET spec_id='spec-ctx-over' WHERE run_id='{run}';",
                    host.project_id
                ),
            )?;
            runtime.block_on(prepare_role(
                &host,
                &run,
                "task-over",
                "att-over",
                "developer",
                "claude",
                1,
            ))?;
            seed_sql(
                &db,
                "UPDATE attempts SET state='RUNNING', pid=4903, started_at='2026-12-15T00:00:00Z' \
                 WHERE attempt_id='att-over';",
            )?;
            let mut norm = admitted_normalizer(Mode::Claude, "claude-stream-json-v1", "2.1.346")?;
            let frames = [
                json!({
                    "type": "system",
                    "subtype": "init",
                    "uuid": "u-over-init",
                    "session_id": "sess-over"
                }),
                json!({
                    "type": "assistant",
                    "uuid": "u-over-a",
                    "session_id": "sess-over",
                    "parent_tool_use_id": null,
                    "message": {
                        "id": "msg-over",
                        "model": "claude-opus-5-5",
                        "role": "assistant",
                        "type": "message",
                        "content": [{"type": "text", "text": "over"}],
                        "usage": {
                            "input_tokens": 140,
                            "cache_creation_input_tokens": 10,
                            "cache_read_input_tokens": 0,
                            "output_tokens": 1
                        }
                    }
                }),
                json!({
                    "type": "result",
                    "subtype": "success",
                    "uuid": "u-over-r",
                    "session_id": "sess-over",
                    "is_error": false,
                    "usage": {"input_tokens": 200, "output_tokens": 30},
                    "modelUsage": {
                        "claude-opus-5-5": {
                            "canonicalModel": "claude-opus-5-5",
                            "contextWindow": 100
                        }
                    }
                }),
            ];
            let seqs =
                runtime.block_on(record_frames(&host, &mut norm, "att-over", 1, 1, &frames))?;
            assert!(!seqs.is_empty(), "over-window frames must persist");
            let mut mismatches = Vec::new();
            let sql_u = latest_usage_payload_sql(&db, "att-over")?;
            if sql_u["usage"].get("context_used") != Some(&json!(150)) {
                mismatches.push(format!(
                    "over SQL context_used: got {:?}, want 150",
                    sql_u["usage"].get("context_used")
                ));
            }
            if sql_u["usage"]["input_tokens"] != json!(200)
                || sql_u["usage"]["output_tokens"] != json!(30)
            {
                mismatches.push(format!(
                    "over SQL accounting: got input {} output {}, want 200 and 30 (sum 230, not occupancy)",
                    sql_u["usage"]["input_tokens"], sql_u["usage"]["output_tokens"]
                ));
            }
            let (st, http) =
                runtime.block_on(http_req(&host, "GET", &format!("/v1/runs/{run}"), None))?;
            assert_eq!(st, 200);
            let dev = binding(&http, "developer")?;
            let want_ctx = json!({"used": 150, "limit": 100, "percent": 150});
            if dev["context"] != want_ctx {
                mismatches.push(format!(
                    "over HTTP developer.context: got {}, want {want_ctx}",
                    dev["context"]
                ));
            }
            let mut pty1 = Pty::new(ROWS, COLS)?;
            let child1 = spawn_in(&pty1, dir.path(), home.path(), &["attach", &run], &[])?;
            let _ = pty::screen_until(&pty1, ROWS, COLS, WAIT, |s| s.contains("host 已连接"))?;
            let _ = pty::focus_role(&mut pty1, ROWS, COLS, "developer")?;
            let screen1 = wait_focus_context(&pty1, |s| {
                s.contains("聚焦 developer") && s.contains("(150/100)")
            })?;
            if let Err(why) = role_context_field(&screen1, "developer", "150% (150/100)") {
                mismatches.push(format!("over first attach: {why}"));
            }
            close_pty(child1);
            let mut pty2 = Pty::new(ROWS, COLS)?;
            let child2 = spawn_in(&pty2, dir.path(), home.path(), &["attach", &run], &[])?;
            let _ = pty::screen_until(&pty2, ROWS, COLS, WAIT, |s| s.contains("host 已连接"))?;
            let _ = pty::focus_role(&mut pty2, ROWS, COLS, "developer")?;
            let reconn = wait_focus_context(&pty2, |s| {
                s.contains("聚焦 developer") && s.contains("(150/100)")
            })?;
            if let Err(why) = role_context_field(&reconn, "developer", "150% (150/100)") {
                mismatches.push(format!("over reconnect: {why}"));
            }
            close_pty(child2);
            assert!(
                mismatches.is_empty(),
                "over-window chain mismatches:\n{}",
                mismatches.join("\n---\n")
            );
            Ok(())
        })();
        assert!(runtime.block_on(host.shutdown()));
        outcome
    }
}
