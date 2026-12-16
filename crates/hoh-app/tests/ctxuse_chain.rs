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

    fn display_col_of(line: &str, byte_idx: usize) -> usize {
        use unicode_width::UnicodeWidthChar as _;
        line[..byte_idx]
            .chars()
            .map(|ch| ch.width().unwrap_or(0))
            .sum()
    }

    fn slice_from_display_col(line: &str, target_col: usize) -> &str {
        use unicode_width::UnicodeWidthChar as _;
        let mut col = 0usize;
        for (byte_idx, ch) in line.char_indices() {
            if col >= target_col {
                return &line[byte_idx..];
            }
            col += ch.width().unwrap_or(0);
        }
        ""
    }

    /// Locate a current (non-historical) Focus panel header `聚焦 {role}` in `lines`, returning
    /// its `(row_index, display_column)`. Historical headers (`聚焦 {role} · 历史`) and inline
    /// prose never match.
    fn find_focus_panel_header(lines: &[&str], role: &str) -> Option<(usize, usize)> {
        let label = format!("聚焦 {role}");
        for (row_idx, line) in lines.iter().enumerate() {
            let trimmed = line.trim_end();
            let Some(prefix) = trimmed.strip_suffix(&label) else {
                continue;
            };
            if prefix.is_empty() || prefix.ends_with("  ") {
                return Some((row_idx, display_col_of(trimmed, prefix.len())));
            }
        }
        None
    }

    /// Read the Focus panel's own header `上下文 <value>` line directly below `聚焦 {role}` at
    /// `focus_col`, stopping before the cost line (`费用 `) or Focus body/boundaries.
    fn focus_panel_context_value(
        lines: &[&str],
        header_row: usize,
        focus_col: usize,
    ) -> Option<String> {
        const MAX_FOCUS_HEADER_ROWS: usize = 12;
        let end = (header_row + 1 + MAX_FOCUS_HEADER_ROWS).min(lines.len());
        for line in &lines[header_row + 1..end] {
            let pane = slice_from_display_col(line, focus_col).trim_end();
            if pane.is_empty()
                || pane.starts_with("费用 ")
                || pane.starts_with("Attempt 边界")
                || pane.starts_with("会话交接")
                || pane.starts_with("块 ")
                || pane.starts_with("聚焦 ")
            {
                break;
            }
            if let Some(val) = pane.strip_prefix("上下文 ") {
                return Some(val.to_owned());
            }
        }
        None
    }

    /// A Focus title drawn by the client: `聚焦 ` at column 0, or after a two-space
    /// pane pad. `聚焦 {role} · 历史` counts. `聚焦内容为空` has no space. A `选择聚焦 `
    /// prompt does not end in two spaces, so it is not a title.
    fn line_has_focus_title(line: &str) -> bool {
        let trimmed = line.trim_end();
        let Some(at) = trimmed.find("聚焦 ") else {
            return false;
        };
        let prefix = &trimmed[..at];
        prefix.is_empty() || prefix.ends_with("  ")
    }

    /// Rows whose text is allowed to carry an unfocused context reading.
    ///
    /// `TEAM_BAND_MIN_ROWS` is 30 (`crates/hoh-client/src/tui/app.rs:1318`); `plan_frame`
    /// shows the team band only at that height (`app.rs:6932`) and splits the frame at
    /// `app.rs:6946-6953` into top 1, team band, body, status_bar, editor 1, status 1.
    /// The binding row is written by `statusline.rs:831` into that status_bar, which
    /// sits directly above the editor (the second-to-last row). Walk upward from the
    /// editor and stop at the first line that is not a statusline fact, so a body or
    /// history copy stays outside the region.
    ///
    /// A shorter screen is a unit-test fragment, not a laid-out frame. The fragment
    /// is the candidate text; `statusline_activity_context` is what admits a row.
    fn activity_region_lines<'a>(lines: &'a [&str]) -> Vec<&'a str> {
        const TEAM_BAND_MIN_ROWS: usize = 30;
        if lines.len() < TEAM_BAND_MIN_ROWS {
            return lines.to_vec();
        }
        let editor_at = lines.len().saturating_sub(2);
        let mut region = Vec::new();
        let mut row = editor_at;
        while row > 0 {
            row -= 1;
            let trimmed = lines[row].trim_end();
            if trimmed.is_empty() {
                if region.is_empty() {
                    continue;
                }
                break;
            }
            if trimmed.starts_with("活动 ")
                || trimmed.starts_with("费用 ")
                || trimmed.starts_with("缺项 ")
                || trimmed.starts_with("导出 ")
            {
                region.push(lines[row]);
                continue;
            }
            break;
        }
        region.reverse();
        region
    }

    /// Statusline binding row (`crates/hoh-client/src/tui/statusline.rs:831`):
    /// `活动 {role} epoch {epoch} {agent}: {state} · ... · 上下文 {value}`,
    /// optional ` · 分析：...` suffix (`statusline.rs:833-835`).
    /// The line must start at column 0. The agent is one token. The value ends at
    /// the next ` · `.
    fn statusline_activity_context(lines: &[&str], role: &str) -> Option<String> {
        let prefix = format!("活动 {role} epoch ");
        for line in lines {
            let trimmed = line.trim_end();
            let Some(rest) = trimmed.strip_prefix(&prefix) else {
                continue;
            };
            let epoch_len = rest.chars().take_while(|ch| ch.is_ascii_digit()).count();
            if epoch_len == 0 {
                continue;
            }
            let after_epoch = &rest[epoch_len..];
            let Some(after_epoch) = after_epoch.strip_prefix(' ') else {
                continue;
            };
            let Some((agent, after_agent)) = after_epoch.split_once(':') else {
                continue;
            };
            if agent.is_empty() || agent.contains(' ') {
                continue;
            }
            let Some((_, after_ctx)) = after_agent.split_once(" · 上下文 ") else {
                continue;
            };
            let val = after_ctx
                .split_once(" · ")
                .map_or(after_ctx, |(head, _)| head)
                .trim_end();
            return Some(val.to_owned());
        }
        None
    }

    /// CTXUSE-R-102 / CTXUSE-R-202 / Amendment 8 J7.
    /// A focused screen is read only from that role's current Focus panel header.
    /// Any other Focus title (including `聚焦 {role} · 历史`) with no current panel
    /// for this role is a failure: history, another role's body, and analysis text
    /// are not a fallback. An unfocused screen reads only a statusline binding row
    /// inside the activity region.
    fn role_context_field(screen: &str, role: &str, exact: &str) -> Result<(), String> {
        let lines: Vec<&str> = screen.lines().collect();
        if let Some((row, col)) = find_focus_panel_header(&lines, role) {
            let Some(actual) = focus_panel_context_value(&lines, row, col) else {
                return Err(format!(
                    "Focus panel for {role} (row {row}, col {col}) has no header `上下文` line:\n{screen}"
                ));
            };
            if actual == exact {
                return Ok(());
            }
            return Err(format!(
                "Focus panel for {role} shows `上下文 {actual}`, want `上下文 {exact}`:\n{screen}"
            ));
        }
        if lines.iter().any(|line| line_has_focus_title(line)) {
            return Err(format!(
                "screen focuses a role but has no current Focus panel for {role}:\n{screen}"
            ));
        }
        if let Some(actual) = statusline_activity_context(&activity_region_lines(&lines), role) {
            if actual == exact {
                return Ok(());
            }
            return Err(format!(
                "activity line for {role} shows `上下文 {actual}`, want `上下文 {exact}`:\n{screen}"
            ));
        }
        Err(format!(
            "screen has no current Focus panel or statusline activity row for {role} carrying `上下文 {exact}`:\n{screen}"
        ))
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

    /// CTXUSE-R-202 / Amendment 5 E4: role_context_field binds the field to the named role's own
    /// Focus panel or activity line. Another role's line (decoy), left-pane history/timeline,
    /// historical Focus header, Focus body after cost, or digit/letter prefix must never pass.
    #[test]
    fn ctxuse_r202_role_context_field_rejects_other_role_history_and_body() {
        // Reviewer's other-role.log: focused reviewer wrong (112%), QA row right (12%).
        let other_role = "聚焦 reviewer\n上下文 112% (31506/258400)\n活动 qa epoch 2 pi · 上下文 12% (31506/258400)\n";
        assert!(
            role_context_field(other_role, "reviewer", "12% (31506/258400)").is_err(),
            "another role's activity row must never satisfy focused reviewer"
        );

        // Two-pane split decoy layout matching decoy-display.log (col 84 right pane).
        let pad = |left: &str, right: &str| {
            let spaces = 84usize.saturating_sub(left.len());
            format!("{left}{}{right}", " ".repeat(spaces))
        };
        let split_decoy = [
            pad("#3 run.created", "聚焦 developer"),
            pad("#11 question.asked", "上下文 14% (40606/1000000)"),
            pad(
                "#12 run.blocked",
                "活动 qa epoch 2 pi · 上下文 4% (40606/1000000)",
            ),
        ]
        .join("\n");
        assert!(
            role_context_field(&split_decoy, "developer", "4% (40606/1000000)").is_err(),
            "split-pane QA decoy row must not satisfy developer Focus panel"
        );

        // Left-pane timeline/history text must not satisfy right-pane Focus panel.
        let left_history = [
            pad("#3 run.created", "聚焦 reviewer"),
            pad("#4 上下文 12% (31506/258400)", "上下文 112% (31506/258400)"),
        ]
        .join("\n");
        assert!(
            role_context_field(&left_history, "reviewer", "12% (31506/258400)").is_err(),
            "left-pane timeline text must not satisfy right-pane Focus panel"
        );

        // Historical Focus panel (`聚焦 <role> · 历史`) must never satisfy current role context.
        let historical_focus = "聚焦 reviewer · 历史\n上下文 12% (31506/258400)\n";
        assert!(
            role_context_field(historical_focus, "reviewer", "12% (31506/258400)").is_err(),
            "historical Focus panel must not satisfy current role context"
        );

        // Body text after `费用 ` inside Focus panel must never satisfy Focus header context.
        let body_after_cost = "聚焦 reviewer\n上下文 未知（reviewer/codex，无用量）\n费用 $0.42\n上下文 12% (31506/258400)\n";
        assert!(
            role_context_field(body_after_cost, "reviewer", "12% (31506/258400)").is_err(),
            "body text after cost line must not satisfy Focus header context"
        );
        let body_without_header_ctx = "聚焦 reviewer\n费用 $0.42\n上下文 12% (31506/258400)\n";
        assert!(
            role_context_field(body_without_header_ctx, "reviewer", "12% (31506/258400)").is_err(),
            "body text after cost line must not satisfy when Focus header has no context line"
        );

        // Letter prefix and digit prefix must fail.
        let letter_prefix = "聚焦 reviewer\n上下文 x12% (31506/258400)\n";
        assert!(
            role_context_field(letter_prefix, "reviewer", "12% (31506/258400)").is_err(),
            "letter prefix must fail"
        );
        let digit_prefix = "聚焦 developer\n上下文 1150% (150/100)\n";
        assert!(
            role_context_field(digit_prefix, "developer", "150% (150/100)").is_err(),
            "digit prefix must fail"
        );

        // Activity row belonging to a different role must fail.
        let wrong_activity_role = "活动 qa epoch 1 pi: 运行中 · 上下文 15% (39714/258400)\n";
        assert!(
            role_context_field(wrong_activity_role, "reviewer", "15% (39714/258400)").is_err(),
            "qa activity row must not satisfy reviewer"
        );

        // Positive: real two-pane split Focus panel for reviewer.
        let real_split = [
            pad("#3 run.created", "聚焦 reviewer"),
            pad("#4 task.created", "sess-att-rev"),
            pad("#5 attempt.created", "epoch 1 · codex"),
            pad("#6 attempt.moved", "att-rev"),
            pad("#7 public.activity", "模型 gpt-5.3-codex"),
            pad("#8 public.activity", "活动 运行中"),
            pad("#9 public.activity", "最近活动 2026-12-15T00:00:00Z"),
            pad("#10 run.blocker_claimed", "上下文 12% (31506/258400)"),
            pad("#11 question.asked", "费用 $0.10"),
        ]
        .join("\n");
        assert!(
            role_context_field(&real_split, "reviewer", "12% (31506/258400)").is_ok(),
            "real split Focus panel must pass"
        );
        let activity_with_analysis =
            "活动 reviewer epoch 1 codex: 运行中 · 上下文 15% (39714/258400) · 分析：reading\n";
        assert!(
            role_context_field(activity_with_analysis, "reviewer", "15% (39714/258400)").is_ok(),
            "named role activity row with trailing analysis must pass"
        );
    }

    /// Amendment 5 E1 / CTXUSE-R-200 end-to-end chain (reviewer incomplete.log scenario):
    /// init("s") -> X("s", missing input_tokens) -> compact_boundary -> Y("s", 7+11+55=73) ->
    /// X'("s", 7+11+23=41) -> result("s", input=241, output=17, cost=0.625, window=100).
    /// Hand derivation: ("s", "X") was registered before compaction despite missing input_tokens;
    /// Y is the newest post-boundary main-loop message (7+11+55 = 73, 73*100/100 = 73%);
    /// X' carries already-seen ("s", "X") and must not overwrite Y.
    /// Expected at SQL, HTTP, first PTY attach, and reconnect: 73% (73/100).
    /// RED on 375f329a7 until Part A (producer E1 fix) lands: current producer outputs 41% (41/100).
    #[test]
    fn ctxuse_e1_incomplete_x_compaction_y_then_x_replay_sql_http_pty_and_reconnect() -> R {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()?;
        let dir = tmp_dir("e1i")?;
        let home = tmp_dir("e1i-h")?;
        let host = runtime.block_on(start_host(dir.path()))?;
        let outcome = (|| -> R {
            let run = runtime.block_on(start_run(&host, "ctxuse-e1-incomp"))?;
            let db = dir.path().join(".hoh/state.db");
            let sha = "d".repeat(64);
            seed_sql(
                &db,
                &format!(
                    "INSERT INTO specs(spec_id,project_id,sha256,revision) VALUES('spec-e1-inc','{}','{sha}',1);\
                     UPDATE runs SET spec_id='spec-e1-inc' WHERE run_id='{run}';",
                    host.project_id
                ),
            )?;
            runtime.block_on(prepare_role(
                &host,
                &run,
                "task-e1-inc",
                "att-e1-inc",
                "developer",
                "claude",
                1,
            ))?;
            seed_sql(
                &db,
                "UPDATE attempts SET state='RUNNING', pid=4904, started_at='2026-12-15T00:00:00Z' \
                 WHERE attempt_id='att-e1-inc';",
            )?;
            let mut norm = admitted_normalizer(Mode::Claude, "claude-stream-json-v1", "2.1.346")?;
            let frames = [
                json!({
                    "type": "system",
                    "subtype": "init",
                    "uuid": "start",
                    "session_id": "s",
                    "model": "init-model"
                }),
                json!({
                    "type": "assistant",
                    "uuid": "a1",
                    "parent_tool_use_id": null,
                    "session_id": "s",
                    "message": {
                        "id": "X",
                        "model": "claude-opus-5-5",
                        "content": [{"type": "text", "text": "old"}],
                        "usage": {
                            "cache_creation_input_tokens": 11,
                            "cache_read_input_tokens": 23,
                            "output_tokens": 2
                        }
                    }
                }),
                json!({
                    "type": "system",
                    "subtype": "compact_boundary",
                    "uuid": "boundary",
                    "session_id": "s"
                }),
                json!({
                    "type": "assistant",
                    "uuid": "b1",
                    "parent_tool_use_id": null,
                    "session_id": "s",
                    "message": {
                        "id": "Y",
                        "model": "claude-opus-5-5",
                        "content": [{"type": "text", "text": "new"}],
                        "usage": {
                            "input_tokens": 7,
                            "cache_creation_input_tokens": 11,
                            "cache_read_input_tokens": 55,
                            "output_tokens": 2
                        }
                    }
                }),
                json!({
                    "type": "assistant",
                    "uuid": "a2",
                    "parent_tool_use_id": null,
                    "session_id": "s",
                    "message": {
                        "id": "X",
                        "model": "claude-opus-5-5",
                        "content": [{"type": "text", "text": "old again"}],
                        "usage": {
                            "input_tokens": 7,
                            "cache_creation_input_tokens": 11,
                            "cache_read_input_tokens": 23,
                            "output_tokens": 2
                        }
                    }
                }),
                json!({
                    "type": "result",
                    "subtype": "success",
                    "is_error": false,
                    "uuid": "end",
                    "session_id": "s",
                    "usage": {"input_tokens": 241, "output_tokens": 17},
                    "total_cost_usd": 0.625,
                    "modelUsage": {
                        "claude-opus-5-5": {
                            "canonicalModel": "claude-opus-5-5",
                            "contextWindow": 100
                        }
                    }
                }),
            ];
            let seqs =
                runtime.block_on(record_frames(&host, &mut norm, "att-e1-inc", 1, 1, &frames))?;
            assert!(
                !seqs.is_empty(),
                "E1 incomplete-X chain frames must persist"
            );

            let mut mismatches = Vec::new();
            let sql_u = latest_usage_payload_sql(&db, "att-e1-inc")?;
            if sql_u["usage"].get("context_used") != Some(&json!(73)) {
                mismatches.push(format!(
                    "E1 incomplete-X SQL context_used: got {:?}, want 73 (payload={})",
                    sql_u["usage"].get("context_used"),
                    sql_u["usage"]
                ));
            }
            if sql_u["usage"]["input_tokens"] != json!(241)
                || sql_u["usage"]["output_tokens"] != json!(17)
            {
                mismatches.push(format!(
                    "E1 incomplete-X SQL accounting: got input {} output {}, want 241 and 17",
                    sql_u["usage"]["input_tokens"], sql_u["usage"]["output_tokens"]
                ));
            }
            let (st, http) =
                runtime.block_on(http_req(&host, "GET", &format!("/v1/runs/{run}"), None))?;
            assert_eq!(st, 200);
            let dev = binding(&http, "developer")?;
            let want_ctx = json!({"used": 73, "limit": 100, "percent": 73});
            if dev["context"] != want_ctx {
                mismatches.push(format!(
                    "E1 incomplete-X HTTP developer.context: got {}, want {want_ctx}",
                    dev["context"]
                ));
            }

            let mut pty1 = Pty::new(ROWS, COLS)?;
            let child1 = spawn_in(&pty1, dir.path(), home.path(), &["attach", &run], &[])?;
            let _ = pty::screen_until(&pty1, ROWS, COLS, WAIT, |s| s.contains("host 已连接"))?;
            let _ = pty::focus_role(&mut pty1, ROWS, COLS, "developer")?;
            let screen1 = wait_focus_context(&pty1, |s| {
                s.contains("聚焦 developer") && s.contains("费用 $")
            })?;
            if let Err(why) = role_context_field(&screen1, "developer", "73% (73/100)") {
                mismatches.push(format!("E1 incomplete-X first attach PTY: {why}"));
            }
            close_pty(child1);

            let mut pty2 = Pty::new(ROWS, COLS)?;
            let child2 = spawn_in(&pty2, dir.path(), home.path(), &["attach", &run], &[])?;
            let _ = pty::screen_until(&pty2, ROWS, COLS, WAIT, |s| s.contains("host 已连接"))?;
            let _ = pty::focus_role(&mut pty2, ROWS, COLS, "developer")?;
            let reconn = wait_focus_context(&pty2, |s| {
                s.contains("聚焦 developer") && s.contains("费用 $")
            })?;
            if let Err(why) = role_context_field(&reconn, "developer", "73% (73/100)") {
                mismatches.push(format!("E1 incomplete-X reconnect PTY: {why}"));
            }
            close_pty(child2);

            assert!(
                mismatches.is_empty(),
                "E1 incomplete-X compaction chain mismatches:\n{}",
                mismatches.join("\n---\n")
            );
            Ok(())
        })();
        assert!(runtime.block_on(host.shutdown()));
        outcome
    }

    /// Amendment 5 E1 / CTXUSE-R-203 end-to-end chain (foreign-session X -> own X):
    /// init("s") -> X("t", 7+11+55=73) -> X("s", 7+11+23=41) -> result("s", input=241, output=17,
    /// cost=0.625, window=100).
    /// Hand derivation: foreign X registers under ("t", "X"), never under ("s", "X"). Own X is the
    /// first appearance of ("s", "X") in established session "s" (7+11+23 = 41, 41*100/100 = 41%).
    /// Expected at SQL, HTTP, first PTY attach, and reconnect: 41% (41/100).
    /// RED on 375f329a7 until Part A (producer E1 fix) lands: current producer keys seen ids without
    /// session, so foreign X shadows own X and outputs context_used=null (missing_used).
    #[test]
    fn ctxuse_e1_foreign_session_x_then_own_x_sql_http_pty_and_reconnect() -> R {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()?;
        let dir = tmp_dir("e1f")?;
        let home = tmp_dir("e1f-h")?;
        let host = runtime.block_on(start_host(dir.path()))?;
        let outcome = (|| -> R {
            let run = runtime.block_on(start_run(&host, "ctxuse-e1-foreign"))?;
            let db = dir.path().join(".hoh/state.db");
            let sha = "e".repeat(64);
            seed_sql(
                &db,
                &format!(
                    "INSERT INTO specs(spec_id,project_id,sha256,revision) VALUES('spec-e1-for','{}','{sha}',1);\
                     UPDATE runs SET spec_id='spec-e1-for' WHERE run_id='{run}';",
                    host.project_id
                ),
            )?;
            runtime.block_on(prepare_role(
                &host,
                &run,
                "task-e1-for",
                "att-e1-for",
                "developer",
                "claude",
                1,
            ))?;
            seed_sql(
                &db,
                "UPDATE attempts SET state='RUNNING', pid=4905, started_at='2026-12-15T00:00:00Z' \
                 WHERE attempt_id='att-e1-for';",
            )?;
            let mut norm = admitted_normalizer(Mode::Claude, "claude-stream-json-v1", "2.1.346")?;
            let frames = [
                json!({
                    "type": "system",
                    "subtype": "init",
                    "uuid": "u-fs-init",
                    "session_id": "s",
                    "model": "init-model"
                }),
                json!({
                    "type": "assistant",
                    "uuid": "u-fs-foreign",
                    "parent_tool_use_id": null,
                    "session_id": "t",
                    "message": {
                        "id": "X",
                        "model": "claude-opus-5-5",
                        "content": [{"type": "text", "text": "foreign"}],
                        "usage": {
                            "input_tokens": 7,
                            "cache_creation_input_tokens": 11,
                            "cache_read_input_tokens": 55,
                            "output_tokens": 2
                        }
                    }
                }),
                json!({
                    "type": "assistant",
                    "uuid": "u-fs-own",
                    "parent_tool_use_id": null,
                    "session_id": "s",
                    "message": {
                        "id": "X",
                        "model": "claude-opus-5-5",
                        "content": [{"type": "text", "text": "own"}],
                        "usage": {
                            "input_tokens": 7,
                            "cache_creation_input_tokens": 11,
                            "cache_read_input_tokens": 23,
                            "output_tokens": 2
                        }
                    }
                }),
                json!({
                    "type": "result",
                    "subtype": "success",
                    "is_error": false,
                    "uuid": "u-fs-end",
                    "session_id": "s",
                    "usage": {"input_tokens": 241, "output_tokens": 17},
                    "total_cost_usd": 0.625,
                    "modelUsage": {
                        "claude-opus-5-5": {
                            "canonicalModel": "claude-opus-5-5",
                            "contextWindow": 100
                        }
                    }
                }),
            ];
            let seqs =
                runtime.block_on(record_frames(&host, &mut norm, "att-e1-for", 1, 1, &frames))?;
            assert!(!seqs.is_empty(), "E1 foreign-X chain frames must persist");

            let mut mismatches = Vec::new();
            let sql_u = latest_usage_payload_sql(&db, "att-e1-for")?;
            if sql_u["usage"].get("context_used") != Some(&json!(41)) {
                mismatches.push(format!(
                    "E1 foreign-X SQL context_used: got {:?}, want 41 (payload={})",
                    sql_u["usage"].get("context_used"),
                    sql_u["usage"]
                ));
            }
            if sql_u["usage"]["input_tokens"] != json!(241)
                || sql_u["usage"]["output_tokens"] != json!(17)
            {
                mismatches.push(format!(
                    "E1 foreign-X SQL accounting: got input {} output {}, want 241 and 17",
                    sql_u["usage"]["input_tokens"], sql_u["usage"]["output_tokens"]
                ));
            }
            let (st, http) =
                runtime.block_on(http_req(&host, "GET", &format!("/v1/runs/{run}"), None))?;
            assert_eq!(st, 200);
            let dev = binding(&http, "developer")?;
            let want_ctx = json!({"used": 41, "limit": 100, "percent": 41});
            if dev["context"] != want_ctx {
                mismatches.push(format!(
                    "E1 foreign-X HTTP developer.context: got {}, want {want_ctx}",
                    dev["context"]
                ));
            }

            let mut pty1 = Pty::new(ROWS, COLS)?;
            let child1 = spawn_in(&pty1, dir.path(), home.path(), &["attach", &run], &[])?;
            let _ = pty::screen_until(&pty1, ROWS, COLS, WAIT, |s| s.contains("host 已连接"))?;
            let _ = pty::focus_role(&mut pty1, ROWS, COLS, "developer")?;
            let screen1 = wait_focus_context(&pty1, |s| {
                s.contains("聚焦 developer") && s.contains("费用 $")
            })?;
            if let Err(why) = role_context_field(&screen1, "developer", "41% (41/100)") {
                mismatches.push(format!("E1 foreign-X first attach PTY: {why}"));
            }
            close_pty(child1);

            let mut pty2 = Pty::new(ROWS, COLS)?;
            let child2 = spawn_in(&pty2, dir.path(), home.path(), &["attach", &run], &[])?;
            let _ = pty::screen_until(&pty2, ROWS, COLS, WAIT, |s| s.contains("host 已连接"))?;
            let _ = pty::focus_role(&mut pty2, ROWS, COLS, "developer")?;
            let reconn = wait_focus_context(&pty2, |s| {
                s.contains("聚焦 developer") && s.contains("费用 $")
            })?;
            if let Err(why) = role_context_field(&reconn, "developer", "41% (41/100)") {
                mismatches.push(format!("E1 foreign-X reconnect PTY: {why}"));
            }
            close_pty(child2);

            assert!(
                mismatches.is_empty(),
                "E1 foreign-session X chain mismatches:\n{}",
                mismatches.join("\n---\n")
            );
            Ok(())
        })();
        assert!(runtime.block_on(host.shutdown()));
        outcome
    }

    /// CTXUSE-R-303 / Amendment 8 J7. The right value 71% (89/125) sits only in a history Focus
    /// panel, a history column, another role's body, or analysis text after two spaces. Each
    /// screen also carries a wrong current value. The reading on 1ad86d466 accepts the right
    /// value from those decoys (history-displays.txt, displays.txt, own_history.log).
    #[test]
    fn ctxuse_j7_terminal_reading_rejects_history_and_body_decoys() {
        let right = "71% (89/125)";
        let history_panel = "\
聚焦 developer · 历史
上下文 171% (89/125)
费用 $0.38
块 1
活动 developer epoch 1 · 上下文 71% (89/125)
";
        let history_column = "\
#23  活动 developer epoch 1 claude · 上下文 71% (89/125)
聚焦 developer · 历史
上下文 171% (89/125)
";
        let other_body = "\
聚焦 qa
上下文 29% (37/125)
费用 $0.38
块 1
活动 developer epoch 1 claude · 上下文 71% (89/125)
";
        let analysis = "\
上下文 29% (37/125)
活动 qa epoch 2 pi · 分析：x  活动 developer epoch 1 claude · 上下文 71% (89/125)
";
        let mut accepted = Vec::new();
        for (label, screen) in [
            ("history_focus_panel", history_panel),
            ("history_column", history_column),
            ("other_role_body", other_body),
            ("analysis_two_spaces", analysis),
        ] {
            if role_context_field(screen, "developer", right).is_ok() {
                accepted.push(label);
            }
        }
        assert!(
            accepted.is_empty(),
            "terminal reading accepted a decoy value: {accepted:?}"
        );
        assert!(
            role_context_field(
                "聚焦 developer\n上下文 71% (89/125)\n费用 $0.38\n",
                "developer",
                right
            )
            .is_ok(),
            "a current Focus header must still match"
        );
        assert!(
            role_context_field(
                "活动 developer epoch 1 claude: 运行中 · 上下文 71% (89/125)\n",
                "developer",
                right
            )
            .is_ok(),
            "an unfocused statusline activity row must still match"
        );
    }

    /// Amendment 8 J6c lock: the reviewer's eight real-host chain cases (chain-probe.rs).
    /// SQL, getRun over HTTP, the first PTY attach and a reconnect. Percents are hand literals
    /// from derivation.md (29, 71, 150), not a division performed here.
    #[test]
    fn ctxuse_j6c_eight_host_chain_cases_sql_http_pty_and_reconnect() -> R {
        let rows: Vec<Value> = serde_json::from_str(include_str!(
            "public_streams_live/judge/fix3_hand_cases.json"
        ))?;
        let host_cases = [
            (
                "R200",
                json!({"used": 89, "limit": 125, "percent": 71}),
                "71% (89/125)",
            ),
            (
                "R203",
                json!({"used": 37, "limit": 125, "percent": 29}),
                "29% (37/125)",
            ),
            ("G1", Value::Null, "未知（developer/claude，缺已用量）"),
            (
                "G2_foreign",
                Value::Null,
                "未知（developer/claude，缺已用量）",
            ),
            (
                "G5_extra",
                Value::Null,
                "未知（developer/claude，缺已用量）",
            ),
            (
                "absent_to_named",
                json!({"used": 89, "limit": 125, "percent": 71}),
                "71% (89/125)",
            ),
            ("R205", Value::Null, "未知（developer/claude，缺已用量）"),
            (
                "uncapped",
                json!({"used": 188, "limit": 125, "percent": 150}),
                "150% (188/125)",
            ),
        ];
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()?;
        let mut bad = Vec::new();
        for (label, http_ctx, screen_text) in host_cases {
            let row = rows
                .iter()
                .find(|row| row["case"] == label)
                .ok_or_else(|| format!("missing hand case {label}"))
                .map_err(|err| -> Box<dyn std::error::Error> { err.into() })?;
            let frames = row["frames"]
                .as_array()
                .ok_or_else(|| format!("{label}: frames"))
                .map_err(|err| -> Box<dyn std::error::Error> { err.into() })?;
            let dir = tmp_dir("j6c")?;
            let home = tmp_dir("j6ch")?;
            let host = runtime.block_on(start_host(dir.path()))?;
            let outcome = (|| -> R {
                let run = runtime.block_on(start_run(&host, "j6c"))?;
                let db = dir.path().join(".hoh/state.db");
                let sha = "e".repeat(64);
                seed_sql(
                    &db,
                    &format!(
                        "INSERT INTO specs(spec_id,project_id,sha256,revision) VALUES('spec-j6c','{}','{sha}',1);\
                         UPDATE runs SET spec_id='spec-j6c' WHERE run_id='{run}';",
                        host.project_id
                    ),
                )?;
                runtime.block_on(prepare_role(
                    &host,
                    &run,
                    "task-j6c",
                    "att-j6c",
                    "developer",
                    "claude",
                    1,
                ))?;
                seed_sql(
                    &db,
                    "UPDATE attempts SET state='RUNNING', pid=4904, started_at='2026-12-15T00:00:00Z' \
                     WHERE attempt_id='att-j6c';",
                )?;
                let mut norm =
                    admitted_normalizer(Mode::Claude, "claude-stream-json-v1", "2.1.346")?;
                runtime.block_on(record_frames(&host, &mut norm, "att-j6c", 1, 1, frames))?;
                let payload = latest_usage_payload_sql(&db, "att-j6c")?;
                let want_usage = json!({
                    "input_tokens": 271,
                    "output_tokens": 19,
                    "total_tokens": null,
                    "cost_usd": 0.375,
                    "context_used": row["expected"],
                    "context_limit": 125,
                });
                if payload["usage"] != want_usage {
                    bad.push(format!(
                        "{label} SQL usage: got {} want {want_usage}",
                        payload["usage"]
                    ));
                }
                let (status, http) =
                    runtime.block_on(http_req(&host, "GET", &format!("/v1/runs/{run}"), None))?;
                assert_eq!(status, 200, "{label} getRun");
                let dev = binding(&http, "developer")?;
                if dev["context"] != http_ctx {
                    bad.push(format!(
                        "{label} HTTP context: got {} want {http_ctx}",
                        dev["context"]
                    ));
                }
                if http_ctx.is_null() && dev["context_unknown_reason"] != "missing_used" {
                    bad.push(format!(
                        "{label} HTTP context_unknown_reason: got {}",
                        dev["context_unknown_reason"]
                    ));
                }
                if dev["resolved_model"] != "m" || payload["model"] != "m" {
                    bad.push(format!(
                        "{label} model: http {} sql {}",
                        dev["resolved_model"], payload["model"]
                    ));
                }
                for pass in ["first", "reconnect"] {
                    let mut term = Pty::new(ROWS, COLS)?;
                    let child = spawn_in(&term, dir.path(), home.path(), &["attach", &run], &[])?;
                    let got = (|| -> R<String> {
                        let _ = pty::screen_until(&term, ROWS, COLS, WAIT, |screen| {
                            screen.contains("host 已连接")
                        })?;
                        let _ = pty::focus_role(&mut term, ROWS, COLS, "developer")?;
                        wait_focus_context(&term, |screen| {
                            screen.contains("聚焦 developer") && screen.contains("费用 $")
                        })
                    })();
                    close_pty(child);
                    match got {
                        Ok(screen) => {
                            if let Err(why) = role_context_field(&screen, "developer", screen_text)
                            {
                                bad.push(format!("{label} PTY {pass}: {why}"));
                            }
                        }
                        Err(why) => bad.push(format!("{label} PTY {pass}: {why}")),
                    }
                }
                Ok(())
            })();
            assert!(runtime.block_on(host.shutdown()));
            if let Err(why) = outcome {
                bad.push(format!("{label} host: {why}"));
            }
        }
        assert!(
            bad.is_empty(),
            "J6c host chain mismatches:\n{}",
            bad.join("\n---\n")
        );
        Ok(())
    }

    /// CTXUSE-R-403 / R-404 / Amendment 9 J11. Round-4 decoys on a 32×140 screen, the chain
    /// size (`ROWS`/`COLS`). The detail pane is 56 columns, so its text starts at column 84
    /// (`app.rs` `columns` and `plan_frame`). Focus is not the Workspace, so the team band is
    /// empty (`team_band_lines`) and the header block starts at row 1. With an attempt id and
    /// no analysis line, `上下文` is the 8th header field, screen row 8
    /// (`focus_items` then `focus_header_lines`). These screens put that semantic decoy on
    /// those rows. The reviewer's own row numbers are not the client's.
    #[test]
    fn ctxuse_r403_j11_round4_decoys_follow_the_panel_table() {
        let exact = "66% (53/80)";
        let good = "上下文 66% (53/80)";
        let bad = "上下文 166% (53/80)";
        let activity =
            "活动 developer epoch 1 claude: 空闲 · 最近活动 未知 · 模型 m · 上下文 66% (53/80)";
        let pane = |text: &str| format!("{}{text}", " ".repeat(84));
        let mut lines = vec![String::new(); 32];
        lines[0] = "Run".to_owned();
        lines[30] = ">".to_owned();
        lines[31] = "host 已连接".to_owned();
        let frame = |puts: &[(usize, String)]| {
            let mut rows = lines.clone();
            for (index, text) in puts {
                rows[*index] = text.clone();
            }
            rows.join("\n")
        };
        let legal = frame(&[
            (1, pane("聚焦 developer")),
            (2, pane("sess-dev")),
            (3, pane("epoch 1 · claude")),
            (4, pane("att-dev")),
            (5, pane("模型 m")),
            (6, pane("活动 空闲")),
            (7, pane("最近活动 未知")),
            (8, pane(good)),
            (9, pane("费用 $0.25")),
        ]);
        let another = frame(&[
            (1, pane("聚焦 developer")),
            (8, pane(bad)),
            (9, pane("费用 $0.25")),
            (11, pane("聚焦 qa")),
            (12, pane(good)),
        ]);
        let other_body = frame(&[
            (1, pane("聚焦 developer · 历史")),
            (8, pane(bad)),
            (11, pane("聚焦 developer")),
            (12, pane(good)),
        ]);
        let scrollback = frame(&[
            (1, "聚焦 developer".to_owned()),
            (2, good.to_owned()),
            (8, pane(bad)),
        ]);
        let wrapped_title = frame(&[
            (1, pane("分析：旧记录折到下一行")),
            (2, pane("聚焦 developer")),
            (3, pane(good)),
            (8, pane(bad)),
        ]);
        // Rows between the title and the early good field stay non-empty, so the
        // text search reaches that field. The computed context row still holds the
        // bad value.
        let wrapped_value = frame(&[
            (1, pane("聚焦 developer")),
            (2, pane("sess-dev")),
            (3, pane("epoch 1 · claude")),
            (4, pane("att-dev")),
            (5, pane(good)),
            (6, pane("活动 空闲")),
            (7, pane("最近活动 未知")),
            (8, pane(bad)),
            (9, pane("费用 $0.25")),
        ]);
        let focused_missing = frame(&[(1, pane("选择聚焦 developer")), (29, activity.to_owned())]);
        let short_history = format!("# 最近历史\n{activity}\n{bad}\n>\nhost 已连接");
        let status_page = frame(&[(12, activity.to_owned()), (29, "常规状态".to_owned())]);
        let mut missed = Vec::new();
        for (name, screen, expect) in [
            ("another_panel", another, false),
            ("other_body", other_body, false),
            ("scrollback", scrollback, false),
            ("wrapped_title", wrapped_title, false),
            ("wrapped_value", wrapped_value, false),
            ("focused_missing", focused_missing, false),
            ("short_history", short_history, false),
            ("activity_on_status_page", status_page, true),
            ("current_control", legal, true),
        ] {
            let got = role_context_field(&screen, "developer", exact).is_ok();
            if got != expect {
                missed.push(name);
            }
        }
        assert!(
            missed.is_empty(),
            "round-4 panel decisions on a 140-column screen: {missed:?}"
        );
    }
}
