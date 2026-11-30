//! M4-T06 S2: F13/H13 over the real timeline routes, and the trace-label round trip (REQ-013).
//! Self-test, not acceptance. The TUI evidence detail view is M4-T05 and is not started here.

#![forbid(clippy::disallowed_methods)]
#![forbid(unsafe_code)]

use hoh_app::host::{Host, HostConfig, sse_cursor_expired_field_names};
use hoh_core::ids::child_id;
use hoh_core::kinds::ProducedEventKind;
use hoh_core::persistence::selftest::{PROBE_ARG, ProbeCommand};
use hoh_core::persistence::{Commit, Intent, NewEvent};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

type R<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

struct Tmp(PathBuf);

impl Drop for Tmp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn tmp_dir() -> R<Tmp> {
    // Cargo's target temp dir is on the worktree disk. A literal home path is rejected by
    // scripts/product/machine_path_scan.py, and the system /tmp is not used.
    let parent = Path::new(env!("CARGO_TARGET_TMPDIR"));
    std::fs::create_dir_all(parent)?;
    let out = std::process::Command::new("mktemp")
        .args(["-d", "-p"])
        .arg(parent)
        .arg("m4t06-s2-XXXXXX")
        .output()?;
    if !out.status.success() {
        return Err(format!("mktemp: {}", String::from_utf8_lossy(&out.stderr)).into());
    }
    Ok(Tmp(PathBuf::from(
        String::from_utf8(out.stdout)?.trim().to_owned(),
    )))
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

struct Reply {
    status: u16,
    body: Vec<u8>,
}

impl Reply {
    fn json(&self) -> R<Value> {
        Ok(serde_json::from_slice(&self.body)?)
    }
}

async fn http_req(host: &Host, path: &str, extra_headers: &[(&str, &str)]) -> R<Reply> {
    let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", host.port)).await?;
    let mut req = format!(
        "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nX-HoH-Token: {}\r\nConnection: close\r\n",
        host.port, host.token
    );
    for (k, v) in extra_headers {
        req.push_str(&format!("{k}: {v}\r\n"));
    }
    req.push_str("\r\n");
    stream.write_all(req.as_bytes()).await?;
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
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|s| s.parse::<u16>().ok())
        .ok_or("missing HTTP status")?;
    let chunked = head.lines().any(|l| {
        let lower = l.to_ascii_lowercase();
        lower.starts_with("transfer-encoding:") && lower.contains("chunked")
    });
    let body_raw = &raw[split + 4..];
    let body = if chunked {
        decode_chunked(body_raw)?
    } else {
        body_raw.to_vec()
    };
    Ok(Reply { status, body })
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

async fn get(host: &Host, path: &str) -> R<Reply> {
    http_req(host, path, &[]).await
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
    let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", host.port)).await?;
    let req = format!(
        "POST /v1/commands HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nX-HoH-Token: {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        host.port,
        host.token,
        body.len()
    );
    stream.write_all(req.as_bytes()).await?;
    stream.write_all(&body).await?;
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
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|s| s.parse::<u16>().ok())
        .ok_or("missing HTTP status")?;
    assert_eq!(
        status,
        202,
        "StartRun {key}: {}",
        String::from_utf8_lossy(&raw)
    );
    let value: Value = serde_json::from_slice(&raw[split + 4..])?;
    Ok(value["run_id"].as_str().ok_or("missing run_id")?.to_owned())
}

fn url_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn sql_exec(db: &Path, sql: &str) -> R {
    let out = std::process::Command::new("python3")
        .arg("-c")
        .arg(
            "import sqlite3,sys\n\
             conn=sqlite3.connect(sys.argv[1], timeout=30)\n\
             conn.executescript(sys.argv[2])\n\
             conn.commit()\n",
        )
        .arg(db)
        .arg(sql)
        .output()?;
    if !out.status.success() {
        return Err(format!("sql_exec: {}", String::from_utf8_lossy(&out.stderr)).into());
    }
    Ok(())
}

fn sql_rows(db: &Path, sql: &str) -> R<Vec<Vec<String>>> {
    let out = std::process::Command::new("python3")
        .arg("-c")
        .arg(
            "import sqlite3,sys,json\n\
             conn=sqlite3.connect(sys.argv[1], timeout=30)\n\
             rows=[['' if v is None else str(v) for v in row] for row in conn.execute(sys.argv[2])]\n\
             print(json.dumps(rows))\n",
        )
        .arg(db)
        .arg(sql)
        .output()?;
    if !out.status.success() {
        return Err(format!("sql_rows: {}", String::from_utf8_lossy(&out.stderr)).into());
    }
    Ok(serde_json::from_slice(&out.stdout)?)
}

fn lit(s: &str) -> String {
    s.replace('\'', "''")
}

fn db_path(project: &Path) -> PathBuf {
    project.join(".hoh/state.db")
}

async fn commit_one(
    host: &Host,
    event_id: &str,
    run: Option<&str>,
    kind: ProducedEventKind,
    payload: Value,
) -> R<i64> {
    let committed = host
        .store()
        .commit(Commit {
            events: vec![NewEvent {
                intent: Intent::Progress,
                project_id: host.project_id.clone(),
                event_id: event_id.to_owned(),
                run_id: run.map(str::to_owned),
                kind,
                payload,
            }],
            ..Commit::default()
        })
        .await
        .map_err(|e| format!("{event_id}: {e}"))?;
    committed
        .event_seqs
        .first()
        .copied()
        .ok_or_else(|| format!("{event_id}: no seq").into())
}

/// Follow `next_cursor` until it is null. An empty page must not carry a cursor.
async fn pages(host: &Host, path: &str) -> R<Vec<Value>> {
    let mut items: Vec<Value> = Vec::new();
    let mut cursor: Option<String> = None;
    loop {
        let url = match &cursor {
            None => path.to_owned(),
            Some(c) => {
                let join = if path.contains('?') { '&' } else { '?' };
                format!("{path}{join}cursor={}", url_encode(c))
            }
        };
        let reply = get(host, &url).await?;
        if reply.status != 200 {
            return Err(format!(
                "{url} -> {} {}",
                reply.status,
                String::from_utf8_lossy(&reply.body)
            )
            .into());
        }
        let page = reply.json()?;
        let batch = page["items"].as_array().cloned().ok_or("items")?;
        if batch.is_empty() {
            assert!(
                page["next_cursor"].is_null(),
                "empty page next_cursor at {url}: {page}"
            );
            break;
        }
        let mut prev = items
            .last()
            .and_then(|i: &Value| i["seq"].as_i64())
            .unwrap_or(0);
        for item in &batch {
            let seq = item["seq"].as_i64().ok_or("seq")?;
            assert!(seq > prev, "seq not strict at {url}: {seq} after {prev}");
            prev = seq;
        }
        items.extend(batch);
        match page["next_cursor"].as_str() {
            None => break,
            Some(c) => cursor = Some(c.to_owned()),
        }
    }
    Ok(items)
}

fn seqs_of(items: &[Value]) -> Vec<i64> {
    items.iter().filter_map(|i| i["seq"].as_i64()).collect()
}

