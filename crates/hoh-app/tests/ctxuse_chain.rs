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

    /// Chain geometry (`ctxuse_chain::ROWS`/`COLS` = 32×140). Detail pane x is 84
    /// (app.rs `columns` and `plan_frame`, detail width 56). The top bar
    /// occupies row 0. `team_band_lines` reserves no band outside the
    /// Workspace, even above `TEAM_BAND_MIN_ROWS`.
    const CHAIN_COLS: usize = 140;
    const DETAIL_X: usize = 84;
    const _: () = assert!(DETAIL_X + 56 == CHAIN_COLS);
    const HEADER_ROW: usize = 1;
    // app.rs plan_frame, draw_status_page and render_statusline_rows,
    // statusline.rs render_factual_lines and MAX_FACT_LINES.
    // This fixture opens Status from Focus (no Workspace band). On 32x140 the
    // standard bar has one row, followed by the editor and connection status.
    const BAR_START: usize = 29;
    const EDITOR: usize = 30;

    #[derive(Clone, Copy)]
    enum View<'a> {
        Focus { role: &'a str },
        StatusPage { role: &'a str },
        Statusline { role: &'a str },
    }
    use View::*;

    fn pane_text(line: &str) -> &str {
        slice_from_display_col(line, DETAIL_X).trim_end()
    }

    /// app.rs focus_items and focus_body, app/viewport.rs Descriptor::line.
    /// The body starts with a caption or a block summary with an optional selection marker.
    /// Only the first row matters. A wrapped summary may contain any text.
    fn focus_body_start(row: &str) -> bool {
        if matches!(
            row,
            "" | "当前 Attempt 未解析"
                | "更早内容未载入 · PageUp"
                | "较新内容未载入 · PageDown"
                | "Attempt 边界"
                | "会话交接"
                | "内容已变更，等待刷新"
        ) || row.starts_with("未能读取：")
            || row.starts_with("块 ")
        {
            return true;
        }
        row.strip_prefix("> ")
            .unwrap_or(row)
            .strip_prefix('#')
            .and_then(|s| s.split_once(' '))
            .is_some_and(|(seq, block)| seq.parse::<u64>().is_ok() && !block.is_empty())
    }

    /// app.rs focus_items and statusline.rs focus_header_lines. An analysis
    /// continuation can imitate all three trailing fields, including cost.
    fn focus_header_context<'a>(lines: &[&'a str], role: &str) -> Result<&'a str, String> {
        let mut fields = lines[HEADER_ROW..BAR_START]
            .iter()
            .map(|s| pane_text(s))
            .peekable();
        let header = fields.next().ok_or("missing Focus title")?;
        if header.is_empty() {
            return Err("missing Focus title".into());
        }
        if header.contains("· 历史") {
            return Err("historical Focus title".into());
        }
        if header != format!("聚焦 {role}") {
            return Err("wrong Focus role".into());
        }
        let session = fields.next().ok_or("missing Focus session")?;
        if session.is_empty() || session.starts_with("模型 ") || session.starts_with("epoch ") {
            return Err("missing Focus session".into());
        }
        let epoch = fields
            .next()
            .and_then(|s| s.strip_prefix("epoch "))
            .and_then(|s| s.split_once(" · "));
        if !epoch.is_some_and(|(n, agent)| n.parse::<u64>().is_ok() && !agent.is_empty()) {
            return Err("invalid Focus epoch".into());
        }
        if fields
            .peek()
            .is_some_and(|s| !s.starts_with("模型 ") && *s != "已移除")
        {
            let attempt = fields.next().ok_or("missing Focus attempt")?;
            if attempt.is_empty() {
                return Err("missing Focus attempt".into());
            }
        }
        fields.next_if_eq(&"已移除");
        let field = |s: Option<&'a str>, prefix: &str| {
            s.and_then(|s| s.strip_prefix(prefix))
                .filter(|s| !s.is_empty())
        };
        field(fields.next(), "模型 ").ok_or("missing Focus model")?;
        field(fields.next(), "活动 ").ok_or("missing Focus activity")?;
        fields.next_if(|s| s.starts_with("分析："));
        field(fields.next(), "最近活动 ").ok_or("missing recent activity")?;
        let value = field(fields.next(), "上下文 ").ok_or("missing Focus context")?;
        field(fields.next(), "费用 ").ok_or("wrapped Focus field")?;
        let next = fields.next().ok_or("missing Focus body boundary")?;
        if ["最近活动 ", "上下文 ", "费用 "]
            .iter()
            .any(|prefix| next.starts_with(prefix))
        {
            return Err("forged Focus header".into());
        }
        if !focus_body_start(next) {
            return Err("missing Focus body boundary".into());
        }
        Ok(value)
    }

    /// Status page binding row from statusline.rs `status_page_facts`.
    /// `活动 {role} epoch {epoch} {agent}: {state} · ... · 上下文 {value}`,
    /// optional ` · 分析：...` suffix.
    /// The line must start at column 0. The agent is one token. The value ends at
    /// the next ` · `.
    fn status_page_activity_context<'a>(lines: &[&'a str], role: &str) -> Option<&'a str> {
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
            let facts = after_agent
                .split_once(" · 分析：")
                .map_or(after_agent, |(facts, _)| facts);
            let Some((_, after_ctx)) = facts.split_once(" · 上下文 ") else {
                continue;
            };
            let val = after_ctx
                .split_once(" · ")
                .map_or(after_ctx, |(head, _)| head)
                .trim_end();
            return Some(val);
        }
        None
    }

    /// statusline.rs render_factual_lines packs complete optional_token fields
    /// with Icon::Bar, moving overflow to a second row (MAX_FACT_LINES).
    /// In this 140-column fixture all mandatory fields fit on the first row.
    /// Read from the editor up so a one-row bar never borrows a body token.
    fn custom_context<'a>(rows: &[&'a str], role: &str) -> Option<&'a str> {
        let mandatory = |line: &str| {
            line.split(" │ ").nth(3).is_some_and(|s| {
                s.starts_with("blocked=") && s.contains(" open=") && s.contains(" reopened=")
            })
        };
        let bar = if mandatory(rows[1]) {
            &rows[1..]
        } else if mandatory(rows[0]) {
            rows
        } else {
            return None;
        };
        // app.rs focus_identity -> render_statusline_rows supplies one FocusId
        // to both fields. Only agent names the role. context_label supplies
        // the entire value including the counts or explicit unknown reason.
        let mut bound = false;
        let mut context = None;
        for (index, row) in bar.iter().enumerate() {
            let tokens = row.trim_end().strip_prefix(' ')?.split(" │ ");
            // Skip mode, phase/task, accepted and blocked on the first row.
            for token in tokens.skip(if index == 0 { 4 } else { 0 }) {
                if let Some(agent) = token.strip_prefix("agent ") {
                    let (name, runtime) = agent.split_once('/')?;
                    if bound || name != role || runtime.is_empty() {
                        return None;
                    }
                    bound = true;
                } else if let Some(value) = token.strip_prefix("context ")
                    && (value.is_empty() || context.replace(value).is_some())
                {
                    return None;
                }
            }
        }
        context.filter(|_| bound)
    }

    /// The caller selected a view before capturing the screen. No field
    /// or missing field on that screen can select another view.
    fn role_context_field(screen: &str, view: View<'_>, exact: &str) -> Result<(), String> {
        use unicode_width::UnicodeWidthStr;
        let lines: Vec<_> = screen.lines().collect();
        if lines.len() != usize::from(ROWS) || lines.iter().any(|s| s.width() > CHAIN_COLS) {
            return Err("wrong terminal geometry".into());
        }
        let (actual, role, field) = match view {
            Focus { role } => (focus_header_context(&lines, role)?, role, "Focus"),
            StatusPage { role } => (
                status_page_activity_context(&lines[HEADER_ROW..BAR_START], role)
                    .ok_or("missing role activity")?,
                role,
                "activity",
            ),
            Statusline { role } => (
                custom_context(&lines[EDITOR - 2..EDITOR], role)
                    .ok_or("missing statusline context for role")?,
                role,
                "statusline",
            ),
        };
        if actual == exact {
            Ok(())
        } else {
            Err(format!(
                "wrong {field} context\n{role}: {actual}, want {exact}"
            ))
        }
    }

    /// A 32×140 frame. `context_line` is the pane's `上下文` row when `activity` is absent.
    /// An activity line is drawn at body row 12 and the header pane stays empty.
    fn laid_out(role: &str, context_line: &str, activity: Option<&str>) -> String {
        let pane = |text: &str| format!("{}{text}", " ".repeat(DETAIL_X));
        let mut rows = vec![String::new(); 32];
        rows[0] = "Run".to_owned();
        rows[30] = ">".to_owned();
        rows[31] = "host 已连接".to_owned();
        if let Some(line) = activity {
            rows[12] = line.to_owned();
        } else {
            rows[1] = pane(&format!("聚焦 {role}"));
            rows[2] = pane("sess");
            rows[3] = pane("epoch 1 · agent");
            rows[4] = pane("att");
            rows[5] = pane("模型 m");
            rows[6] = pane("活动 运行中");
            rows[7] = pane("最近活动 未知");
            rows[8] = pane(context_line);
            rows[9] = pane("费用 $0.10");
        }
        rows.join("\n")
    }

    #[test]
    fn ctxuse_r102_context_field_rejects_prefixed_percent() {
        let prefixed = laid_out("reviewer", "上下文 112% (31506/258400)", None);
        assert!(
            role_context_field(&prefixed, Focus { role: "reviewer" }, "12% (31506/258400)")
                .is_err(),
            "a leading digit must not satisfy 12%"
        );
        let exact = laid_out("reviewer", "上下文 12% (31506/258400)", None);
        assert!(
            role_context_field(&exact, Focus { role: "reviewer" }, "12% (31506/258400)").is_ok()
        );
        let activity = laid_out(
            "reviewer",
            "",
            Some("活动 reviewer epoch 1 codex: 运行中 · 上下文 15% (39714/258400)"),
        );
        assert!(
            role_context_field(
                &activity,
                StatusPage { role: "reviewer" },
                "15% (39714/258400)"
            )
            .is_ok()
        );
        let activity_bad = laid_out(
            "reviewer",
            "",
            Some("活动 reviewer epoch 1 codex: 运行中 · 上下文 115% (39714/258400)"),
        );
        assert!(
            role_context_field(
                &activity_bad,
                StatusPage { role: "reviewer" },
                "15% (39714/258400)"
            )
            .is_err()
        );
        let claude_bad = laid_out("developer", "上下文 14% (40606/1000000)", None);
        assert!(
            role_context_field(
                &claude_bad,
                Focus { role: "developer" },
                "4% (40606/1000000)"
            )
            .is_err()
        );
    }

    // Bind the bar to the same focus as the detail pane. optional_token emits
    // role/agent separately from context, so explicitly request both in that order.
    fn custom_statusline(terminal: &mut Pty) -> R {
        terminal.send(b"/statusline custom agent context\r")?;
        pty::screen_until(terminal, ROWS, COLS, WAIT, |s| {
            s.contains("状态行已切换：custom")
        })?;
        Ok(())
    }

    fn check_custom_bar(
        screen: &str,
        stage: &str,
        role: &str,
        exact: &str,
        mismatches: &mut Vec<String>,
    ) {
        if let Err(why) = role_context_field(screen, Statusline { role }, exact) {
            let bar: Vec<_> = screen.lines().take(EDITOR).skip(EDITOR - 2).collect();
            mismatches.push(format!("{stage} statusline: {why} ({bar:?})"));
        }
    }

    fn close_pty(mut child: pty::Hoh) {
        let _ = signal(&child, Signal::TERM);
        let _ = exit_within(&mut child, Duration::from_secs(5));
    }

    /// T11S2D5-R-105 (g) Codex chain: frame 9 (12%, today 97%) then frame 13 (15%, today 153%)
    /// checked at SQL, HTTP getRun, live PTY Focus, and a second client reconnect.
    #[test]
    fn ctxuse_chain_codex_frames_9_and_13_sql_http_pty_and_reconnect() -> R {
        codex_chain(false)
    }

    #[test]
    fn ctxuse_r403_j11_layout_pin_matches_client_drawing_code() -> R {
        codex_chain(true)
    }

    fn codex_chain(pin: bool) -> R {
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
            if !pin {
                custom_statusline(&mut pty1)?;
            }
            let _ = pty::focus_role(&mut pty1, ROWS, COLS, "reviewer")?;
            let screen9 = wait_focus_context(&pty1, |s| {
                s.contains("聚焦 reviewer") && s.contains("/258400)")
            })?;
            if let Err(why) =
                role_context_field(&screen9, Focus { role: "reviewer" }, "12% (31506/258400)")
            {
                mismatches.push(format!("frame9 PTY: {why}"));
            }
            if !pin {
                check_custom_bar(
                    &screen9,
                    "frame9",
                    "reviewer",
                    "12% (31506/258400)",
                    &mut mismatches,
                );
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
            if let Err(why) =
                role_context_field(&screen13, Focus { role: "reviewer" }, "15% (39714/258400)")
            {
                mismatches.push(format!("frame13 PTY: {why}"));
            }
            if !pin {
                check_custom_bar(
                    &screen13,
                    "frame13",
                    "reviewer",
                    "15% (39714/258400)",
                    &mut mismatches,
                );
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
            if let Err(why) =
                role_context_field(&reconn, Focus { role: "reviewer" }, "15% (39714/258400)")
            {
                mismatches.push(format!("reconnect PTY: {why}"));
            }
            if !pin {
                check_custom_bar(
                    &reconn,
                    "reconnect",
                    "reviewer",
                    "15% (39714/258400)",
                    &mut mismatches,
                );
            }
            if pin {
                pin_layout(&mut pty2, &reconn)?;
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
            custom_statusline(&mut pty1)?;
            let _ = pty::focus_role(&mut pty1, ROWS, COLS, "developer")?;
            let screen1 = wait_focus_context(&pty1, |s| {
                s.contains("聚焦 developer") && s.contains("/1000000)")
            })?;
            if let Err(why) =
                role_context_field(&screen1, Focus { role: "developer" }, "4% (40606/1000000)")
            {
                mismatches.push(format!("claude PTY: {why}"));
            }
            check_custom_bar(
                &screen1,
                "claude",
                "developer",
                "4% (40606/1000000)",
                &mut mismatches,
            );
            close_pty(child1);

            let mut pty2 = Pty::new(ROWS, COLS)?;
            let child2 = spawn_in(&pty2, dir.path(), home.path(), &["attach", &run], &[])?;
            let _ = pty::screen_until(&pty2, ROWS, COLS, WAIT, |s| s.contains("host 已连接"))?;
            let _ = pty::focus_role(&mut pty2, ROWS, COLS, "developer")?;
            let reconn = wait_focus_context(&pty2, |s| {
                s.contains("聚焦 developer") && s.contains("/1000000)")
            })?;
            if let Err(why) =
                role_context_field(&reconn, Focus { role: "developer" }, "4% (40606/1000000)")
            {
                mismatches.push(format!("claude reconnect PTY: {why}"));
            }
            check_custom_bar(
                &reconn,
                "claude reconnect",
                "developer",
                "4% (40606/1000000)",
                &mut mismatches,
            );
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
            if let Err(why) =
                role_context_field(&screen1, Focus { role: "developer" }, "150% (150/100)")
            {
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
            if let Err(why) =
                role_context_field(&reconn, Focus { role: "developer" }, "150% (150/100)")
            {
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
        // 31506/258400 = 12%, 40606/1000000 = 4%. Change just the current
        // field (or the title) with the decoy kept fixed in both screens.
        let reviewer = "12% (31506/258400)";
        let developer = "4% (40606/1000000)";
        let pad = split_line;
        let mut failures = Vec::new();
        let mut reject = |case, screen: String, role: &str, value: &str, why| {
            check_focus_control(&screen, role, value, why);
            check_decoy(
                &mut failures,
                case,
                &screen,
                role_context_field(&screen, Focus { role }, value),
                why,
            );
        };
        let mut other = focus_rows("reviewer", reviewer);
        other[12] = "活动 qa epoch 2 pi · 上下文 12% (31506/258400)".into();
        other[8] = pad("", "上下文 112% (31506/258400)");
        reject(
            "other_role",
            other.join("\n"),
            "reviewer",
            reviewer,
            "wrong Focus context",
        );

        let mut split = focus_rows("developer", developer);
        split[1] = pad("#3 run.created", "聚焦 developer");
        split[12] = pad(
            "#12 run.blocked",
            "活动 qa epoch 2 pi · 上下文 4% (40606/1000000)",
        );
        split[8] = pad("#11 question.asked", "上下文 14% (40606/1000000)");
        reject(
            "split_decoy",
            split.join("\n"),
            "developer",
            developer,
            "wrong Focus context",
        );

        let mut left = focus_rows("reviewer", reviewer);
        left[1] = pad("#3 run.created", "聚焦 reviewer");
        left[8] = pad("#4 上下文 12% (31506/258400)", "上下文 112% (31506/258400)");
        reject(
            "left_history",
            left.join("\n"),
            "reviewer",
            reviewer,
            "wrong Focus context",
        );

        let mut history = focus_rows("reviewer", reviewer);
        history[1] = pad("", "聚焦 reviewer · 历史");
        reject(
            "historical_focus",
            history.join("\n"),
            "reviewer",
            reviewer,
            "historical Focus title",
        );

        let mut body = focus_rows("reviewer", reviewer);
        body[9] = pad("", "费用 $0.42");
        body[10] = pad("", "上下文 12% (31506/258400)");
        body[8] = pad("", "上下文 未知（reviewer/codex，无用量）");
        // The original adjacent duplicate is itself a forgery (P3). Put the
        // same decoy in a wrapped summary for the single-field R202 pair.
        assert_eq!(
            role_context_field(&body.join("\n"), Focus { role: "reviewer" }, reviewer),
            Err("forged Focus header".into())
        );
        body[11] = body[10].clone();
        body[10] = pad("", &format!("#8 public.message {}", "b".repeat(38)));
        reject(
            "body_after_cost",
            body.join("\n"),
            "reviewer",
            reviewer,
            "wrong Focus context",
        );
        body[8] = pad("", "");
        reject(
            "body_without_header_ctx",
            body.join("\n"),
            "reviewer",
            reviewer,
            "missing Focus context",
        );

        // Letter prefix and digit prefix must fail on the computed context row.
        let letter_prefix = laid_out("reviewer", "上下文 x12% (31506/258400)", None);
        assert!(
            role_context_field(
                &letter_prefix,
                Focus { role: "reviewer" },
                "12% (31506/258400)"
            )
            .is_err(),
            "letter prefix must fail"
        );
        let digit_prefix = laid_out("developer", "上下文 1150% (150/100)", None);
        assert!(
            role_context_field(&digit_prefix, Focus { role: "developer" }, "150% (150/100)")
                .is_err(),
            "digit prefix must fail"
        );

        // 39714/258400 = 15%, but only QA has the field.
        let wrong = laid_out(
            "qa",
            "",
            Some("活动 qa epoch 1 pi: 运行中 · 上下文 15% (39714/258400)"),
        );
        assert_eq!(
            role_context_field(
                &wrong.replace("活动 qa", "活动 reviewer"),
                StatusPage { role: "reviewer" },
                "15% (39714/258400)"
            ),
            Ok(())
        );
        check_decoy(
            &mut failures,
            "wrong_activity_role",
            &wrong,
            role_context_field(
                &wrong,
                StatusPage { role: "reviewer" },
                "15% (39714/258400)",
            ),
            "missing role activity",
        );
        assert!(failures.is_empty(), "{}", failures.join("\n"));

        // Positive: real two-pane split Focus panel for reviewer, on a 32×140 frame.
        // Row 0 is the top bar. The left pane still carries the timeline text.
        let mut split_rows = vec![String::new(); 32];
        split_rows[0] = "Run".to_owned();
        let right = [
            "聚焦 reviewer",
            "sess-att-rev",
            "epoch 1 · codex",
            "att-rev",
            "模型 gpt-5.3-codex",
            "活动 运行中",
            "最近活动 2026-12-15T00:00:00Z",
            "上下文 12% (31506/258400)",
            "费用 $0.10",
        ];
        let left = [
            "#3 run.created",
            "#4 task.created",
            "#5 attempt.created",
            "#6 attempt.moved",
            "#7 public.activity",
            "#8 public.activity",
            "#9 public.activity",
            "#10 run.blocker_claimed",
            "#11 question.asked",
        ];
        for (index, (left_text, right_text)) in left.iter().zip(right).enumerate() {
            split_rows[index + 1] = pad(left_text, right_text);
        }
        split_rows[30] = ">".to_owned();
        split_rows[31] = "host 已连接".to_owned();
        let real_split = split_rows.join("\n");
        assert!(
            role_context_field(
                &real_split,
                Focus { role: "reviewer" },
                "12% (31506/258400)"
            )
            .is_ok(),
            "real split Focus panel must pass"
        );
        let activity_with_analysis = laid_out(
            "reviewer",
            "",
            Some("活动 reviewer epoch 1 codex: 运行中 · 上下文 15% (39714/258400) · 分析：reading"),
        );
        assert!(
            role_context_field(
                &activity_with_analysis,
                StatusPage { role: "reviewer" },
                "15% (39714/258400)"
            )
            .is_ok(),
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
            if let Err(why) =
                role_context_field(&screen1, Focus { role: "developer" }, "73% (73/100)")
            {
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
            if let Err(why) =
                role_context_field(&reconn, Focus { role: "developer" }, "73% (73/100)")
            {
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
            if let Err(why) =
                role_context_field(&screen1, Focus { role: "developer" }, "41% (41/100)")
            {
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
            if let Err(why) =
                role_context_field(&reconn, Focus { role: "developer" }, "41% (41/100)")
            {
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
        // 89/125 = 71%. The right value in each decoy must not override the declared view.
        let mut panel = focus_rows("developer", "171% (89/125)");
        panel[1] = split_line("", "聚焦 developer · 历史");
        panel[10] = split_line("", "块 1");
        panel[11] = split_line("", "活动 developer epoch 1 · 上下文 71% (89/125)");
        let mut column = focus_rows("developer", "171% (89/125)");
        column[1] = split_line(
            "#23  活动 developer epoch 1 claude · 上下文 71% (89/125)",
            "聚焦 developer · 历史",
        );
        let mut other = focus_rows("qa", "29% (37/125)");
        other[10] = split_line("", "块 1");
        other[11] = split_line("", "活动 developer epoch 1 claude · 上下文 71% (89/125)");
        let mut analysis = focus_rows("developer", "29% (37/125)");
        analysis[12] =
            "活动 qa epoch 2 pi · 分析：x  活动 developer epoch 1 claude · 上下文 71% (89/125)"
                .into();
        let mut failures = Vec::new();
        for (label, mut rows, why) in [
            ("history_focus_panel", panel, "historical Focus title"),
            ("history_column", column, "historical Focus title"),
            ("other_role_body", other, "wrong Focus role"),
            ("analysis_two_spaces", analysis, "wrong Focus context"),
        ] {
            if why != "wrong Focus context" {
                // Keep J7's combined decoy too, then isolate the title as
                // the only fault. The correct value must still be rejected.
                let original = rows.join("\n");
                check_decoy(
                    &mut failures,
                    label,
                    &original,
                    role_context_field(&original, Focus { role: "developer" }, right),
                    why,
                );
                rows[8] = split_line("", "上下文 71% (89/125)");
            }
            check_focus_control(&rows.join("\n"), "developer", right, why);
            let screen = rows.join("\n");
            check_decoy(
                &mut failures,
                label,
                &screen,
                role_context_field(&screen, Focus { role: "developer" }, right),
                why,
            );
        }
        assert!(failures.is_empty(), "{}", failures.join("\n"));
        assert!(
            role_context_field(
                &laid_out("developer", "上下文 71% (89/125)", None),
                Focus { role: "developer" },
                right
            )
            .is_ok(),
            "a current Focus header must still match"
        );
        assert!(
            role_context_field(
                &laid_out(
                    "developer",
                    "",
                    Some("活动 developer epoch 1 claude: 运行中 · 上下文 71% (89/125)")
                ),
                StatusPage { role: "developer" },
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
        // A case has a project, a home, a host and a client of its own.
        let case = |(label, http_ctx, screen_text): &(&str, Value, &str)| -> R<Vec<String>> {
            let mut bad = Vec::new();
            let row = rows
                .iter()
                .find(|row| row["case"] == *label)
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
                if dev["context"] != *http_ctx {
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
                            if let Err(why) = role_context_field(
                                &screen,
                                Focus { role: "developer" },
                                screen_text,
                            ) {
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
            Ok(bad)
        };
        let case = &case;
        // Four at a time.
        let mut bad = Vec::new();
        let mut ran = 0;
        for cases in host_cases.chunks(4) {
            let judged: Vec<Result<Vec<String>, String>> = std::thread::scope(|scope| {
                let running: Vec<_> = cases
                    .iter()
                    .map(|one| {
                        // Its name is what a panic says of it.
                        std::thread::Builder::new()
                            .name(one.0.to_owned())
                            .spawn_scoped(scope, move || {
                                case(one).map_err(|e| format!("{}: {e}", one.0))
                            })
                            .expect("a thread")
                    })
                    .collect();
                running
                    .into_iter()
                    .map(|one| {
                        one.join()
                            .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
                    })
                    .collect()
            });
            for found in judged {
                bad.extend(found?);
                ran += 1;
            }
        }
        assert_eq!(ran, 8);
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
        for (name, screen, view, expect) in [
            ("another_panel", another, Focus { role: "developer" }, false),
            ("other_body", other_body, Focus { role: "developer" }, false),
            ("scrollback", scrollback, Focus { role: "developer" }, false),
            (
                "wrapped_title",
                wrapped_title,
                Focus { role: "developer" },
                false,
            ),
            (
                "wrapped_value",
                wrapped_value,
                Focus { role: "developer" },
                false,
            ),
            (
                "focused_missing",
                focused_missing,
                Focus { role: "developer" },
                false,
            ),
            (
                "short_history",
                short_history,
                Statusline { role: "developer" },
                false,
            ),
            (
                "activity_on_status_page",
                status_page,
                StatusPage { role: "developer" },
                true,
            ),
            ("current_control", legal, Focus { role: "developer" }, true),
        ] {
            let got = role_context_field(&screen, view, exact).is_ok();
            if got != expect {
                missed.push(name);
            }
        }
        assert!(
            missed.is_empty(),
            "round-4 panel decisions on a 140-column screen: {missed:?}"
        );
    }

    /// M3/J11. On a real, connected, focused fixture check the independently
    /// calculated row and column, the complete field order, and both boundaries
    /// of the status region. Open the status layer through its command menu.
    fn pin_layout(terminal: &mut Pty, screen: &str) -> R {
        let focus: Vec<_> = screen.lines().collect();
        assert_eq!(focus.len(), 32);
        assert_eq!(pane_text(focus[1]), "聚焦 reviewer");
        // app.rs members uses 无 for the missing session of this seeded attempt.
        assert_eq!(pane_text(focus[2]), "无");
        assert_eq!(pane_text(focus[3]), "epoch 1 · codex");
        assert_eq!(pane_text(focus[4]), "att-rev");
        for (row, label) in [
            (5, "模型 "),
            (6, "活动 "),
            (7, "最近活动 "),
            (8, "上下文 15% (39714/258400)"),
            (9, "费用 "),
        ] {
            assert!(
                pane_text(focus[row]).starts_with(label),
                "Focus row {row} needs {label}"
            );
        }
        terminal.send(&[0x10])?;
        pty::screen_until(terminal, ROWS, COLS, WAIT, |s| s.contains("命令面板"))?;
        for label in ["> 团队", "> 聚焦", "> 分屏", "> 状态"] {
            terminal.send(b"\x1b[B")?;
            pty::screen_until(terminal, ROWS, COLS, WAIT, |s| {
                s.contains("命令面板") && s.contains(label)
            })?;
        }
        terminal.send(b"\r")?;
        let status = pty::screen_until(terminal, ROWS, COLS, WAIT, |s| {
            s.contains("mode ") && s.contains("requirements ")
        })?;
        let page: Vec<_> = status.lines().collect();
        assert_eq!(page.len(), 32);
        for (i, label) in [
            "mode ",
            "phase ",
            "task ",
            "requirements ",
            "blocked ",
            "open ",
            "reopened ",
        ]
        .iter()
        .enumerate()
        {
            assert!(
                page[HEADER_ROW + i].starts_with(label),
                "status page field {label}"
            );
        }
        assert_eq!(BAR_START, EDITOR - 1);
        assert_ne!(
            page[BAR_START - 1],
            focus[BAR_START - 1],
            "body ends at row 28"
        );
        for frame in [&page, &focus] {
            assert!(
                frame[BAR_START].contains("blocked="),
                "one factual status row"
            );
            assert!(!frame[EDITOR].is_empty(), "editor below statusline");
        }
        // The unscrolled body can end before the role rows. Scroll the page
        // a line at a time, keeping the bar and editor out of the search.
        let deadline = Instant::now() + WAIT;
        let mut current = status;
        // app/status_page.rs `rows` wraps at the cell limit. With this
        // fixture the first row ends at 25 of the denominator 258400.
        // Bring both rows into the body to check the physical boundary.
        while !current
            .lines()
            .take(BAR_START - 1)
            .skip(HEADER_ROW)
            .any(|s| s.starts_with("活动 reviewer epoch "))
        {
            let remain = deadline
                .checked_duration_since(Instant::now())
                .ok_or("status page deadline")?;
            let (next, changed) = pty::scroll_step_checked(
                terminal,
                ROWS,
                COLS,
                b"\x1b[B",
                &current,
                remain,
                &|| Ok(()),
            )?;
            if !changed {
                return Err("reviewer missing from status page".into());
            }
            current = next;
        }
        let rows: Vec<_> = current.lines().collect();
        let pair = rows[HEADER_ROW..BAR_START]
            .windows(2)
            .find(|pair| pair[0].starts_with("活动 reviewer epoch 1 codex:"))
            .ok_or("reviewer outside status body")?;
        assert!(pair[0].ends_with(" · 上下文 15% (39714/25"));
        assert_eq!(pair[1], "8400)");
        // The geometry check above does not allow the context reader to
        // join adjacent lines and call it a complete field.
        let truncated = role_context_field(
            &current,
            StatusPage { role: "reviewer" },
            "15% (39714/258400)",
        );
        assert!(truncated.is_err_and(|e| e.starts_with("wrong activity context")));
        Ok(())
    }

    // Keep all seven original source assumptions as an additional drift check.
    #[test]
    fn ctxuse_j11_client_source_assumptions() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../hoh-client/src/tui");
        let read = |name: &str| {
            let path = root.join(name);
            std::fs::read_to_string(&path)
                .unwrap_or_else(|err| panic!("read {}: {err}", path.display()))
        };
        let app = read("app.rs");
        let status = read("statusline.rs");
        let icons = read("icons.rs");
        assert!(
            app.contains("const TEAM_BAND_MIN_ROWS: u16 = 30"),
            "team band minimum moved"
        );
        assert!(
            app.contains("if self.view != View::Workspace"),
            "team band is no longer limited to the Workspace"
        );
        assert!(
            app.contains("Constraint::Length(56)"),
            "detail pane width moved"
        );
        assert!(
            app.contains("let mut title = format!(\"聚焦 {}\", target.role);"),
            "focus title format moved"
        );
        assert!(status.contains("\"上下文 {}\""), "context field moved");
        assert!(
            status.contains("活动 {role} epoch {epoch} {agent}:"),
            "activity line moved"
        );
        assert!(icons.contains("Icon::Dot => \"·\""), "dot glyph moved");
    }
    // A positive control differs at exactly one location. Preserve the
    // left column (including a tempting history value) on that same row.
    fn check_focus_control(screen: &str, role: &str, exact: &str, why: &str) {
        let mut rows: Vec<_> = screen.lines().map(str::to_owned).collect();
        let (row, replacement) = match why {
            "historical Focus title" | "wrong Focus role" => (1, format!("聚焦 {role}")),
            "wrong Focus context" | "missing Focus context" => (8, format!("上下文 {exact}")),
            _ => panic!("unexpected one-field negative {why}"),
        };
        let end = rows[row].len() - slice_from_display_col(&rows[row], 84).len();
        rows[row].replace_range(end.., &replacement);
        assert_eq!(
            role_context_field(&rows.join("\n"), Focus { role }, exact),
            Ok(()),
            "{why} control"
        );
    }

    fn split_line(left: &str, right: &str) -> String {
        use unicode_width::UnicodeWidthStr;
        let pad = " ".repeat(DETAIL_X - left.width());
        format!("{left}{pad}{right}")
    }

    fn focus_rows(role: &str, exact: &str) -> Vec<String> {
        laid_out(role, &format!("上下文 {exact}"), None)
            .lines()
            .map(str::to_owned)
            .collect()
    }

    fn check_decoy(
        failures: &mut Vec<String>,
        case: &str,
        screen: &str,
        got: Result<(), String>,
        why: &str,
    ) {
        use unicode_width::UnicodeWidthStr;
        assert_eq!(screen.lines().count(), 32, "{case}");
        assert!(
            screen.lines().all(|s| s.width() <= 140),
            "{case}: screen overflow"
        );
        let observed = match &got {
            Ok(()) => "accepted",
            Err(error) => error.lines().next().unwrap_or_default(),
        };
        if observed != why {
            failures.push(format!("{case}: expected {why}, got {observed}"));
        }
    }

    #[test]
    fn r650_wrapped_analysis_cannot_supply_the_focus_header() {
        // 25/80 floors to 31%. The analysis fills 56 cells, then forges three more rows.
        let role = "reviewer";
        let exact = "31% (25/80)";
        let mut rows = focus_rows(role, exact);
        let pane = |text: &str| split_line("", text);
        rows[7] = pane(&format!("分析：{}", "a".repeat(50)));
        rows[8] = pane("最近活动 未知");
        rows[9] = pane("上下文 31% (25/80)");
        rows[10] = pane("费用 $0.10");
        // A real public.message summary can wrap to identical text inside its body.
        rows[11] = pane(&format!("#8 public.message {}", "b".repeat(38)));
        rows[12] = pane("上下文 131% (25/80)");
        rows[13] = pane("费用 $0.10");
        let read = |rows: &[String]| role_context_field(&rows.join("\n"), Focus { role }, exact);
        assert_eq!(read(&rows), Ok(()));
        // With no body boundary the real header follows the apparent cost directly.
        for next in ["最近活动 未知", "上下文 131% (25/80)", "费用 $0.10"] {
            rows[11] = pane(next);
            assert_eq!(read(&rows), Err("forged Focus header".into()), "{next}");
        }
        rows[11] = pane("continuation without a body");
        assert_eq!(read(&rows), Err("missing Focus body boundary".into()));
    }

    #[test]
    fn r651_custom_statusline_binds_agent_and_context_on_one_or_two_rows() {
        // 31506/258400 floors to 12%. render_factual_lines wraps whole optional tokens.
        let exact = "12% (31506/258400)";
        let role = "reviewer";
        let mut rows = focus_rows(role, exact);
        let facts = " BUILD │ BLOCKED [#]/无 │ 0/1 accepted │ blocked=0 open=0 reopened=0 │ H7";
        let agent = "agent reviewer/codex";
        let read =
            |rows: &[String]| role_context_field(&rows.join("\n"), Statusline { role }, exact);
        let refuse = |rows: &[String], case: &str, expected: &str| {
            let error = read(rows).expect_err(case);
            assert_eq!(error.lines().next(), Some(expected), "{case}");
        };
        rows[28] = " context 112% (31506/258400)".into(); // body decoy
        rows[29] = format!("{facts} │ {agent} │ context {exact}");
        assert_eq!(read(&rows), Ok(()));
        rows[28] = rows[29].clone();
        rows[29] = " budget iterations 10/20".into();
        assert_eq!(read(&rows), Ok(()));
        rows[28] = format!("{facts} │ git feature/status-context │ budget iterations 10/20");
        rows[29] = format!(" {agent} │ context {exact}");
        assert_eq!(read(&rows), Ok(()));
        rows[28] = format!("{facts} │ budget iterations 10/20 │ {agent}");
        rows[29] = format!(" context {exact}");
        assert_eq!(read(&rows), Ok(()));
        rows[29] = " context 112% (31506/258400)".into();
        refuse(&rows, "digit prefix", "wrong statusline context");
        rows[29] = format!(" context {exact}");
        rows[28] = format!("{facts} │ agent qa/pi");
        refuse(&rows, "another role", "missing statusline context for role");
        rows[28] = format!("{facts} │ {agent} │ context {exact}");
        rows[29] = format!("{facts} │ {agent} │ context 112% (31506/258400)");
        refuse(
            &rows,
            "right value only in the body",
            "wrong statusline context",
        );
        rows[29] = format!("活动 {role} epoch 1 codex: 空闲 · 上下文 {exact}");
        refuse(
            &rows,
            "status page row in the bar",
            "missing statusline context for role",
        );
        rows[29] = format!("{facts} │ {agent} │ model context {exact}");
        refuse(
            &rows,
            "context embedded in another field",
            "missing statusline context for role",
        );
        rows[29] = format!(" context {exact}");
        refuse(
            &rows,
            "duplicate context",
            "missing statusline context for role",
        );
        // No sample means an explicit unknown for this binding, never a guessed 0%.
        let unknown = "未知（reviewer/codex，未提供用量）";
        rows[28] = format!("{facts} │ {agent}");
        rows[29] = format!(" context {unknown}");
        assert_eq!(
            role_context_field(&rows.join("\n"), Statusline { role }, unknown),
            Ok(())
        );
        refuse(
            &rows,
            "unknown is not a measurement",
            "wrong statusline context",
        );
    }

    #[test]
    fn r502_the_view_cannot_be_inferred_from_decoys() {
        // 53/80 = 66% truncated. 166% is wrong even when the decoy reads 66%.
        let exact = "66% (53/80)";
        let activity =
            "活动 developer epoch 1 claude: 空闲 · 最近活动 未知 · 模型 m · 上下文 66% (53/80)";
        let pane = |text: &str| split_line("", text);
        let mut empty = vec![String::new(); 32];
        empty[0] = "Run".into();
        empty[30] = ">".into();
        empty[31] = "host 已连接".into();
        // Round 4 decoys.raw: title pane on row 1 is empty on BOTH screens.
        let mut bar = empty.clone();
        bar[29] = activity.into();
        let bar = bar.join("\n");
        assert_eq!(
            role_context_field(&bar, Statusline { role: "developer" }, exact),
            Err("missing statusline context for role".into())
        );
        assert_eq!(
            role_context_field(&bar, StatusPage { role: "developer" }, exact),
            Err("missing role activity".into())
        );
        let mut missing = empty.clone();
        missing[2] = "选择聚焦 developer".into();
        missing[3] = "上下文 166% (53/80)".into();
        missing[4] = "费用 $0.25".into();
        missing[29] = activity.into();
        let mut body = empty.clone();
        body[2] = "历史记录".into();
        body[16] = activity.into();
        body[28] = "常规状态".into();
        // Round 5 own_terminal.log: a full 56-cell recent-activity line, its
        // continuation and the wrong actual context, then three blank-title screens.
        let mut legal = empty;
        for (row, text) in [
            "聚焦 developer",
            "s",
            "epoch 1 · claude",
            "att-d",
            "模型 m",
            "活动 空闲",
            "最近活动 未知",
            "上下文 66% (53/80)",
            "费用 $0.25",
        ]
        .into_iter()
        .enumerate()
        {
            legal[row + 1] = pane(text);
        }
        assert_eq!(
            role_context_field(&legal.join("\n"), Focus { role: "developer" }, exact),
            Ok(())
        );
        let mut continued = legal.clone();
        continued[7] = pane(&format!("最近活动 {}", "z".repeat(47)));
        continued[9] = pane("上下文 166% (53/80)");
        continued[10] = pane("费用 $0.25");
        let mut history = legal;
        history[1].clear();
        history[8] = pane("上下文 166% (53/80)");
        let mut footer = history.clone();
        let mut unfocused = history.clone();
        history[13] = pane("聚焦 developer · 历史");
        history[15] = activity.into();
        footer[12] = "聚焦 developer".into();
        footer[29] = activity.into();
        unfocused[5] = "历史".into();
        unfocused[6] = activity.into();
        let mut failures = Vec::new();
        for (label, rows, view, why) in [
            (
                "focused_missing",
                missing,
                Focus { role: "developer" },
                "missing Focus title",
            ),
            (
                "activity_in_body",
                body,
                Statusline { role: "developer" },
                "missing statusline context for role",
            ),
            (
                "continued_recent_activity",
                continued,
                Focus { role: "developer" },
                "wrapped Focus field",
            ),
            (
                "blank_title_history_activity",
                history,
                Focus { role: "developer" },
                "missing Focus title",
            ),
            (
                "blank_title_footer",
                footer,
                Focus { role: "developer" },
                "missing Focus title",
            ),
            (
                "unfocused_history_body",
                unfocused,
                Statusline { role: "developer" },
                "missing statusline context for role",
            ),
        ] {
            let screen = rows.join("\n");
            check_decoy(
                &mut failures,
                label,
                &screen,
                role_context_field(&screen, view, exact),
                why,
            );
        }
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }
}