#[cfg(debug_assertions)]
fn pick(seqs: &[i64], idx: &[usize]) -> Vec<i64> {
    idx.iter().map(|n| seqs[n - 1]).collect()
}

#[cfg(debug_assertions)]
const F13_KINDS: [&str; 12] = [
    "spec.changed",
    "attempt.created",
    "public.message",
    "public.tool_completed",
    "candidate.frozen",
    "evidence.recorded",
    "issue.opened",
    "decision.applied",
    "iteration.completed",
    "run.created",
    "public.message",
    "fixture.unknown",
];

#[cfg(debug_assertions)]
async fn expect_levels(
    host: &Host,
    path: &str,
    extra: &[(&str, &str)],
    after: i64,
    h: i64,
    seqs: &[i64],
    levels: &[(&str, &[usize])],
) -> R {
    for (level, idx) in levels {
        let mut parts = vec![
            format!("level={level}"),
            format!("after_seq={after}"),
            format!("watermark={h}"),
            "limit=2".to_owned(),
        ];
        for (k, v) in extra {
            parts.push(format!("{k}={}", url_encode(v)));
        }
        let url = format!("{path}?{}", parts.join("&"));
        let items = pages(host, &url).await?;
        let got = seqs_of(&items);
        let want = pick(seqs, idx);
        assert_eq!(got, want, "{url}");
        for (item, n) in items.iter().zip(idx.iter()) {
            assert_eq!(item["kind"], F13_KINDS[*n - 1], "{url} event {n}");
            assert!(
                item["seq"].as_i64().unwrap_or(0) <= h,
                "event past watermark"
            );
        }
    }
    Ok(())
}

fn hex_repeat(byte: &str, chars: usize) -> String {
    byte.repeat(chars / byte.len())
}

#[cfg(debug_assertions)]
#[tokio::test]
async fn test_013_02_f13_pages_match_the_table() -> R {
    let dir = tmp_dir()?;
    let host = start_host(&dir.0).await?;
    let outcome = f13_body(&host, &dir.0).await;
    let shut = host.shutdown().await;
    outcome?;
    assert!(shut);
    Ok(())
}

#[cfg(debug_assertions)]
async fn f13_body(host: &Host, project: &Path) -> R {
    use hoh_core::persistence::DebugUnknownEvent;
    let r1 = start_run(host, "f13-r1").await?;
    let r2 = start_run(host, "f13-r2").await?;
    let after = host.store().reader()?.max_seq()?;
    let db = db_path(project);
    let sha = hex_repeat("33", 64);
    let project_id = lit(&host.project_id);
    sql_exec(
        &db,
        &format!(
            "INSERT INTO specs(spec_id,project_id,sha256,revision) VALUES('s-f13','{project_id}','{sha}',1);
             INSERT INTO tasks(task_id,run_id,spec_id,state,role,writer,created_seq) VALUES
               ('T1','{r1}','s-f13','RUNNING','developer',0,1),
               ('T2','{r2}','s-f13','RUNNING','qa',0,1);
             INSERT INTO sessions(session_id,agent,role,agent_version,capabilities_json) VALUES
               ('S1','claude','developer','0','{{}}'),
               ('S2','pi','qa','0','{{}}');
             INSERT INTO attempts(attempt_id,task_id,session_id,state,role_epoch,host_epoch,config_revision) VALUES
               ('A1','T1','S1','RUNNING',1,1,1),
               ('A2','T2','S2','RUNNING',1,1,1);",
            r1 = lit(&r1),
            r2 = lit(&r2)
        ),
    )?;

    let mut seqs = Vec::with_capacity(12);
    seqs.push(
        commit_one(
            host,
            "f13/01",
            None,
            ProducedEventKind::SpecChanged,
            json!({"spec_id": "s-f13", "summary": "project spec"}),
        )
        .await?,
    );
    seqs.push(
        commit_one(
            host,
            "f13/02",
            Some(&r1),
            ProducedEventKind::AttemptCreated,
            json!({
                "attempt_id": "A1", "task_id": "T1", "state": "RUNNING",
                "session_id": "S1", "role": "developer", "role_epoch": 1
            }),
        )
        .await?,
    );
    seqs.push(
        commit_one(
            host,
            "f13/03",
            Some(&r1),
            ProducedEventKind::PublicMessage,
            json!({
                "block_id": "blk-3", "role": "developer", "role_epoch": 1,
                "attempt_id": "A1", "session_id": "S1", "text": "msg-3"
            }),
        )
        .await?,
    );
    seqs.push(
        commit_one(
            host,
            "f13/04",
            Some(&r1),
            ProducedEventKind::PublicToolCompleted,
            json!({
                "role": "developer", "role_epoch": 1, "attempt_id": "A1",
                "session_id": "S1", "name": "tool-4", "text": "tool-4"
            }),
        )
        .await?,
    );
    seqs.push(
        commit_one(
            host,
            "f13/05",
            Some(&r1),
            ProducedEventKind::CandidateFrozen,
            json!({"candidate_id": "cand-f13", "spec_id": "s-f13", "note": "attempt mentioned only as text"}),
        )
        .await?,
    );
    seqs.push(
        commit_one(
            host,
            "f13/06",
            Some(&r1),
            ProducedEventKind::EvidenceRecorded,
            json!({"evidence_id": "ev-f13-6"}),
        )
        .await?,
    );
    seqs.push(
        commit_one(
            host,
            "f13/07",
            Some(&r1),
            ProducedEventKind::IssueOpened,
            json!({"issue_id": "iss-7", "spec_id": "s-f13"}),
        )
        .await?,
    );
    seqs.push(
        commit_one(
            host,
            "f13/08",
            Some(&r1),
            ProducedEventKind::DecisionApplied,
            json!({"decision_id": "dec-8"}),
        )
        .await?,
    );
    seqs.push(
        commit_one(
            host,
            "f13/09",
            Some(&r1),
            ProducedEventKind::IterationCompleted,
            json!({"iteration": 1}),
        )
        .await?,
    );
    seqs.push(
        commit_one(
            host,
            "f13/10",
            Some(&r2),
            ProducedEventKind::RunCreated,
            json!({"run_id": r2}),
        )
        .await?,
    );
    seqs.push(
        commit_one(
            host,
            "f13/11",
            Some(&r2),
            ProducedEventKind::PublicMessage,
            json!({
                "role": "qa", "role_epoch": 1, "attempt_id": "A2",
                "session_id": "S2", "text": "qa-11"
            }),
        )
        .await?,
    );
    let unknown = host
        .store()
        .debug_commit_unknown_event(DebugUnknownEvent {
            project_id: host.project_id.clone(),
            event_id: "f13/12".to_owned(),
            run_id: Some(r2.clone()),
            kind: "fixture.unknown".to_owned(),
            payload: json!({"note": "future kind"}),
        })
        .await
        .map_err(|e| format!("f13/12: {e}"))?;
    seqs.push(unknown);
    let listed = sql_rows(
        &db,
        &format!(
            "SELECT seq, kind FROM events WHERE seq > {after} AND seq <= {} ORDER BY seq",
            seqs[11]
        ),
    )?;
    assert!(
        seqs.windows(2).all(|w| w[1] == w[0] + 1),
        "a diagnostic split the 12 fixture events: seqs={seqs:?} rows={listed:?}"
    );
    let w12 = seqs[11];
    let event13 = commit_one(
        host,
        "f13/13",
        None,
        ProducedEventKind::SpecChanged,
        json!({"spec_id": "s-later", "summary": "after the watermark"}),
    )
    .await?;
    assert!(event13 > w12, "event 13 must land after event 12");

    // Duplicate and reversed timestamps. Seq order must still win.
    let stamp = [
        (seqs[0], "2026-01-01T00:00:01Z"),
        (seqs[4], "2026-01-01T00:00:09Z"),
        (seqs[6], "2026-01-01T00:00:05Z"),
        (seqs[7], "2026-01-01T00:00:05Z"),
        (seqs[8], "2026-01-01T00:00:03Z"),
        (seqs[9], "2026-01-01T00:00:02Z"),
        (seqs[11], "2026-01-01T00:00:04Z"),
        (seqs[2], "2026-01-02T00:00:05Z"),
        (seqs[3], "2026-01-02T00:00:05Z"),
        (seqs[10], "2026-01-02T00:00:01Z"),
    ];
    let mut updates = String::new();
    for (seq, at) in stamp {
        updates.push_str(&format!(
            "UPDATE events SET created_at='{at}' WHERE seq={seq};\n"
        ));
    }
    sql_exec(&db, &updates)?;
    let timed = sql_rows(
        &db,
        &format!(
            "SELECT seq, created_at FROM events WHERE seq IN ({}) ORDER BY created_at, seq",
            [
                seqs[0], seqs[4], seqs[6], seqs[7], seqs[8], seqs[9], seqs[11]
            ]
            .map(|s| s.to_string())
            .join(",")
        ),
    )?;
    let by_time: Vec<i64> = timed
        .iter()
        .map(|row| row[0].parse().unwrap_or(0))
        .collect();
    let by_seq = pick(&seqs, &[1, 5, 7, 8, 9, 10, 12]);
    assert_ne!(
        by_time, by_seq,
        "timestamp order must differ from seq order"
    );
    assert_eq!(
        sql_rows(
            &db,
            &format!("SELECT created_at FROM events WHERE seq={}", seqs[6])
        )?[0][0],
        sql_rows(
            &db,
            &format!("SELECT created_at FROM events WHERE seq={}", seqs[7])
        )?[0][0],
        "events 7 and 8 share a timestamp"
    );

    let p = &[1, 5, 7, 8, 9, 10, 12];
    let i = &[2, 5, 6, 7, 8, 9, 12];
    let a = &[3, 4, 11];
    let r1p = &[5, 7, 8, 9];
    let r1i = &[2, 5, 6, 7, 8, 9];
    let r1a = &[3, 4];
    let r2p = &[10, 12];
    let r2i = &[12];
    let r2a = &[11];
    let dev_i = &[2usize];
    let dev_a = &[3, 4];
    let none: &[usize] = &[];
    let qa_a = &[11usize];
    let i1 = child_id(&r1, "iteration/1");
    let i2 = child_id(&r2, "iteration/1");

    // Legal empty sets first, so a non-null cursor on items=[] fails here.
    for (path, extra) in [
        (
            "/v1/timeline".to_string(),
            vec![("run_id", r1.as_str()), ("role", "qa")],
        ),
        (format!("/v1/runs/{r1}/timeline"), vec![("role", "qa")]),
        (
            "/v1/timeline".to_string(),
            vec![("run_id", r2.as_str()), ("role", "developer")],
        ),
        (
            format!("/v1/runs/{r2}/timeline"),
            vec![("role", "developer")],
        ),
        ("/v1/timeline".to_string(), vec![("role_epoch", "2")]),
        (
            "/v1/timeline".to_string(),
            vec![("session_id", "S-missing")],
        ),
        ("/v1/timeline".to_string(), vec![("role", "no-such-role")]),
    ] {
        expect_levels(
            host,
            &path,
            &extra,
            after,
            w12,
            &seqs,
            &[("project", none), ("iteration", none), ("agent", none)],
        )
        .await?;
    }

    expect_levels(
        host,
        "/v1/timeline",
        &[],
        after,
        w12,
        &seqs,
        &[("project", p), ("iteration", i), ("agent", a)],
    )
    .await?;
    let project_items = pages(
        host,
        &format!("/v1/timeline?level=project&after_seq={after}&watermark={w12}&limit=2"),
    )
    .await?;
    let null_runs: Vec<i64> = project_items
        .iter()
        .filter(|item| item["run_id"].is_null())
        .filter_map(|item| item["seq"].as_i64())
        .collect();
    assert_eq!(
        null_runs,
        vec![seqs[0]],
        "only event 1 is run_id null at project"
    );
    for level in ["iteration", "agent"] {
        let items = pages(
            host,
            &format!("/v1/timeline?level={level}&after_seq={after}&watermark={w12}&limit=2"),
        )
        .await?;
        assert!(
            items.iter().all(|item| !item["run_id"].is_null()),
            "run_id null is absent at {level}"
        );
    }
    let frozen = project_items
        .iter()
        .find(|item| item["seq"].as_i64() == Some(seqs[4]))
        .ok_or("event 5 missing")?;
    assert!(
        frozen["attempt_id"].is_null(),
        "event 5 has no attempt identity"
    );

    for (path, extra) in [
        ("/v1/timeline".to_string(), vec![("run_id", r1.as_str())]),
        (format!("/v1/runs/{r1}/timeline"), vec![]),
    ] {
        expect_levels(
            host,
            &path,
            &extra,
            after,
            w12,
            &seqs,
            &[("project", r1p), ("iteration", r1i), ("agent", r1a)],
        )
        .await?;
    }
    for (path, extra) in [
        ("/v1/timeline".to_string(), vec![("run_id", r2.as_str())]),
        (format!("/v1/runs/{r2}/timeline"), vec![]),
    ] {
        expect_levels(
            host,
            &path,
            &extra,
            after,
            w12,
            &seqs,
            &[("project", r2p), ("iteration", r2i), ("agent", r2a)],
        )
        .await?;
    }
    for (path, extra) in [
        (
            "/v1/timeline".to_string(),
            vec![("run_id", r1.as_str()), ("iteration_id", i1.as_str())],
        ),
        (
            format!("/v1/runs/{r1}/timeline"),
            vec![("iteration_id", i1.as_str())],
        ),
    ] {
        expect_levels(
            host,
            &path,
            &extra,
            after,
            w12,
            &seqs,
            &[("project", r1p), ("iteration", r1i), ("agent", r1a)],
        )
        .await?;
    }
    for (path, extra) in [
        (
            "/v1/timeline".to_string(),
            vec![("run_id", r2.as_str()), ("iteration_id", i2.as_str())],
        ),
        (
            format!("/v1/runs/{r2}/timeline"),
            vec![("iteration_id", i2.as_str())],
        ),
    ] {
        expect_levels(
            host,
            &path,
            &extra,
            after,
            w12,
            &seqs,
            &[("project", r2p), ("iteration", r2i), ("agent", r2a)],
        )
        .await?;
    }
    let dev = [
        vec![("attempt_id", "A1")],
        vec![("session_id", "S1")],
        vec![("role", "developer"), ("role_epoch", "1")],
        vec![
            ("attempt_id", "A1"),
            ("session_id", "S1"),
            ("role", "developer"),
            ("role_epoch", "1"),
        ],
    ];
    for extra in dev {
        expect_levels(
            host,
            "/v1/timeline",
            &extra,
            after,
            w12,
            &seqs,
            &[("project", none), ("iteration", dev_i), ("agent", dev_a)],
        )
        .await?;
        expect_levels(
            host,
            &format!("/v1/runs/{r1}/timeline"),
            &extra,
            after,
            w12,
            &seqs,
            &[("project", none), ("iteration", dev_i), ("agent", dev_a)],
        )
        .await?;
    }
    let qa = [
        vec![("attempt_id", "A2")],
        vec![("session_id", "S2")],
        vec![("role", "qa"), ("role_epoch", "1")],
        vec![
            ("attempt_id", "A2"),
            ("session_id", "S2"),
            ("role", "qa"),
            ("role_epoch", "1"),
        ],
    ];
    for extra in qa {
        expect_levels(
            host,
            "/v1/timeline",
            &extra,
            after,
            w12,
            &seqs,
            &[("project", none), ("iteration", none), ("agent", qa_a)],
        )
        .await?;
    }

    let later = pages(
        host,
        &format!("/v1/timeline?level=project&after_seq={w12}&watermark={event13}&limit=2"),
    )
    .await?;
    assert!(
        later
            .iter()
            .any(|item| item["seq"].as_i64() == Some(event13)),
        "event 13 is visible once the watermark moves: {later:?}"
    );
    assert!(
        pages(
            host,
            &format!("/v1/timeline?level=project&after_seq={after}&watermark={w12}&limit=2"),
        )
        .await?
        .iter()
        .all(|item| item["seq"].as_i64().unwrap_or(0) != event13),
        "event 13 stays out of the H12 page"
    );
    Ok(())
}

#[tokio::test]
async fn test_013_02_repeated_cursor_is_the_same_page() -> R {
    let dir = tmp_dir()?;
    let host = start_host(&dir.0).await?;
    let outcome: R = async {
        let run = start_run(&host, "cursor-repeat").await?;
        let h = host.store().reader()?.max_seq()?;
        let first = get(
            &host,
            &format!("/v1/runs/{run}/timeline?watermark={h}&limit=1"),
        )
        .await?;
        assert_eq!(first.status, 200, "{:?}", first.json());
        let cursor = first.json()?["next_cursor"]
            .as_str()
            .ok_or("expected a cursor")?
            .to_owned();
        let path = format!(
            "/v1/runs/{run}/timeline?watermark={h}&limit=1&cursor={}",
            url_encode(&cursor)
        );
        let a = get(&host, &path).await?;
        let b = get(&host, &path).await?;
        assert_eq!(a.status, 200, "{:?}", a.json());
        assert_eq!(a.body, b.body, "the same cursor must return the same page");
        assert!(!a.json()?["items"].as_array().ok_or("items")?.is_empty());
        Ok(())
    }
    .await;
    let shut = host.shutdown().await;
    outcome?;
    assert!(shut);
    Ok(())
}

#[tokio::test]
async fn test_013_02_illegal_is_400_on_project_timeline_and_404_on_run_timeline() -> R {
    let dir = tmp_dir()?;
    let host = start_host(&dir.0).await?;
    let outcome = illegal_body(&host, &dir.0).await;
    let shut = host.shutdown().await;
    outcome?;
    assert!(shut);
    Ok(())
}

async fn assert_illegal(host: &Host, path: &str, status: u16, code: &str) -> R {
    let reply = get(host, path).await?;
    let body = reply.json().unwrap_or(Value::Null);
    assert_eq!(reply.status, status, "{path} {body}");
    assert_eq!(body["code"], code, "{path}");
    Ok(())
}

async fn illegal_body(host: &Host, project: &Path) -> R {
    let r1 = start_run(host, "bad-r1").await?;
    let r2 = start_run(host, "bad-r2").await?;
    let sha = hex_repeat("44", 64);
    sql_exec(
        &db_path(project),
        &format!(
            "INSERT INTO specs(spec_id,project_id,sha256,revision) VALUES('s-bad','{p}','{sha}',1);
             INSERT INTO tasks(task_id,run_id,spec_id,state,role,writer,created_seq)
               VALUES('T-bad','{r1}','s-bad','RUNNING','developer',0,1);
             INSERT INTO attempts(attempt_id,task_id,state,role_epoch,host_epoch,config_revision)
               VALUES('A-bad','T-bad','RUNNING',1,1,1);",
            p = lit(&host.project_id),
            r1 = lit(&r1)
        ),
    )?;
    let h = host.store().reader()?.max_seq()?;
    let i1 = child_id(&r1, "iteration/1");
    let new_cases = [
        "/v1/timeline?limit=0".to_owned(),
        "/v1/timeline?limit=501".to_owned(),
        format!("/v1/timeline?watermark={}", h + 5),
        "/v1/timeline?not_a_param=1".to_owned(),
        "/v1/timeline?iteration_id=".to_owned(),
        format!("/v1/timeline?run_id={r2}&iteration_id={}", url_encode(&i1)),
        format!("/v1/timeline?run_id={r2}&attempt_id=A-bad"),
    ];
    for path in &new_cases {
        assert_illegal(host, path, 400, "QUERY_INVALID").await?;
    }
    let old_cases = [
        format!("/v1/runs/{r1}/timeline?limit=0"),
        format!("/v1/runs/{r1}/timeline?limit=501"),
        format!("/v1/runs/{r1}/timeline?watermark={}", h + 5),
        format!("/v1/runs/{r1}/timeline?not_a_param=1"),
        format!("/v1/runs/{r1}/timeline?iteration_id="),
        format!("/v1/runs/{r2}/timeline?iteration_id={}", url_encode(&i1)),
        format!("/v1/runs/{r2}/timeline?attempt_id=A-bad"),
    ];
    for path in &old_cases {
        assert_illegal(host, path, 404, "BAD_REQUEST").await?;
    }

    let page = get(host, &format!("/v1/timeline?run_id={r1}&limit=1")).await?;
    assert_eq!(page.status, 200, "{:?}", page.json());
    let cursor = page.json()?["next_cursor"]
        .as_str()
        .ok_or("cursor")?
        .to_owned();
    let enc = url_encode(&cursor);
    assert_illegal(
        host,
        &format!("/v1/timeline?run_id={r1}&limit=1&level=agent&cursor={enc}"),
        400,
        "QUERY_INVALID",
    )
    .await?;
    assert_illegal(
        host,
        &format!("/v1/timeline?run_id={r1}&limit=1&watermark=0&cursor={enc}"),
        400,
        "QUERY_INVALID",
    )
    .await?;
    let old = get(host, &format!("/v1/runs/{r1}/timeline?limit=1")).await?;
    assert_eq!(old.status, 200, "{:?}", old.json());
    let old_cursor = url_encode(old.json()?["next_cursor"].as_str().ok_or("cursor")?);
    assert_illegal(
        host,
        &format!("/v1/runs/{r1}/timeline?limit=1&level=agent&cursor={old_cursor}"),
        404,
        "BAD_REQUEST",
    )
    .await?;
    assert_illegal(
        host,
        &format!("/v1/runs/{r1}/timeline?limit=1&watermark=0&cursor={old_cursor}"),
        404,
        "BAD_REQUEST",
    )
    .await?;
    Ok(())
}

#[cfg(debug_assertions)]
#[tokio::test]
async fn test_013_02_both_page_routes_return_410_with_snapshot_watermark() -> R {
    let dir = tmp_dir()?;
    let host = start_host(&dir.0).await?;
    let outcome: R = async {
        let run = start_run(&host, "gen-410").await?;
        let h = host.store().reader()?.max_seq()?;
        let project = get(
            &host,
            &format!("/v1/timeline?run_id={run}&watermark={h}&limit=1"),
        )
        .await?;
        let run_page = get(
            &host,
            &format!("/v1/runs/{run}/timeline?watermark={h}&limit=1"),
        )
        .await?;
        assert_eq!(project.status, 200, "{:?}", project.json());
        assert_eq!(run_page.status, 200, "{:?}", run_page.json());
        let project_cursor = project.json()?["next_cursor"]
            .as_str()
            .ok_or("project cursor")?
            .to_owned();
        let run_cursor = run_page.json()?["next_cursor"]
            .as_str()
            .ok_or("run cursor")?
            .to_owned();
        let rebuilt = host.store().debug_rebuild_ui_index(true).await?;
        assert!(rebuilt.index_ready);
        let max_seq = host.store().reader()?.max_seq()?;
        for path in [
            format!(
                "/v1/timeline?run_id={run}&watermark={h}&limit=1&cursor={}",
                url_encode(&project_cursor)
            ),
            format!(
                "/v1/runs/{run}/timeline?watermark={h}&limit=1&cursor={}",
                url_encode(&run_cursor)
            ),
        ] {
            let reply = get(&host, &path).await?;
            let body = reply.json()?;
            assert_eq!(reply.status, 410, "{path} {body}");
            assert_eq!(body["code"], "CURSOR_EXPIRED");
            assert!(body["message"].is_string());
            assert_eq!(body["snapshot_watermark"], max_seq);
            let mut keys: Vec<_> = body.as_object().ok_or("object")?.keys().cloned().collect();
            keys.sort();
            assert_eq!(
                keys,
                vec![
                    "code".to_owned(),
                    "message".to_owned(),
                    "snapshot_watermark".to_owned()
                ],
                "{path} body keys"
            );
        }
        Ok(())
    }
    .await;
    let shut = host.shutdown().await;
    outcome?;
    assert!(shut);
    Ok(())
}

#[tokio::test]
async fn test_013_02_sse_409_is_real_http() -> R {
    let dir = tmp_dir()?;
    let host = start_host(&dir.0).await?;
    let outcome: R = async {
        let reply = http_req(&host, "/v1/events?after=1", &[("Last-Event-ID", "2")]).await?;
        let body = reply.json()?;
        assert_eq!(reply.status, 409, "{body}");
        assert_eq!(body["code"], "CONFLICT");
        assert!(
            body["message"].as_str().unwrap_or("").contains("disagree"),
            "{body}"
        );
        Ok(())
    }
    .await;
    let shut = host.shutdown().await;
    outcome?;
    assert!(shut);
    Ok(())
}

#[test]
fn test_013_02_sse_410_openapi_shape_is_static() -> R {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../contracts/openapi.json");
    let spec: Value = serde_json::from_slice(&std::fs::read(&path)?)?;
    let schema = &spec["paths"]["/v1/events"]["get"]["responses"]["410"]["content"]["application/json"]
        ["schema"];
    let required: Vec<String> = schema["required"]
        .as_array()
        .ok_or("required")?
        .iter()
        .map(|v| v.as_str().unwrap_or("").to_owned())
        .collect();
    let helper: Vec<&str> = sse_cursor_expired_field_names().to_vec();
    assert_eq!(
        required, helper,
        "product field names must match OpenAPI required"
    );
    assert_eq!(schema["additionalProperties"], false);
    assert_eq!(schema["properties"]["code"]["const"], "CURSOR_EXPIRED");
    assert!(schema["properties"]["snapshot_watermark"].is_object());
    assert!(schema["properties"].get("details").is_none());
    assert!(
        schema["properties"]["snapshot_watermark"]
            .get("properties")
            .is_none()
    );
    Ok(())
}

#[tokio::test]
async fn test_013_02_h13_handoff_membership() -> R {
    let dir = tmp_dir()?;
    let host = start_host(&dir.0).await?;
    let outcome = h13_body(&host, &dir.0).await;
    let shut = host.shutdown().await;
    outcome?;
    assert!(shut);
    Ok(())
}

async fn h13_body(host: &Host, project: &Path) -> R {
    let run = start_run(host, "h13").await?;
    let after = host.store().reader()?.max_seq()?;
    let sha = hex_repeat("55", 64);
    sql_exec(
        &db_path(project),
        &format!(
            "INSERT INTO specs(spec_id,project_id,sha256,revision) VALUES('s-h13','{p}','{sha}',1);
             INSERT INTO tasks(task_id,run_id,spec_id,state,role,writer,created_seq)
               VALUES('T-h13','{run}','s-h13','RUNNING','qa',0,1);
             INSERT INTO attempts(attempt_id,task_id,state,role_epoch,host_epoch,config_revision)
               VALUES('A-qa','T-h13','RUNNING',3,1,1);",
            p = lit(&host.project_id),
            run = lit(&run)
        ),
    )?;
    let h1 = commit_one(
        host,
        "h13/prepared",
        Some(&run),
        ProducedEventKind::HandoffPrepared,
        json!({
            "role": "developer",
            "from": { "role_epoch": 1, "session_id": "S1" },
            "to": { "role_epoch": 2, "session_id": null },
            "message_id": "m-h1"
        }),
    )
    .await?;
    let mid = commit_one(
        host,
        "h13/between",
        Some(&run),
        ProducedEventKind::TeamSessionBound,
        json!({"note": "between handoffs"}),
    )
    .await?;
    let h2 = commit_one(
        host,
        "h13/delivered",
        Some(&run),
        ProducedEventKind::HandoffDelivered,
        json!({
            "role": "developer",
            "role_epoch": 2,
            "session_id": "S2",
            "message_id": "m-h2"
        }),
    )
    .await?;
    assert!(
        h1 < mid && mid < h2,
        "the real session bind stays between the handoffs"
    );

    let both = [h1, h2];
    let path = format!("/v1/runs/{run}/timeline");
    let load = |extra: &[(&str, &str)], level: &str| {
        let mut parts = vec![
            format!("level={level}"),
            format!("after_seq={after}"),
            format!("watermark={h2}"),
            "limit=2".to_owned(),
        ];
        for (k, v) in extra {
            parts.push(format!("{k}={}", url_encode(v)));
        }
        format!("{path}?{}", parts.join("&"))
    };
    assert_eq!(seqs_of(&pages(host, &load(&[], "iteration")).await?), both);
    assert_eq!(seqs_of(&pages(host, &load(&[], "agent")).await?), both);
    let project = pages(host, &load(&[], "project")).await?;
    assert_eq!(seqs_of(&project), vec![mid]);
    assert_eq!(project[0]["kind"], "team.session_bound");
    assert!(
        project
            .iter()
            .all(|item| !item["kind"].as_str().unwrap_or("").starts_with("handoff.")),
        "handoffs are not project members"
    );

    let all = pages(
        host,
        &format!("/v1/runs/{run}/timeline?after_seq={after}&watermark={h2}&limit=2"),
    )
    .await?;
    assert_eq!(seqs_of(&all), vec![h1, mid, h2]);
    let handoff_only: Vec<i64> = all
        .iter()
        .filter(|item| item["kind"].as_str().unwrap_or("").starts_with("handoff."))
        .filter_map(|item| item["seq"].as_i64())
        .collect();
    assert_eq!(
        handoff_only, both,
        "filtering the handoff subset keeps both, in seq order"
    );

    assert_eq!(
        seqs_of(
            &pages(
                host,
                &load(&[("role", "developer"), ("role_epoch", "1")], "agent")
            )
            .await?
        ),
        vec![h1]
    );
    assert_eq!(
        seqs_of(
            &pages(
                host,
                &load(&[("role", "developer"), ("role_epoch", "2")], "agent")
            )
            .await?
        ),
        both
    );
    assert_eq!(
        seqs_of(&pages(host, &load(&[("session_id", "S1")], "agent")).await?),
        vec![h1]
    );
    assert_eq!(
        seqs_of(&pages(host, &load(&[("session_id", "S2")], "agent")).await?),
        vec![h2]
    );
    assert_eq!(
        seqs_of(
            &pages(
                host,
                &load(&[("role", "developer"), ("role_epoch", "1")], "iteration")
            )
            .await?
        ),
        vec![h1]
    );
    assert_eq!(
        seqs_of(
            &pages(
                host,
                &load(&[("role", "developer"), ("role_epoch", "2")], "iteration")
            )
            .await?
        ),
        both
    );
    for extra in [
        vec![
            ("role", "developer"),
            ("role_epoch", "2"),
            ("session_id", "S1"),
        ],
        vec![("role", "qa")],
        vec![("role_epoch", "3")],
        vec![("attempt_id", "A-qa")],
    ] {
        for level in ["project", "iteration", "agent"] {
            assert_eq!(
                seqs_of(&pages(host, &load(&extra, level)).await?),
                Vec::<i64>::new(),
                "{level} {extra:?} must be empty"
            );
        }
    }
    Ok(())
}

#[tokio::test]
async fn test_013_03_four_chains_round_trip_labels_before_and_after_revision() -> R {
    let dir = tmp_dir()?;
    let host = start_host(&dir.0).await?;
    let outcome = chains_body(&host, &dir.0).await;
    let shut = host.shutdown().await;
    outcome?;
    assert!(shut);
    Ok(())
}

fn counts(db: &Path) -> R<(i64, i64, i64)> {
    let rows = sql_rows(
        db,
        "SELECT (SELECT count(*) FROM evidence), \
         (SELECT count(*) FROM events WHERE kind='evidence.recorded'), \
         (SELECT coalesce(max(seq),0) FROM events)",
    )?;
    let row = rows.first().ok_or("counts")?;
    Ok((
        row[0].parse().unwrap_or(0),
        row[1].parse().unwrap_or(0),
        row[2].parse().unwrap_or(0),
    ))
}

fn ids_of(trace: &Value, key: &str, field: &str) -> Vec<String> {
    trace[key]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|node| node[field].as_str().map(str::to_owned))
        .collect()
}

async fn evidence_diag(host: &Host, run: &str) -> R<Vec<(String, String)>> {
    let reply = get(host, &format!("/v1/runs/{run}/evidence?limit=50")).await?;
    assert_eq!(reply.status, 200, "{:?}", reply.json());
    let page = reply.json()?;
    assert!(page["next_cursor"].is_null(), "fixture fits one page");
    let mut out = Vec::new();
    for item in page["items"].as_array().ok_or("items")? {
        out.push((
            item["evidence_id"].as_str().unwrap_or("").to_owned(),
            item["diagnostic"].as_str().unwrap_or("").to_owned(),
        ));
    }
    Ok(out)
}

fn diag<'a>(rows: &'a [(String, String)], id: &str) -> &'a str {
    rows.iter()
        .find(|row| row.0 == id)
        .map(|row| row.1.as_str())
        .unwrap_or("")
}

async fn chains_body(host: &Host, project: &Path) -> R {
    let run = start_run(host, "chains").await?;
    let db = db_path(project);
    let sha1 = hex_repeat("11", 64);
    let sha2 = hex_repeat("22", 64);
    let commit = hex_repeat("ab", 40);
    let tree = hex_repeat("cd", 40);
    let p = lit(&host.project_id);
    let r = lit(&run);
    let ac = |id: &str, test: &str| {
        serde_json::to_string(&json!({"id": id, "test_id": test})).unwrap_or_default()
    };
    sql_exec(
        &db,
        &format!(
            "INSERT INTO specs(spec_id,project_id,sha256,revision) VALUES('s1','{p}','{sha1}',1);
             INSERT INTO requirements(requirement_id,spec_id,title,required_release,release_class)
               VALUES('REQ-1','s1','trace',1,'required');
             INSERT INTO acceptance_criteria(ac_id,requirement_id,spec_id,body,check_id) VALUES
               ('AC-BR','REQ-1','s1','{br}','check-br'),
               ('AC-OR','REQ-1','s1','{or_}','check-or'),
               ('AC-CU','REQ-1','s1','{cu}','check-cu');
             INSERT INTO tasks(task_id,run_id,spec_id,state,role,writer,created_seq)
               VALUES('T-trace','{r}','s1','RUNNING','qa',0,1);
             INSERT INTO task_requirements(task_id,requirement_id,spec_id) VALUES('T-trace','REQ-1','s1');
             INSERT INTO attempts(attempt_id,task_id,state,role_epoch,host_epoch,config_revision)
               VALUES('AT-TRACE','T-trace','RUNNING',1,1,1);
             INSERT INTO candidates(candidate_id,run_id,git_commit,git_tree,spec_sha256,environment_sha256,test_plan_sha256,source_path,state,created_at) VALUES
               ('c-old','{r}','{commit}','{tree}','{sha1}','{sha1}','{sha1}','/repo','FROZEN','2026-11-26T00:00:00Z'),
               ('c-cur','{r}','{commit}','{tree}','{sha1}','{sha1}','{sha1}','/repo','FROZEN','2026-11-26T00:00:01Z');
             INSERT INTO artifacts(artifact_id,sha256,path,bytes,mime)
               VALUES('art-1','{sha1}','.hoh/objects/art-1',4,'application/json');
             INSERT INTO evidence(evidence_id,candidate_id,attempt_id,artifact_id,check_id,kind,outcome,mode,created_at) VALUES
               ('ev-or','c-old','AT-TRACE','art-1','check-or','check','PASS','product','2026-11-26T00:00:02Z'),
               ('ev-cu','c-cur','AT-TRACE','art-1','check-cu','check','PASS','product','2026-11-26T00:00:03Z');
             INSERT INTO acceptance_results(ac_id,spec_id,candidate_id,evidence_id,status,reason) VALUES
               ('AC-OR','s1','c-old','ev-or','PASS','ok'),
               ('AC-CU','s1','c-cur','ev-cu','PASS','ok');
             UPDATE runs SET spec_id='s1' WHERE run_id='{r}';",
            br = lit(&ac("AC-BR", "TEST-BR")),
            or_ = lit(&ac("AC-OR", "TEST-OR")),
            cu = lit(&ac("AC-CU", "TEST-CU"))
        ),
    )?;
    let spec_seq = commit_one(
        host,
        "chains/spec-1",
        Some(&run),
        ProducedEventKind::SpecChanged,
        json!({
            "spec_id": "s1",
            "spec_revision": 1,
            "spec_sha256": sha1,
            "requirement_id": "REQ-1"
        }),
    )
    .await?;
    commit_one(
        host,
        &child_id("c-cur", "frozen"),
        Some(&run),
        ProducedEventKind::CandidateFrozen,
        json!({"candidate_id": "c-cur", "spec_sha256": sha1}),
    )
    .await?;
    let ev_or_seq = commit_one(
        host,
        &child_id("ev-or", "evidence"),
        Some(&run),
        ProducedEventKind::EvidenceRecorded,
        json!({"evidence_id": "ev-or", "candidate_id": "c-old"}),
    )
    .await?;
    let ev_cu_seq = commit_one(
        host,
        &child_id("ev-cu", "evidence"),
        Some(&run),
        ProducedEventKind::EvidenceRecorded,
        json!({"evidence_id": "ev-cu", "candidate_id": "c-cur"}),
    )
    .await?;
    let h0 = host.store().reader()?.max_seq()?;
    let before_counts = counts(&db)?;
    let timeline = pages(
        host,
        &format!("/v1/runs/{run}/timeline?after_seq=0&watermark={h0}&limit=2"),
    )
    .await?;
    let spec_block = timeline
        .iter()
        .find(|item| item["seq"].as_i64() == Some(spec_seq))
        .ok_or("spec block")?;
    let requirement = spec_block["refs"]
        .as_array()
        .ok_or("refs")?
        .iter()
        .find(|r| r["type"] == "requirement")
        .ok_or("requirement ref")?;
    assert_eq!(requirement["id"], "REQ-1");
    let evidence_refs: Vec<String> = timeline
        .iter()
        .flat_map(|item| item["refs"].as_array().into_iter().flatten())
        .filter(|r| r["type"] == "evidence")
        .filter_map(|r| r["id"].as_str().map(str::to_owned))
        .collect();
    assert!(evidence_refs.contains(&"ev-or".to_owned()));
    assert!(evidence_refs.contains(&"ev-cu".to_owned()));

    let run_body = get(host, &format!("/v1/runs/{run}")).await?;
    assert_eq!(run_body.status, 200, "{:?}", run_body.json());
    let trace = run_body.json()?["projection"]["trace"].clone();
    let trace_snapshot = trace.clone();
    let nodes = hoh_core::trace::labelled_nodes(&trace_snapshot);
    assert_eq!(
        trace_snapshot, trace,
        "labelling must not rewrite the export"
    );
    let broken = ids_of(&trace, "broken", "id");
    assert!(
        broken.contains(&"TEST-BR".to_owned()),
        "broken={:?}",
        trace["broken"]
    );
    assert!(!broken.contains(&"TEST-OR".to_owned()), "{broken:?}");
    assert!(!broken.contains(&"TEST-CU".to_owned()), "{broken:?}");
    let orphan = ids_of(&trace, "orphan", "ac_id");
    let stale = ids_of(&trace, "stale", "ac_id");
    assert_eq!(
        orphan,
        vec!["AC-OR".to_owned()],
        "orphan={:?}",
        trace["orphan"]
    );
    assert!(
        stale.is_empty(),
        "before the new revision nothing is stale: {stale:?}"
    );
    let or_node = nodes
        .iter()
        .find(|n| n.id.starts_with("AC-OR@"))
        .ok_or("AC-OR node")?;
    assert_eq!(or_node.label, hoh_core::trace::TraceLabel::Orphan);
    assert!(!or_node.label.counts_as_accepted());
    let labelled = hoh_core::trace::label_node(
        "ev-or",
        ev_or_seq,
        hoh_core::trace::ChainFacts {
            stale: false,
            orphan: true,
            broken: true,
        },
    );
    assert_eq!(labelled.id, "ev-or");
    assert_eq!(labelled.seq, ev_or_seq);
    assert_eq!(
        hoh_client::timeline::trace_label(hoh_core::trace::ChainFacts {
            stale: false,
            orphan: true,
            broken: true,
        }),
        labelled.label
    );
    let diags = evidence_diag(host, &run).await?;
    assert_eq!(diag(&diags, "ev-or"), "orphan");
    assert_eq!(diag(&diags, "ev-cu"), "current");
    assert!(
        hoh_client::timeline::trace_label(hoh_core::trace::ChainFacts {
            stale: false,
            orphan: false,
            broken: false,
        })
        .counts_as_accepted()
    );
    assert_eq!(
        counts(&db)?,
        before_counts,
        "the before reads wrote evidence"
    );

    // Approve revision 2. c-side is a same-revision PASS that is not the current freeze.
    sql_exec(
        &db,
        &format!(
            "INSERT INTO specs(spec_id,project_id,sha256,revision) VALUES('s2','{p}','{sha2}',2);
             INSERT INTO requirements(requirement_id,spec_id,title,required_release,release_class)
               VALUES('REQ-1','s2','trace',1,'required');
             INSERT INTO acceptance_criteria(ac_id,requirement_id,spec_id,body,check_id) VALUES
               ('AC-BR','REQ-1','s2','{br}','check-br'),
               ('AC-OR2','REQ-1','s2','{or2}','check-or2'),
               ('AC-CU2','REQ-1','s2','{cu2}','check-cu2');
             INSERT INTO candidates(candidate_id,run_id,git_commit,git_tree,spec_sha256,environment_sha256,test_plan_sha256,source_path,state,created_at) VALUES
               ('c-side','{r}','{commit}','{tree}','{sha2}','{sha2}','{sha2}','/repo','FROZEN','2026-11-26T00:00:04Z'),
               ('c-new','{r}','{commit}','{tree}','{sha2}','{sha2}','{sha2}','/repo','FROZEN','2026-11-26T00:00:05Z');
             INSERT INTO evidence(evidence_id,candidate_id,attempt_id,artifact_id,check_id,kind,outcome,mode,created_at) VALUES
               ('ev-or2','c-side','AT-TRACE','art-1','check-or2','check','PASS','product','2026-11-26T00:00:06Z'),
               ('ev-cu2','c-new','AT-TRACE','art-1','check-cu2','check','PASS','product','2026-11-26T00:00:07Z');
             INSERT INTO acceptance_results(ac_id,spec_id,candidate_id,evidence_id,status,reason) VALUES
               ('AC-OR2','s2','c-side','ev-or2','PASS','ok'),
               ('AC-CU2','s2','c-new','ev-cu2','PASS','ok');
             UPDATE runs SET spec_id='s2' WHERE run_id='{r}';",
            br = lit(&ac("AC-BR", "TEST-BR")),
            or2 = lit(&ac("AC-OR2", "TEST-OR2")),
            cu2 = lit(&ac("AC-CU2", "TEST-CU2"))
        ),
    )?;
    commit_one(
        host,
        "chains/spec-2",
        Some(&run),
        ProducedEventKind::SpecChanged,
        json!({
            "spec_id": "s2",
            "spec_revision": 2,
            "spec_sha256": sha2,
            "from": 1,
            "requirement_id": "REQ-1"
        }),
    )
    .await?;
    commit_one(
        host,
        &child_id("c-new", "frozen"),
        Some(&run),
        ProducedEventKind::CandidateFrozen,
        json!({"candidate_id": "c-new", "spec_sha256": sha2}),
    )
    .await?;
    commit_one(
        host,
        &child_id("ev-or2", "evidence"),
        Some(&run),
        ProducedEventKind::EvidenceRecorded,
        json!({"evidence_id": "ev-or2", "candidate_id": "c-side"}),
    )
    .await?;
    commit_one(
        host,
        &child_id("ev-cu2", "evidence"),
        Some(&run),
        ProducedEventKind::EvidenceRecorded,
        json!({"evidence_id": "ev-cu2", "candidate_id": "c-new"}),
    )
    .await?;
    let kept = sql_rows(
        &db,
        "SELECT event_id, seq FROM events WHERE event_id IN ('chains/spec-1') \
         OR event_id LIKE 'ev-or/evidence' OR event_id LIKE 'ev-cu/evidence' ORDER BY seq",
    )?;
    assert_eq!(kept[0][1], spec_seq.to_string());
    assert!(kept.iter().any(|row| row[1] == ev_or_seq.to_string()));
    assert!(kept.iter().any(|row| row[1] == ev_cu_seq.to_string()));
    let again = pages(
        host,
        &format!("/v1/runs/{run}/timeline?after_seq=0&watermark={h0}&limit=2"),
    )
    .await?;
    assert_eq!(again, timeline, "the H0 page keeps seq, refs and identity");

    let after_counts_before_read = counts(&db)?;
    let run_after = get(host, &format!("/v1/runs/{run}")).await?;
    assert_eq!(run_after.status, 200, "{:?}", run_after.json());
    let trace2 = run_after.json()?["projection"]["trace"].clone();
    let frozen_export = trace2.clone();
    let nodes2 = hoh_core::trace::labelled_nodes(&trace2);
    assert_eq!(trace2, frozen_export);
    assert_eq!(trace2["spec_revision"], 2);
    assert_eq!(trace2["candidate_id"], "c-new");
    let broken2 = ids_of(&trace2, "broken", "id");
    assert!(broken2.contains(&"TEST-BR".to_owned()), "{broken2:?}");
    assert!(!broken2.contains(&"TEST-CU2".to_owned()), "{broken2:?}");
    let orphan2 = ids_of(&trace2, "orphan", "ac_id");
    let stale2 = ids_of(&trace2, "stale", "ac_id");
    assert!(
        orphan2.contains(&"AC-OR".to_owned()),
        "M3 keeps the old PASS in orphan: {orphan2:?}"
    );
    assert!(orphan2.contains(&"AC-CU".to_owned()), "{orphan2:?}");
    assert!(orphan2.contains(&"AC-OR2".to_owned()), "{orphan2:?}");
    assert!(!orphan2.contains(&"AC-CU2".to_owned()), "{orphan2:?}");
    assert!(stale2.contains(&"AC-OR".to_owned()), "{stale2:?}");
    assert!(stale2.contains(&"AC-CU".to_owned()), "{stale2:?}");
    assert!(
        !stale2.contains(&"AC-OR2".to_owned()),
        "same-revision side chain is not stale: {stale2:?}"
    );
    assert!(!stale2.contains(&"AC-CU2".to_owned()), "{stale2:?}");
    let old_labels: Vec<_> = nodes2
        .iter()
        .filter(|n| n.id.starts_with("AC-OR@1/") || n.id.starts_with("AC-CU@1/"))
        .collect();
    assert_eq!(
        old_labels.len(),
        2,
        "{:?}",
        nodes2.iter().map(|n| (&n.id, n.label)).collect::<Vec<_>>()
    );
    assert!(
        old_labels
            .iter()
            .all(|n| n.label == hoh_core::trace::TraceLabel::Stale)
    );
    assert!(old_labels.iter().all(|n| !n.label.counts_as_accepted()));
    let side = nodes2
        .iter()
        .find(|n| n.id.starts_with("AC-OR2@"))
        .ok_or("AC-OR2")?;
    assert_eq!(side.label, hoh_core::trace::TraceLabel::Orphan);
    let current = nodes2
        .iter()
        .find(|n| n.id.starts_with("AC-CU2@"))
        .ok_or("AC-CU2")?;
    assert_eq!(current.label, hoh_core::trace::TraceLabel::Current);
    assert!(current.label.counts_as_accepted());
    let broken_node = nodes2
        .iter()
        .find(|n| n.id == "TEST-BR")
        .ok_or("TEST-BR label")?;
    assert_eq!(broken_node.label, hoh_core::trace::TraceLabel::Broken);
    assert!(!broken_node.label.counts_as_accepted());

    let diags2 = evidence_diag(host, &run).await?;
    assert_eq!(diag(&diags2, "ev-or"), "stale");
    assert_eq!(diag(&diags2, "ev-cu"), "stale");
    assert_eq!(diag(&diags2, "ev-or2"), "orphan");
    assert_eq!(diag(&diags2, "ev-cu2"), "current");
    assert_eq!(
        hoh_client::timeline::trace_label(hoh_core::trace::ChainFacts {
            stale: true,
            orphan: true,
            broken: true,
        })
        .as_str(),
        "stale"
    );
    assert_eq!(
        counts(&db)?,
        after_counts_before_read,
        "the after reads wrote evidence"
    );
    Ok(())
}
