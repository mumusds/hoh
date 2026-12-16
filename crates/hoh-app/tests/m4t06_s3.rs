//! M4-T06 S3: getRun.projection.progress (AC-014-02) and the host half of AC-014-04.
//! Self-test, not acceptance. The TUI half (Focus, status page, test_014_04) is S4.
//! No test in this file is named test_014_04: S4 names that once the PTY half is proven.
//! waiting_service from Pi's native auto-retry is asserted here on the recorded fault fixture; the
//! retry, run.waiting and schedule.round producers are asserted in hoh-core
//! (persistence::activity_projection tests) through the store's own producers (M4T06S3-102).
//! The three host activity tests use the debug-only fixture seams
//! (`debug_insert_unplanned_task`, `debug_restamp_event`; CR-028 §5.1). A release
//! build lists those tests as ignored.

#![forbid(clippy::disallowed_methods)]
#![forbid(unsafe_code)]

use hoh_app::host::{Host, HostConfig};
use hoh_core::persistence::selftest::{PROBE_ARG, ProbeCommand};
use serde_json::{Value, json};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

type R<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

/// A task-prefixed directory under the caller's `TMPDIR`. The dev brief points
/// `TMPDIR` at the project disk; a literal machine home in this source fails
/// the machine-path scan and CI (docs/24 §2.10).
fn tmp_dir(name: &str) -> R<tempfile::TempDir> {
    Ok(tempfile::Builder::new()
        .prefix(&format!("m4t06-s3-{name}-"))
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

async fn start_host(project: &std::path::Path) -> R<Host> {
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

async fn http_req(host: &Host, method: &str, path: &str, body: Option<&[u8]>) -> R<Reply> {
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
    http_req(host, "GET", path, None).await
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
    let reply = http_req(host, "POST", "/v1/commands", Some(&body)).await?;
    assert_eq!(
        reply.status,
        202,
        "StartRun {key}: {}",
        String::from_utf8_lossy(&reply.body)
    );
    Ok(reply.json()?["run_id"]
        .as_str()
        .ok_or("missing run_id")?
        .to_owned())
}

fn seed_sql(db: &std::path::Path, sql: &str) -> R {
    let status = std::process::Command::new("python3")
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
        .status()?;
    if !status.success() {
        return Err(format!("seed_sql failed with {status}").into());
    }
    Ok(())
}

fn progress_zero(candidate: Option<&str>) -> Value {
    json!({
        "spec_id": null,
        "spec_revision": null,
        "candidate_id": candidate,
        "requirements_total": 0,
        "requirements_accepted": 0,
        "requirements_degraded": 0,
        "issues_open": 0,
        "issues_reopened": 0,
        "scope_added": 0,
        "scope_removed": 0
    })
}

/// No approved spec is 0/0 and not complete. Kills a getRun that omits projection.progress or treats 0/0 as done.
#[tokio::test]
async fn test_014_02_get_run_without_spec_is_zero_and_not_complete() -> R {
    let dir = tmp_dir("nospec")?;
    let host = start_host(dir.path()).await?;
    let run = start_run(&host, "s3-nospec").await?;
    let reply = get(&host, &format!("/v1/runs/{run}")).await?;
    assert_eq!(
        reply.status,
        200,
        "{}",
        String::from_utf8_lossy(&reply.body)
    );
    let body = reply.json()?;
    let acceptance = &body["projection"]["acceptance"];
    assert_eq!(
        acceptance["total"], 0,
        "AC counts stay on projection.acceptance"
    );
    assert_eq!(acceptance["accepted"], 0);
    assert_eq!(acceptance["passing"], 0);
    assert!(acceptance.get("requirements_accepted").is_none());
    let progress = &body["projection"]["progress"];
    assert!(
        progress.get("complete").is_none(),
        "complete is not a ProgressProjection field: {progress}"
    );
    assert_eq!(progress, &progress_zero(None));
    assert!(host.shutdown().await);
    Ok(())
}

/// The three-requirement example through the real getRun route, plus the previous-revision diff and issue counts.
/// Kills a host that counts ACs, counts DEGRADED in the numerator, or drops an out-of-scope requirement.
#[tokio::test]
async fn test_014_02_get_run_three_requirements_and_scope_diff() -> R {
    let dir = tmp_dir("three")?;
    let host = start_host(dir.path()).await?;
    let run = start_run(&host, "s3-three").await?;
    let project = host.project_id.clone();
    let sha_prev = "b".repeat(64);
    let sha_cur = "a".repeat(64);
    let commit = "1".repeat(40);
    seed_sql(
        &dir.path().join(".hoh/state.db"),
        &format!(
            "
            INSERT INTO specs(spec_id,project_id,sha256,revision) VALUES
              ('spec-prev','{project}','{sha_prev}',1),
              ('spec-cur','{project}','{sha_cur}',2);
            INSERT INTO requirements(requirement_id,spec_id,title,required_release,release_class) VALUES
              ('RQ1','spec-prev','prev',1,'required'),
              ('RQ3','spec-prev','prev',1,'required'),
              ('RQ-old','spec-prev','prev',1,'required'),
              ('RQ1','spec-cur','one',1,'required'),
              ('RQ2','spec-cur','two',0,'degradable'),
              ('RQ3','spec-cur','three',1,'required');
            INSERT INTO acceptance_criteria(ac_id,requirement_id,spec_id,body,check_id) VALUES
              ('AC1','RQ1','spec-cur','{{\"test_id\":\"TEST-S3-01\"}}','check-1'),
              ('AC2','RQ2','spec-cur','{{\"test_id\":\"TEST-S3-02\"}}','check-2'),
              ('AC3','RQ3','spec-cur','{{\"test_id\":\"TEST-S3-03\"}}','check-3');
            UPDATE runs SET spec_id='spec-cur' WHERE run_id='{run}';
            INSERT INTO tasks(task_id,run_id,spec_id,state,role,writer,created_seq) VALUES
              ('task-s3','{run}','spec-cur','RUNNING','developer',1,1);
            INSERT INTO attempts(attempt_id,task_id,state,role_epoch,host_epoch,config_revision,started_at) VALUES
              ('att-s3','task-s3','SETTLED',1,1,1,'2026-12-03T00:00:00Z');
            INSERT INTO task_requirements(task_id,requirement_id,spec_id) VALUES
              ('task-s3','RQ1','spec-cur'),
              ('task-s3','RQ2','spec-cur');
            INSERT INTO candidates(candidate_id,run_id,git_commit,git_tree,spec_sha256,environment_sha256,test_plan_sha256,source_path,state,created_at)
              VALUES('cand-s3','{run}','{commit}','{commit}','{sha_cur}','{sha_cur}','{sha_cur}','/repo','ACCEPTED','2026-12-03T00:00:01Z');
            INSERT INTO artifacts(artifact_id,sha256,path,bytes,mime) VALUES
              ('art-1','{sha_cur}','evidence/s3-1.json',2,'application/json'),
              ('art-2','{sha_prev}','evidence/s3-2.json',2,'application/json'),
              ('art-3','{c}','evidence/s3-3.json',2,'application/json');
            INSERT INTO evidence(evidence_id,candidate_id,attempt_id,artifact_id,check_id,kind,outcome,mode,created_at) VALUES
              ('ev-1','cand-s3','att-s3','art-1','check-1','check','PASS','product','2026-12-03T00:00:02Z'),
              ('ev-2','cand-s3','att-s3','art-2','check-2','check','DEGRADED','product','2026-12-03T00:00:03Z'),
              ('ev-3','cand-s3','att-s3','art-3','check-3','check','FAIL','product','2026-12-03T00:00:04Z');
            INSERT INTO acceptance_results(ac_id,spec_id,candidate_id,evidence_id,status,reason) VALUES
              ('AC1','spec-cur','cand-s3','ev-1','PASS',NULL),
              ('AC2','spec-cur','cand-s3','ev-2','DEGRADED',NULL),
              ('AC3','spec-cur','cand-s3','ev-3','FAIL',NULL);
            INSERT INTO issues(issue_id,run_id,fingerprint,severity,state,description) VALUES
              ('iss-open','{run}','fp-open','medium','OPEN','open'),
              ('iss-re','{run}','fp-re','low','REOPENED','reopened'),
              ('iss-done','{run}','fp-done','low','RESOLVED','resolved');
            ",
            c = "c".repeat(64),
        ),
    )?;
    let reply = get(&host, &format!("/v1/runs/{run}")).await?;
    assert_eq!(
        reply.status,
        200,
        "{}",
        String::from_utf8_lossy(&reply.body)
    );
    let body = reply.json()?;
    let acceptance = &body["projection"]["acceptance"];
    assert_eq!(acceptance["candidate_id"], "cand-s3");
    assert_eq!(acceptance["candidate_state"], "ACCEPTED");
    assert_eq!(
        acceptance["total"], 3,
        "AC count, not the requirement count"
    );
    assert_eq!(acceptance["passing"], 2);
    assert_eq!(acceptance["accepted"], 2);
    assert!(acceptance.get("requirements_total").is_none());
    assert_eq!(
        &body["projection"]["progress"],
        &json!({
            "spec_id": "spec-cur",
            "spec_revision": 2,
            "candidate_id": "cand-s3",
            "requirements_total": 3,
            "requirements_accepted": 1,
            "requirements_degraded": 1,
            "issues_open": 1,
            // iss-done is stored RESOLVED with no resolving fact, so the state function reopens it.
            // Counting the stored column would leave reopened at 1.
            "issues_reopened": 2,
            "scope_added": 1,
            "scope_removed": 1
        })
    );

    seed_sql(
        &dir.path().join(".hoh/state.db"),
        "UPDATE candidates SET state='FROZEN' WHERE candidate_id='cand-s3';",
    )?;
    let frozen = get(&host, &format!("/v1/runs/{run}")).await?.json()?;
    assert_eq!(frozen["projection"]["acceptance"]["accepted"], 0);
    assert_eq!(
        frozen["projection"]["progress"]["requirements_accepted"], 0,
        "a FROZEN candidate does not keep the numerator"
    );
    assert_eq!(frozen["projection"]["progress"]["requirements_total"], 3);
    assert_eq!(frozen["projection"]["progress"]["candidate_id"], "cand-s3");
    assert!(host.shutdown().await);
    Ok(())
}

/// M4T06S3-103: a PASS row whose evidence lost its artefact is not a valid acceptance (AC-013-03), so
/// its requirement leaves the numerator while the row's label stays PASS. Kills counting a satisfied
/// label whose chain is not current (reviewer mutant M3).
#[tokio::test]
async fn test_014_02_get_run_pass_row_without_its_artefact_is_not_accepted() -> R {
    let dir = tmp_dir("artefact")?;
    let host = start_host(dir.path()).await?;
    let run = start_run(&host, "s3-artefact").await?;
    let project = host.project_id.clone();
    let sha = "a".repeat(64);
    let commit = "1".repeat(40);
    let db = dir.path().join(".hoh/state.db");
    seed_sql(
        &db,
        &format!(
            "
            INSERT INTO specs(spec_id,project_id,sha256,revision) VALUES ('spec-art','{project}','{sha}',1);
            INSERT INTO requirements(requirement_id,spec_id,title,required_release,release_class) VALUES
              ('RQ1','spec-art','one',1,'required');
            INSERT INTO acceptance_criteria(ac_id,requirement_id,spec_id,body,check_id) VALUES
              ('AC1','RQ1','spec-art','{{\"test_id\":\"TEST-S3-01\"}}','check-1');
            UPDATE runs SET spec_id='spec-art' WHERE run_id='{run}';
            INSERT INTO tasks(task_id,run_id,spec_id,state,role,writer,created_seq) VALUES
              ('task-art','{run}','spec-art','RUNNING','developer',1,1);
            INSERT INTO attempts(attempt_id,task_id,state,role_epoch,host_epoch,config_revision,started_at) VALUES
              ('att-art','task-art','SETTLED',1,1,1,'2026-12-03T00:00:00Z');
            INSERT INTO task_requirements(task_id,requirement_id,spec_id) VALUES ('task-art','RQ1','spec-art');
            INSERT INTO candidates(candidate_id,run_id,git_commit,git_tree,spec_sha256,environment_sha256,test_plan_sha256,source_path,state,created_at)
              VALUES('cand-art','{run}','{commit}','{commit}','{sha}','{sha}','{sha}','/repo','ACCEPTED','2026-12-03T00:00:01Z');
            INSERT INTO artifacts(artifact_id,sha256,path,bytes,mime) VALUES
              ('art-art','{sha}','evidence/s3-art.json',2,'application/json');
            INSERT INTO evidence(evidence_id,candidate_id,attempt_id,artifact_id,check_id,kind,outcome,mode,created_at) VALUES
              ('ev-art','cand-art','att-art','art-art','check-1','check','PASS','product','2026-12-03T00:00:02Z');
            INSERT INTO acceptance_results(ac_id,spec_id,candidate_id,evidence_id,status,reason) VALUES
              ('AC1','spec-art','cand-art','ev-art','PASS',NULL);
            "
        ),
    )?;
    let path = format!("/v1/runs/{run}");
    let before = get(&host, &path).await?.json()?;
    assert_eq!(before["projection"]["acceptance"]["passing"], 1, "{before}");
    assert_eq!(before["projection"]["progress"]["requirements_accepted"], 1);
    // The PASS row stays; only its evidence's artefact row is gone.
    seed_sql(&db, "DELETE FROM artifacts WHERE artifact_id='art-art';")?;
    let after = get(&host, &path).await?.json()?;
    assert_eq!(
        after["projection"]["acceptance"]["passing"], 0,
        "the chain is not current: {after}"
    );
    assert_eq!(
        after["projection"]["progress"]["requirements_accepted"], 0,
        "a PASS label without its artefact is not an acceptance: {}",
        after["projection"]["progress"]
    );
    assert_eq!(after["projection"]["progress"]["requirements_total"], 1);
    assert!(host.shutdown().await);
    Ok(())
}

#[cfg(debug_assertions)]
fn binding<'a>(body: &'a Value, role: &str) -> R<&'a Value> {
    body["projection"]["activity"]["bindings"]
        .as_array()
        .ok_or("projection.activity.bindings is not an array")?
        .iter()
        .find(|row| row["role"] == role)
        .ok_or_else(|| format!("no activity binding for {role}").into())
}

#[cfg(debug_assertions)]
fn assert_no_total(cost: &Value) {
    let keys: Vec<&str> = cost
        .as_object()
        .map(|o| o.keys().map(String::as_str).collect())
        .unwrap_or_default();
    assert!(
        !keys.iter().any(|k| *k == "total" || k.contains("total")),
        "cost must not carry a total: {cost}"
    );
}

#[cfg(debug_assertions)]
fn fixture_normalizer(
    mode: hoh_agents::public_stream::Mode,
    version: &str,
) -> R<hoh_agents::public_stream::Normalizer> {
    use hoh_agents::compat::{
        AgentEntry, CompatManifest, SUITE_SET_SHA256, SuiteCase, SuiteStatus, Transport, admission,
        fixtures, public,
    };
    use hoh_core::config::Agent;

    // Fixture admission, not a live compatibility claim. Batch2 T11 S1-d requires the channel's own
    // authorization; exercise the same constructor as production with a manifest made here.
    let transport = mode.transport();
    let agent = match transport {
        Transport::StreamJson => Agent::Claude,
        Transport::AppServer | Transport::Exec => Agent::Codex,
        Transport::Rpc => Agent::Pi,
    };
    let family = public::table()?
        .of(transport)
        .find(|family| family.active)
        .ok_or("no active fixture family")?;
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
                  "run_at": "2026-12-03T00:00:00Z", "cases": cases}
    }))?;
    let manifest = CompatManifest::new([(agent, entry.clone())].into());
    let grant = admission::Admission::of(Some(&manifest), agent, &entry, &SUITE_SET_SHA256, None)
        .grant(transport);
    assert!(grant.granted().is_some(), "fixture admission: {grant:?}");
    Ok(hoh_agents::public_stream::Normalizer::admitted(&grant))
}

#[cfg(debug_assertions)]
async fn record_native(
    host: &Host,
    attempt: &str,
    epoch: i64,
    mode: hoh_agents::public_stream::Mode,
    version: &str,
    frames: &[Value],
) -> R<Vec<i64>> {
    let mut normalizer = fixture_normalizer(mode, version)?;
    let mut seqs = Vec::new();
    for (i, frame) in frames.iter().enumerate() {
        let parts = normalizer.feed(frame, (i as u64) + 1);
        if parts.is_empty() {
            return Err(format!("producer emitted no part for {frame}").into());
        }
        for part in parts {
            let seq = host
                .store()
                .record_public(attempt, epoch, part)
                .await
                .map_err(|e| format!("record_public {attempt}: {e}"))?
                .ok_or("record_public returned no seq")?;
            seqs.push(seq);
        }
    }
    Ok(seqs)
}

#[cfg(debug_assertions)]
async fn restamp(host: &Host, seq: i64, at: &str) -> R {
    host.store()
        .debug_restamp_event(seq, at)
        .await
        .map_err(|e| format!("restamp {seq}: {e}"))?;
    Ok(())
}

#[cfg(debug_assertions)]
fn running(db: &std::path::Path, attempt: &str, pid: i64) -> R {
    seed_sql(
        db,
        &format!(
            "UPDATE attempts SET state='RUNNING', pid={pid}, started_at='2026-12-03T00:00:00Z' WHERE attempt_id='{attempt}';"
        ),
    )
}

#[cfg(debug_assertions)]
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

/// Tool running, the conflicting summary, t1→t2, compaction, and Commander with no turn.
#[cfg(debug_assertions)]
/// Kills a projection that lets the summary replace tool_running or requirements_accepted,
/// that keeps t1 after the tool-end fact, or that treats Commander as idle.
#[tokio::test]
async fn host_role_activity_follows_committed_tool_and_compaction_facts() -> R {
    use hoh_agents::public_stream::Mode;
    let dir = tmp_dir("act")?;
    let host = start_host(dir.path()).await?;
    let run = start_run(&host, "s3-act").await?;
    let project = host.project_id.clone();
    let sha = "d".repeat(64);
    let db = dir.path().join(".hoh/state.db");
    seed_sql(
        &db,
        &format!(
            "INSERT INTO specs(spec_id,project_id,sha256,revision) VALUES('spec-act','{project}','{sha}',1);
             UPDATE runs SET spec_id='spec-act' WHERE run_id='{run}';"
        ),
    )?;
    prepare_role(&host, &run, "task-dev", "att-dev", "developer", "claude", 1).await?;
    running(&db, "att-dev", 4101)?;
    let before = get(&host, &format!("/v1/runs/{run}")).await?.json()?;
    let accepted_before = before["projection"]["progress"]["requirements_accepted"].clone();

    let started = record_native(
        &host,
        "att-dev",
        1,
        Mode::Claude,
        "2.1.318",
        &[json!({
            "type": "assistant",
            "uuid": "u-tool",
            "message": {
                "id": "m-tool",
                "content": [{ "type": "tool_use", "id": "call-1", "name": "read", "input": { "path": "a.txt" } }]
            }
        })],
    )
    .await?;
    restamp(&host, started[0], "2026-12-03T01:00:01Z").await?;
    let at_start = get(&host, &format!("/v1/runs/{run}")).await?.json()?;
    let dev = binding(&at_start, "developer")?;
    assert_eq!(dev["state"], "tool_running");
    assert_eq!(dev["last_activity_at"], "2026-12-03T01:00:01Z");
    assert!(dev["analysis"].is_null(), "no summary yet: {dev}");
    assert_eq!(
        at_start["projection"]["progress"]["requirements_accepted"],
        accepted_before
    );

    let summary = record_native(
        &host,
        "att-dev",
        1,
        Mode::Claude,
        "2.1.318",
        &[json!({
            "type": "assistant",
            "uuid": "u-summary",
            "message": { "id": "m-summary", "content": [{ "type": "text", "text": "任务已完成" }] }
        })],
    )
    .await?;
    restamp(&host, summary[0], "2026-12-03T01:00:01.500Z").await?;
    let at_summary = get(&host, &format!("/v1/runs/{run}")).await?.json()?;
    let dev = binding(&at_summary, "developer")?;
    assert_eq!(
        dev["state"], "tool_running",
        "the summary must not replace the tool"
    );
    assert_eq!(dev["analysis"], "任务已完成");
    // The summary is an assistant message of the binding: an activity fact (CTO ruling on M4T06S3-106).
    assert_eq!(dev["last_activity_at"], "2026-12-03T01:00:01.500Z");
    assert_eq!(
        at_summary["projection"]["progress"]["requirements_accepted"], accepted_before,
        "analysis must not change accepted"
    );

    let ended = record_native(
        &host,
        "att-dev",
        1,
        Mode::Claude,
        "2.1.318",
        &[json!({
            "type": "user",
            "uuid": "u-end",
            "message": { "content": [{ "type": "tool_result", "tool_use_id": "call-1", "content": "ok" }] }
        })],
    )
    .await?;
    restamp(&host, ended[0], "2026-12-03T01:00:02Z").await?;
    let at_end = get(&host, &format!("/v1/runs/{run}")).await?.json()?;
    let dev = binding(&at_end, "developer")?;
    assert_eq!(dev["state"], "idle");
    assert_eq!(dev["last_activity_at"], "2026-12-03T01:00:02Z");
    assert_ne!(dev["last_activity_at"], "2026-12-03T01:00:01Z");

    let compacting = record_native(
        &host,
        "att-dev",
        1,
        Mode::CodexAppServer,
        "0.166.0",
        &[json!({
            "method": "item/started",
            "params": { "item": { "id": "comp-1", "type": "contextCompaction" } }
        })],
    )
    .await?;
    restamp(&host, compacting[0], "2026-12-03T01:00:03Z").await?;
    let at_compact = get(&host, &format!("/v1/runs/{run}")).await?.json()?;
    let dev = binding(&at_compact, "developer")?;
    assert_eq!(dev["state"], "compacting");
    assert_eq!(dev["last_activity_at"], "2026-12-03T01:00:03Z");

    let commander = binding(&at_compact, "commander")?;
    assert_eq!(commander["state"], "monitoring");
    assert_eq!(commander["last_activity_at"], "unknown");
    assert!(commander["analysis"].is_null());
    assert!(host.shutdown().await);
    Ok(())
}

/// Context percent, a missing used, a missing limit, known-partial cost, and a new role_epoch.
/// Kills a percent of 0 for a missing side, a summed cost, and an old epoch's tokens on the new epoch.
#[cfg(debug_assertions)]
#[tokio::test]
async fn host_usage_percent_partial_cost_and_new_epoch() -> R {
    use hoh_agents::public_stream::Mode;
    let dir = tmp_dir("use")?;
    let host = start_host(dir.path()).await?;
    let run = start_run(&host, "s3-use").await?;
    let project = host.project_id.clone();
    let sha = "e".repeat(64);
    let db = dir.path().join(".hoh/state.db");
    seed_sql(
        &db,
        &format!(
            "INSERT INTO specs(spec_id,project_id,sha256,revision) VALUES('spec-use','{project}','{sha}',1);
             UPDATE runs SET spec_id='spec-use' WHERE run_id='{run}';"
        ),
    )?;
    prepare_role(&host, &run, "task-dev", "att-dev", "developer", "claude", 1).await?;
    prepare_role(&host, &run, "task-qa", "att-qa", "qa", "pi", 1).await?;
    prepare_role(&host, &run, "task-rev", "att-rev", "reviewer", "claude", 1).await?;
    running(&db, "att-dev", 4201)?;
    running(&db, "att-qa", 4202)?;
    running(&db, "att-rev", 4203)?;
    record_native(
        &host,
        "att-dev",
        1,
        Mode::Claude,
        "2.1.318",
        &[
            json!({
                "type": "assistant",
                "uuid": "u-cost-a",
                "parent_tool_use_id": null,
                "message": {
                    "id": "msg-cost-1",
                    "model": "claude-x",
                    "content": [{ "type": "text", "text": "ok" }],
                    "usage": {
                        "input_tokens": 25,
                        "cache_creation_input_tokens": 0,
                        "cache_read_input_tokens": 0
                    }
                }
            }),
            json!({
                "type": "result",
                "subtype": "success",
                "uuid": "u-cost",
                "usage": { "input_tokens": 25, "output_tokens": 1 },
                "total_cost_usd": 1.25,
                "modelUsage": { "claude-x": { "canonicalModel": "claude-x", "contextWindow": 100 } }
            }),
        ],
    )
    .await?;
    record_native(
        &host,
        "att-qa",
        1,
        Mode::Pi,
        "1.6.0",
        &[json!({
            "type": "message_end",
            "message": {
                "role": "assistant",
                "responseId": "pi-1",
                "content": [],
                "usage": { "input": 10, "output": 1, "totalTokens": 11 }
            }
        })],
    )
    .await?;
    record_native(
        &host,
        "att-rev",
        1,
        Mode::Claude,
        "2.1.318",
        &[json!({
            "type": "result",
            "subtype": "success",
            "uuid": "u-noused",
            "usage": { "output_tokens": 1 },
            "modelUsage": { "claude-x": { "canonicalModel": "claude-x", "contextWindow": 100 } }
        })],
    )
    .await?;
    let body = get(&host, &format!("/v1/runs/{run}")).await?.json()?;
    let dev = binding(&body, "developer")?;
    assert_eq!(
        dev["context"],
        json!({"used": 25, "limit": 100, "percent": 25})
    );
    assert!(
        binding(&body, "qa")?["context"].is_null(),
        "missing limit is null"
    );
    assert!(
        binding(&body, "reviewer")?["context"].is_null(),
        "missing used is null"
    );
    let cost = &body["projection"]["activity"]["cost"];
    assert_eq!(cost["status"], "known_partial");
    assert_no_total(cost);
    let known = cost["known"].as_array().ok_or("known")?;
    assert!(
        known
            .iter()
            .any(|row| row["role"] == "developer" && row["cost_usd"] == 1.25),
        "developer cost missing: {cost}"
    );
    assert!(
        !known
            .iter()
            .any(|row| row["cost_usd"] == 1.25 + 0.0 && row["role"] != "developer"),
        "{cost}"
    );
    let missing = cost["missing"].as_array().ok_or("missing")?;
    assert!(
        missing.iter().any(|row| row["role"] == "qa"),
        "qa has no dollars and must be listed: {cost}"
    );

    prepare_role(
        &host,
        &run,
        "task-dev-2",
        "att-dev-2",
        "developer",
        "claude",
        2,
    )
    .await?;
    seed_sql(
        &db,
        &format!(
            "UPDATE role_bindings SET role_epoch=2 WHERE run_id='{run}' AND role='developer';"
        ),
    )?;
    running(&db, "att-dev-2", 4204)?;
    // Epoch 2 has no usage of its own yet. Epoch 1's 25/100 and 1.25 must not carry over.
    let rebound = get(&host, &format!("/v1/runs/{run}")).await?.json()?;
    let dev = binding(&rebound, "developer")?;
    assert_eq!(dev["role_epoch"], 2);
    assert!(
        dev["context"].is_null(),
        "epoch 2 must not keep epoch 1's context: {dev}"
    );
    let cost = &rebound["projection"]["activity"]["cost"];
    assert_no_total(cost);
    let known = cost["known"]
        .as_array()
        .ok_or("known before epoch-2 usage")?;
    assert!(
        !known
            .iter()
            .any(|row| row["role"] == "developer" && row["cost_usd"] == 1.25),
        "old epoch cost must not remain on the new binding: {cost}"
    );
    record_native(
        &host,
        "att-dev-2",
        2,
        Mode::Claude,
        "2.1.318",
        &[
            json!({
                "type": "assistant",
                "uuid": "u-epoch2-a",
                "parent_tool_use_id": null,
                "message": {
                    "id": "msg-epoch2-1",
                    "model": "claude-x",
                    "content": [{ "type": "text", "text": "ok" }],
                    "usage": {
                        "input_tokens": 50,
                        "cache_creation_input_tokens": 0,
                        "cache_read_input_tokens": 0
                    }
                }
            }),
            json!({
                "type": "result",
                "subtype": "success",
                "uuid": "u-epoch2",
                "usage": { "input_tokens": 50, "output_tokens": 1 },
                "total_cost_usd": 0.2,
                "modelUsage": { "claude-x": { "canonicalModel": "claude-x", "contextWindow": 100 } }
            }),
        ],
    )
    .await?;
    let next = get(&host, &format!("/v1/runs/{run}")).await?.json()?;
    let dev = binding(&next, "developer")?;
    assert_eq!(dev["role_epoch"], 2);
    assert_eq!(
        dev["context"],
        json!({"used": 50, "limit": 100, "percent": 50}),
        "epoch 2 must not keep epoch 1's 25/100"
    );
    let cost = &next["projection"]["activity"]["cost"];
    assert_no_total(cost);
    let known = cost["known"].as_array().ok_or("known after rebind")?;
    assert!(
        known.iter().any(|row| row["role"] == "developer"
            && row["role_epoch"] == 2
            && row["cost_usd"] == 0.2),
        "{cost}"
    );
    assert!(
        !known
            .iter()
            .any(|row| row["role"] == "developer" && row["cost_usd"] == 1.25),
        "old epoch cost must not remain: {cost}"
    );
    assert!(host.shutdown().await);
    Ok(())
}

/// A RUNNING attempt with a pid and no public activity is unknown, not idle and not a zero.
#[cfg(debug_assertions)]
#[tokio::test]
async fn host_process_alive_without_public_facts_is_unknown() -> R {
    let dir = tmp_dir("alive")?;
    let host = start_host(dir.path()).await?;
    let run = start_run(&host, "s3-alive").await?;
    let project = host.project_id.clone();
    let sha = "f".repeat(64);
    let db = dir.path().join(".hoh/state.db");
    seed_sql(
        &db,
        &format!(
            "INSERT INTO specs(spec_id,project_id,sha256,revision) VALUES('spec-alive','{project}','{sha}',1);
             UPDATE runs SET spec_id='spec-alive' WHERE run_id='{run}';"
        ),
    )?;
    prepare_role(
        &host,
        &run,
        "task-res",
        "att-res",
        "researcher",
        "claude",
        1,
    )
    .await?;
    running(&db, "att-res", 4301)?;
    let body = get(&host, &format!("/v1/runs/{run}")).await?.json()?;
    let row = binding(&body, "researcher")?;
    assert_eq!(row["state"], "unknown");
    assert_eq!(row["reason"], "process_alive");
    assert_eq!(row["last_activity_at"], "unknown");
    assert!(row["context"].is_null());
    assert!(row["analysis"].is_null());
    assert_ne!(row["state"], "idle");
    assert!(host.shutdown().await);
    Ok(())
}

/// Release does not compile the debug-only fixture seams these tests call (CR-028 §5.1).
/// 等待服务 from Pi's native wait (CTO ruling on M4T06S3-102): the recorded 429 fault
/// (`tests/fixtures/protocol/_provider-faults/pi/1.6.0/rpc-fault-429-retry-after`) through Pi's
/// public-stream parser (public_stream.rs:1036-1044) and `record_public`: its `auto_retry_start`
/// is waiting_service at that fact's commit time; `auto_retry_end` ends it.
#[cfg(debug_assertions)]
#[tokio::test]
async fn host_pi_auto_retry_is_waiting_service_until_it_ends() -> R {
    use hoh_agents::public_stream::Mode;
    let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures/protocol/_provider-faults/pi/1.6.0/rpc-fault-429-retry-after/stdout.jsonl");
    let frames: Vec<Value> = std::fs::read_to_string(&fixture)?
        .lines()
        .map(serde_json::from_str)
        .collect::<Result<_, _>>()?;
    let first_retry = frames
        .iter()
        .position(|f| f["type"] == "auto_retry_start")
        .ok_or("no auto_retry_start in the fixture")?;
    let dir = tmp_dir("pi-retry")?;
    let host = start_host(dir.path()).await?;
    let run = start_run(&host, "s3-pi-retry").await?;
    let project = host.project_id.clone();
    let db = dir.path().join(".hoh/state.db");
    seed_sql(
        &db,
        &format!(
            "INSERT INTO specs(spec_id,project_id,sha256,revision) VALUES('spec-pi','{project}','{sha}',1);
             UPDATE runs SET spec_id='spec-pi' WHERE run_id='{run}';",
            sha = "e".repeat(64)
        ),
    )?;
    prepare_role(&host, &run, "task-pi", "att-pi", "developer", "pi", 1).await?;
    running(&db, "att-pi", 4103)?;
    let mut normalizer = fixture_normalizer(Mode::Pi, "1.6.0")?;
    let mut retry_seq = None;
    for (i, frame) in frames.iter().enumerate() {
        for part in normalizer.feed(frame, (i as u64) + 1) {
            let retry = part.activity.as_deref() == Some("auto_retry_start");
            let seq = host
                .store()
                .record_public("att-pi", 1, part)
                .await
                .map_err(|e| format!("record_public: {e}"))?
                .ok_or("record_public returned no seq")?;
            if retry && i == first_retry {
                retry_seq = Some(seq);
            }
        }
        if i == first_retry {
            let seq = retry_seq.ok_or("the parser emitted no auto_retry_start part")?;
            restamp(&host, seq, "2026-12-03T02:00:00Z").await?;
            let body = get(&host, &format!("/v1/runs/{run}")).await?.json()?;
            let dev = binding(&body, "developer")?;
            assert_eq!(dev["state"], "waiting_service", "{dev}");
            assert_eq!(dev["last_activity_at"], "2026-12-03T02:00:00Z");
        }
    }
    let body = get(&host, &format!("/v1/runs/{run}")).await?.json()?;
    let dev = binding(&body, "developer")?;
    assert_ne!(
        dev["state"], "waiting_service",
        "auto_retry_end ends the wait: {dev}"
    );
    assert!(host.shutdown().await);
    Ok(())
}

#[cfg(not(debug_assertions))]
#[tokio::test]
#[ignore = "the activity fixture needs a task outside a plan and restamped facts from the debug-only seams (CR-028 §5.1); run the debug integration check"]
async fn host_role_activity_follows_committed_tool_and_compaction_facts() -> R {
    Ok(())
}

/// Release does not compile the debug-only fixture seams these tests call (CR-028 §5.1).
#[cfg(not(debug_assertions))]
#[tokio::test]
#[ignore = "the usage fixture needs a task outside a plan and restamped facts from the debug-only seams (CR-028 §5.1); run the debug integration check"]
async fn host_usage_percent_partial_cost_and_new_epoch() -> R {
    Ok(())
}

/// Release does not compile the debug-only fixture seams these tests call (CR-028 §5.1).
#[cfg(not(debug_assertions))]
#[tokio::test]
#[ignore = "process-alive needs a task outside a plan from the debug-only fixture seam (CR-028 §5.1); run the debug integration check"]
async fn host_process_alive_without_public_facts_is_unknown() -> R {
    Ok(())
}

#[cfg(debug_assertions)]
mod ctxhist {
    use super::*;
    use hoh_agents::public_stream::Mode;
    use hoh_core::lifecycle::AttemptState::{self, Prepared, Running, Settled, Starting};
    use hoh_core::persistence::{AttemptFacts, AttemptMove, NewAttempt};

    async fn setup(project: &std::path::Path, agent: &str) -> R<(Host, String)> {
        let host = start_host(project).await?;
        let run = start_run(&host, "ctxhist").await?;
        let db = project.join(".hoh/state.db");
        seed_sql(&db, &format!(
            "INSERT INTO specs(spec_id,project_id,sha256,revision) VALUES('spec-history','{}','{}',1);
             UPDATE runs SET spec_id='spec-history' WHERE run_id='{run}';",
             host.project_id, "e".repeat(64)
        ))?;
        prepare_role(&host, &run, "task-a", "a", "developer", agent, 1).await?;
        seed_sql(
            &db,
            &format!(
                "UPDATE role_bindings SET agent='{agent}', session_id='sess-a'
             WHERE run_id='{run}' AND role='developer';"
            ),
        )?;
        advance(&host, "a", Prepared, Starting).await?;
        advance(&host, "a", Starting, Running).await?;
        Ok((host, run))
    }

    async fn advance(host: &Host, id: &str, from: AttemptState, to: AttemptState) -> R {
        let facts = match to {
            Starting => AttemptFacts {
                started_at: Some("2026-12-03T00:00:00Z".into()),
                resolved_model: Some(format!("row-{id}")),
                ..Default::default()
            },
            Running => AttemptFacts {
                pid: Some(4201),
                ..Default::default()
            },
            Settled => AttemptFacts {
                ended_at: Some("2026-12-03T00:00:01Z".into()),
                ..Default::default()
            },
            _ => return Err("unexpected transition".into()),
        };
        host.store()
            .move_attempt(AttemptMove {
                attempt_id: id.into(),
                from,
                to,
                facts,
            })
            .await?;
        Ok(())
    }

    async fn start_b(host: &Host, run: &str, agent: &str) -> R {
        host.store()
            .debug_insert_unplanned_task(run, "task-b", "developer")
            .await?;
        host.store()
            .create_attempt(NewAttempt {
                attempt_id: "b".into(),
                task_id: "task-b".into(),
                session_id: Some("sess-a".into()),
                role_epoch: 1,
                host_epoch: 1,
                config_revision: 1,
                agent: Some(agent.into()),
            })
            .await?;
        advance(host, "b", Prepared, Starting).await
    }

    fn result(id: &str, model: &str, used: u64, cost: f64) -> Value {
        json!({"type":"result", "subtype":"success", "uuid":id,
            "usage":{"input_tokens":used}, "total_cost_usd":cost,
            "modelUsage":{(model):{"canonicalModel":model,"contextWindow":100}}})
    }

    // Claude reports occupancy on the main-loop assistant frame. The result
    // carries accounting and the model's limit, and publishes that sample.
    fn assistant(id: &str, model: &str, used: u64) -> Value {
        json!({"type":"assistant","uuid":format!("msg-{id}"),"parent_tool_use_id":null,
            "message":{"id":id,"model":model,"content":[{"type":"text","text":"work"}],
                "usage":{"input_tokens":used,"cache_creation_input_tokens":0,"cache_read_input_tokens":0}}})
    }

    fn measurement(id: &str, model: &str, used: u64, cost: f64) -> Vec<Value> {
        vec![assistant(id, model, used), result(id, model, used, cost)]
    }

    fn tool(id: &str) -> Value {
        json!({"type":"assistant","uuid":id,"message":{"id":id,
            "content":[{"type":"tool_use","id":id,"name":"Read","input":{}}]}})
    }

    // DC-CTXUSE H1. Exercise both writes used by Drain: direct submission while
    // RUNNING and handover to the terminal transaction. No seeded events or flags.
    #[tokio::test]
    async fn end_drain_order_and_current_on_the_writer() -> R {
        for (agent, mode, version, frame) in [
            (
                "claude",
                Mode::Claude,
                "2.1.318",
                result("final-a", "old-model", 25, 1.25),
            ),
            (
                "codex",
                Mode::CodexAppServer,
                "0.166.0",
                json!({
                    "method":"thread/tokenUsage/updated", "params":{"tokenUsage":{
                        "total":{"inputTokens":25,"totalTokens":25},
                        "last":{"totalTokens":25},"modelContextWindow":100}}
                }),
            ),
        ] {
            let dir = tmp_dir("ctxhist-drain")?;
            let (host, run) = setup(dir.path(), agent).await?;
            let mut producer = fixture_normalizer(mode, version)?;
            let mut pending = Vec::new();
            if agent == "claude" {
                let mut start = assistant("pending-tool", "old-model", 25);
                start["message"]["content"] = tool("pending-tool")["message"]["content"].take();
                pending.extend(producer.feed(&start, 1));
            }
            pending.extend(producer.feed(&frame, 2));
            let expected_count = if agent == "claude" { 2 } else { 1 };
            assert_eq!(pending.len(), expected_count);
            assert!(pending.iter().all(|part| part.is_end_fact()));
            host.store().keep_unwritten_public("a", 1, pending);
            assert_eq!(
                host.store().debug_unwritten_public_count("a"),
                expected_count
            );
            advance(&host, "a", Running, Settled).await?;
            let snap = get(&host, &format!("/v1/runs/{run}")).await?.json()?;
            let dev = binding(&snap, "developer")?;
            eprintln!(
                "{agent} at H={} after A, before B: context={} ui.last_activity.seq={}",
                snap["watermark"], dev["context"], snap["projection"]["ui"]["last_activity"]["seq"]
            );
            assert_eq!(dev["context"], json!({"used":25,"limit":100,"percent":25}));
            start_b(&host, &run, agent).await?;
            advance(&host, "b", Starting, Running).await?;
            let mut frames = Vec::new();
            if agent == "claude" {
                frames.push(assistant("sample-b", "old-model", 25));
            }
            frames.push(frame);
            record_native(&host, "b", 1, mode, version, &frames).await?;
            if agent == "claude" {
                record_native(&host, "a", 1, mode, version, &[tool("late-tool")]).await?;
            }
            let mut observed = Vec::new();
            for event in host.store().reader()?.events_after(0, 100)? {
                let p = event.payload;
                if !matches!(
                    event.kind.as_str(),
                    "attempt.moved" | "public.activity" | "public.tool_started"
                ) {
                    continue;
                }
                let row = json!([
                    p["attempt_id"],
                    event.kind,
                    p["to"],
                    p["current"],
                    p["usage"]["input_tokens"]
                ]);
                eprintln!("{agent} seq={} {row}", event.seq);
                observed.push(row);
            }
            let mut expected = vec![
                json!(["a", "attempt.moved", "STARTING", null, null]),
                json!(["a", "attempt.moved", "RUNNING", null, null]),
            ];
            if agent == "claude" {
                expected.push(json!(["a", "public.tool_started", null, false, null]));
            }
            expected.extend([
                json!(["a", "public.activity", null, false, 25]),
                json!(["a", "attempt.moved", "SETTLED", null, null]),
                json!(["b", "attempt.moved", "STARTING", null, null]),
                json!(["b", "attempt.moved", "RUNNING", null, null]),
                json!(["b", "public.activity", null, true, 25]),
            ]);
            if agent == "claude" {
                expected.push(json!(["a", "public.tool_started", null, false, null]));
            }
            assert!(host.shutdown().await);
            assert_eq!(observed, expected);
        }
        Ok(())
    }

    const B_TIME: &str = "2026-12-03T01:00:00Z";
    const LATE: &str = "2026-12-03T02:00:00Z";

    async fn write(host: &Host, id: &str, frames: &[Value], at: &str) -> R<i64> {
        let seqs = record_native(host, id, 1, Mode::Claude, "2.1.318", frames).await?;
        assert_eq!(seqs.len(), frames.len());
        let seq = *seqs.last().ok_or("missing public fact")?;
        restamp(host, seq, at).await?;
        Ok(seq)
    }

    fn persisted(host: &Host, seq: i64, id: &str, kind: &str, current: bool) -> R<Value> {
        let row = host
            .store()
            .reader()?
            .events_after(seq - 1, 1)?
            .pop()
            .ok_or("event")?;
        assert_eq!(row.seq, seq);
        assert_eq!(row.kind, kind);
        let p = row.payload;
        assert_eq!(p["attempt_id"], id);
        assert_eq!(p["session_id"], "sess-a");
        assert_eq!(p["role"], "developer");
        assert_eq!(p["role_epoch"], 1);
        assert_eq!(p["current"], current);
        eprintln!(
            "SQL seq={seq} {id} {kind} current={current} at={} activity={} model={} usage={}",
            row.created_at, p["activity"], p["model"], p["usage"]
        );
        Ok(p)
    }

    fn usage(p: &Value, used: u64, cost: f64, model: &str) {
        assert_eq!(p["activity"], "usage");
        assert_eq!(p["usage"]["input_tokens"], used);
        assert_eq!(p["usage"]["context_used"], used);
        assert_eq!(p["usage"]["context_limit"], 100);
        assert_eq!(p["usage"]["cost_usd"], cost);
        assert_eq!(p["model"], model);
    }

    async fn read(host: &Host, path: &str) -> R<Value> {
        let reply = get(host, path).await?;
        assert_eq!(reply.status, 200, "{path}");
        reply.json()
    }

    // H2/H4: losing the late event entirely would also make the current row look right.
    async fn history(host: &Host, run: &str, h: i64, seq: i64, kind: &str, p: &Value) -> R {
        for route in [
            "timeline?level=agent&role=developer&role_epoch=1",
            "events?attempt_id=a",
        ] {
            let path = format!("/v1/runs/{run}/{route}&after_seq={}&watermark={h}", seq - 1);
            let page = read(host, &path).await?;
            let item = page["items"]
                .as_array()
                .ok_or("items")?
                .iter()
                .find(|v| v["seq"] == seq)
                .ok_or("missing history")?;
            assert_eq!(item["attempt_id"], "a");
            assert_eq!(item["kind"], kind);
            if route.starts_with("events") {
                assert_eq!(&item["payload"], p);
            } else {
                assert_eq!(item["block_id"], p["block_id"]);
            }
            eprintln!("{route} H={h} retained A seq={seq} {kind}");
        }
        Ok(())
    }

    // Separate PTYs and real detach/attach. Wait for the header, never for an expected value:
    // on red both clients must actually render the wrong measurement before the assertion.
    fn focus(project: &std::path::Path, run: &str) -> pty::R<String> {
        use pty::{Pty, exit_within, focus_role, screen_until, spawn_in};
        const WAIT: Duration = Duration::from_secs(15);
        let mut term = Pty::new(36, 180)?;
        let mut child = spawn_in(
            &term,
            project,
            &project.join("client"),
            &["attach", run],
            &[],
        )?;
        screen_until(&term, 36, 180, WAIT, |s| s.contains(run))?;
        focus_role(&mut term, 36, 180, "developer")?;
        let screen = screen_until(&term, 36, 180, WAIT, |s| {
            s.contains("聚焦 developer")
                && s.contains("最近活动 ")
                && s.contains("上下文 ")
                && s.contains("费用 ")
        })?;
        term.send(b"\x03")?;
        screen_until(&term, 36, 180, WAIT, |s| s.contains("> 脱离"))?;
        term.send(b"\r")?;
        assert_eq!(exit_within(&mut child, WAIT)?.code(), Some(0));
        Ok(screen)
    }

    struct Observation {
        snapshot: Value,
        screens: Vec<String>,
    }

    impl Observation {
        async fn collect(host: &Host, project: &std::path::Path, run: &str) -> R<Self> {
            let snapshot = read(host, &format!("/v1/runs/{run}")).await?;
            let dev = binding(&snapshot, "developer")?;
            eprintln!(
                "HTTP H={} dev={dev} cost={} ui.last_activity={}",
                snapshot["watermark"],
                snapshot["projection"]["activity"]["cost"],
                snapshot["projection"]["ui"]["last_activity"]
            );
            let mut screens = Vec::new();
            for client in ["attach", "reconnect"] {
                let screen = focus(project, run).map_err(|e| e.to_string())?;
                for line in screen.lines().filter(|line| {
                    ["模型 ", "活动 ", "上下文 ", "费用 "]
                        .iter()
                        .any(|field| line.contains(field))
                }) {
                    eprintln!("{client} {line}");
                }
                screens.push(screen);
            }
            Ok(Self { snapshot, screens })
        }

        fn check(&self, expected: Value, text: &[&str]) -> R {
            let dev = binding(&self.snapshot, "developer")?;
            let cost = &self.snapshot["projection"]["activity"]["cost"];
            let find = |key: &str| -> R<Option<&Value>> {
                Ok(cost[key]
                    .as_array()
                    .ok_or("cost array")?
                    .iter()
                    .find(|row| row["role"] == "developer" && row["role_epoch"] == 1))
            };
            let actual = json!([
                dev["context"],
                dev["context_unknown_reason"],
                find("known")?.map(|v| &v["cost_usd"]),
                find("missing")?.map(|v| &v["reason"]),
                dev["resolved_model"],
                dev["state"],
                dev["reason"],
                dev["last_activity_at"]
            ]);
            assert_eq!(actual, expected);
            for screen in &self.screens {
                for field in text {
                    assert!(
                        screen.lines().any(|line| line == *field),
                        "missing {field} in Focus:\n{screen}"
                    );
                }
            }
            Ok(())
        }
    }

    // AC-014-03/04: (a), (b), (e), (f), (g). In the full window even B's own final
    // sample is current=false. Only the bounded attempts lookup can disambiguate it.
    async fn after_b(late_tool: bool, full: bool) -> R {
        let dir = tmp_dir("ctxhist-b")?;
        let (host, run) = setup(dir.path(), "claude").await?;
        advance(&host, "a", Running, Settled).await?;
        start_b(&host, &run, "claude").await?;
        advance(&host, "b", Starting, Running).await?;
        let sample = measurement("sample-b", "model-b", 40, 0.2);
        let (ui_seq, sample_seq) = if full {
            let frames: Vec<_> = (0..256)
                .map(|n| {
                    json!({
                        "type":"system", "subtype":"compact_boundary", "uuid":format!("cmp-{n}")
                    })
                })
                .collect();
            let seqs = record_native(&host, "b", 1, Mode::Claude, "2.1.318", &frames).await?;
            assert_eq!(seqs.len(), 256);
            let last = seqs[255];
            let mut normalizer = fixture_normalizer(Mode::Claude, "2.1.318")?;
            for part in normalizer.feed(&sample[0], 257) {
                host.store()
                    .record_public("b", 1, part)
                    .await?
                    .ok_or("assistant")?;
            }
            let before_drain = host.store().reader()?.events_after(last, 1)?;
            assert_eq!(before_drain[0].kind, "public.message");
            host.store()
                .keep_unwritten_public("b", 1, normalizer.feed(&sample[1], 258));
            advance(&host, "b", Running, Settled).await?;
            let tail = host
                .store()
                .reader()?
                .events_after(before_drain[0].seq, 4)?;
            assert_eq!(tail[1].kind, "attempt.moved");
            assert_eq!(tail[1].payload["to"], "SETTLED");
            restamp(&host, tail[1].seq, B_TIME).await?;
            (last, tail[0].seq)
        } else {
            let seq = write(&host, "b", &sample, B_TIME).await?;
            (seq, seq)
        };
        usage(
            &persisted(&host, sample_seq, "b", "public.activity", !full)?,
            40,
            0.2,
            "model-b",
        );
        let (kind, frames) = if late_tool {
            ("public.tool_started", vec![tool("late")])
        } else {
            ("public.activity", measurement("late", "old-model", 90, 1.7))
        };
        let seq = write(&host, "a", &frames, LATE).await?;
        let p = persisted(&host, seq, "a", kind, false)?;
        if !late_tool {
            usage(&p, 90, 1.7, "old-model");
        }
        let obs = Observation::collect(&host, dir.path(), &run).await?;
        let snap = &obs.snapshot;
        history(
            &host,
            &run,
            snap["watermark"].as_i64().ok_or("H")?,
            seq,
            kind,
            &p,
        )
        .await?;
        let last = &snap["projection"]["ui"]["last_activity"];
        assert_eq!(last["seq"], ui_seq);
        assert_eq!(last["attempt_id"], "b");
        assert!(host.shutdown().await);
        let (state, reason, label) = if full {
            ("idle", None, "活动 空闲")
        } else {
            ("unknown", Some("process_alive"), "活动 进程存活；活动未知")
        };
        obs.check(
            json!([
                {"used":40,"limit":100,"percent":40}, null, 0.2, null, "model-b", state, reason, B_TIME
            ]),
            &[
                "模型 model-b", label, "上下文 40% (40/100)", "费用 $0.20",
                "最近活动 2026-12-03T01:00:00Z",
            ],
        )
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn late_usage() -> R {
        after_b(false, false).await
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn late_tool() -> R {
        after_b(true, false).await
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn full_window() -> R {
        after_b(false, true).await
    }

    async fn sample_a(host: &Host) -> R<i64> {
        let seq = write(
            host,
            "a",
            &measurement("sample-a", "old-model", 25, 1.25),
            B_TIME,
        )
        .await?;
        usage(
            &persisted(host, seq, "a", "public.activity", true)?,
            25,
            1.25,
            "old-model",
        );
        Ok(seq)
    }

    // AC-014-04 / M4T06S3-500-L1: B opened its tool at 01:00. A settles at
    // 02:00 in the same binding, with no change to B on attach or reconnect.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn late_end_of_a_keeps_b_tool_running() -> R {
        let dir = tmp_dir("ctxhist-concurrent")?;
        let (host, run) = setup(dir.path(), "claude").await?;
        start_b(&host, &run, "claude").await?;
        advance(&host, "b", Starting, Running).await?;
        let tool_seq = write(&host, "b", &[tool("tool-b")], B_TIME).await?;
        let started = persisted(&host, tool_seq, "b", "public.tool_started", true)?;
        assert_eq!(started["block_id"], "b/public/claude/tool/tool-b");
        let before = Observation::collect(&host, dir.path(), &run).await?;
        advance(&host, "a", Running, Settled).await?;
        let settled = host
            .store()
            .reader()?
            .events_after(tool_seq, 1)?
            .pop()
            .ok_or("settled")?;
        assert_eq!(settled.kind, "attempt.moved");
        assert_eq!(settled.payload["attempt_id"], "a");
        assert_eq!(settled.payload["to"], "SETTLED");
        restamp(&host, settled.seq, LATE).await?;
        let after = Observation::collect(&host, dir.path(), &run).await?;
        assert!(host.shutdown().await);
        for obs in [&before, &after] {
            obs.check(
                json!([
                    null,
                    "no_usage",
                    null,
                    "no_usage",
                    "row-b",
                    "tool_running",
                    null,
                    B_TIME
                ]),
                &[
                    "模型 row-b",
                    "活动 工具运行",
                    "最近活动 2026-12-03T01:00:00Z",
                ],
            )?;
        }
        Ok(())
    }

    // AC-014-01/04: (c). Both starts must forget A before B's first sample.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn new_attempt() -> R {
        let dir = tmp_dir("ctxhist-start")?;
        let (host, run) = setup(dir.path(), "claude").await?;
        let seq = sample_a(&host).await?;
        advance(&host, "a", Running, Settled).await?;
        const A_END: &str = "2026-12-03T01:10:00Z";
        const B_START: &str = "2026-12-03T01:20:00Z";
        const B_RUNNING: &str = "2026-12-03T01:21:00Z";
        const B_TOOL: &str = "2026-12-03T01:30:00Z";

        // Give the three commits distinct times. A start ends a wait but is
        // not itself activity (M4T06S3-500). Only B's tool supplies B's time.
        async fn stamp_move(host: &Host, after: i64, id: &str, to: &str, at: &str) -> R<i64> {
            let reader = host.store().reader()?;
            let event = reader
                .events_after(after, 10)?
                .into_iter()
                .find(|e| e.kind == "attempt.moved")
                .ok_or("missing move")?;
            assert_eq!(event.payload["attempt_id"], id);
            assert_eq!(event.payload["to"], to);
            restamp(host, event.seq, at).await?;
            let saved = reader.events_after(event.seq - 1, 1)?.pop().ok_or("move")?;
            assert_eq!(saved.seq, event.seq);
            assert_eq!(saved.created_at, at);
            eprintln!("SQL seq={} {id} {to} at={at}", saved.seq);
            Ok(event.seq)
        }

        let end = stamp_move(&host, seq, "a", "SETTLED", A_END).await?;
        start_b(&host, &run, "claude").await?;
        let start = stamp_move(&host, end, "b", "STARTING", B_START).await?;
        let starting = Observation::collect(&host, dir.path(), &run).await?;
        advance(&host, "b", Starting, Running).await?;
        stamp_move(&host, start, "b", "RUNNING", B_RUNNING).await?;
        let running = Observation::collect(&host, dir.path(), &run).await?;
        let h = running.snapshot["watermark"].as_i64().ok_or("H")?;
        history(
            &host,
            &run,
            h,
            seq,
            "public.activity",
            &persisted(&host, seq, "a", "public.activity", true)?,
        )
        .await?;
        let tool_seq = write(&host, "b", &[tool("first")], B_TOOL).await?;
        let started = persisted(&host, tool_seq, "b", "public.tool_started", true)?;
        assert_eq!(started["block_id"], "b/public/claude/tool/first");
        let tooling = Observation::collect(&host, dir.path(), &run).await?;
        assert!(host.shutdown().await);
        for (obs, state, reason) in [
            (starting, None, None),
            (running, Some("unknown"), Some("process_alive")),
        ] {
            // Run-level Q3-A still points to the usage written while A was current.
            assert_eq!(
                obs.snapshot["projection"]["ui"]["last_activity"]["seq"],
                seq
            );
            for screen in &obs.screens {
                assert!(!screen.contains("上下文 0%") && !screen.contains("上下文 25%"));
                assert!(!screen.contains("费用 $0") && !screen.contains("费用 $1.25"));
            }
            obs.check(
                json!([
                    null, "no_usage", null, "no_usage", "row-b", state, reason, "unknown"
                ]),
                &[
                    "模型 row-b",
                    "最近活动 未知",
                    "上下文 未知（developer/claude，未提供用量）",
                    "费用 未知（developer/claude，未提供费用）",
                ],
            )?;
        }
        tooling.check(
            json!([
                null,
                "no_usage",
                null,
                "no_usage",
                "row-b",
                "tool_running",
                null,
                B_TOOL
            ]),
            &[
                "模型 row-b",
                "活动 工具运行",
                "最近活动 2026-12-03T01:30:00Z",
            ],
        )
    }

    // AC-014-01/03/04, CTXHIST-R-200: B is committed without an event.
    // The 256 newest indexed facts all belong to A. Neither the binding
    // session nor the in-flight task list can identify B.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn no_session_newer_attempt_outside_the_window_on_attach_and_reconnect() -> R {
        let dir = tmp_dir("ctxhist-outside")?;
        let (host, run) = setup(dir.path(), "claude").await?;
        let db = dir.path().join(".hoh/state.db");
        seed_sql(
            &db,
            &format!(
            "UPDATE role_bindings SET session_id=NULL WHERE run_id='{run}' AND role='developer';
             UPDATE attempts SET session_id=NULL,resolved_model=NULL WHERE attempt_id='a';"
        ),
        )?;
        let mut frames = vec![assistant("a-first", "model-a", 25)];
        frames.extend((0..256).map(|i| result(&format!("a-{i}"), "model-a", 25, 1.25)));
        let seqs = record_native(&host, "a", 1, Mode::Claude, "2.1.318", &frames).await?;
        assert_eq!(seqs.len(), 257);
        let last = seqs[256];
        // Seed only the unreported transition and a distinct time for A.
        // Moving B via the writer would give it an indexed boundary.
        seed_sql(&db, &format!(
            "BEGIN;
             UPDATE events SET created_at='2026-12-03T00:30:00Z' WHERE seq BETWEEN {} AND {last};
             UPDATE attempts SET state='SETTLED' WHERE attempt_id='a';
             UPDATE tasks SET state='ACCEPTED' WHERE task_id='task-a';
             INSERT INTO attempts(attempt_id,task_id,session_id,state,role_epoch,host_epoch,config_revision,resolved_model)
               VALUES ('b','task-a',NULL,'RUNNING',1,1,1,'model-b');
             COMMIT;", seqs[1]
        ))?;
        let saved = host.store().reader()?.events_after(seqs[0], 256)?;
        assert_eq!(saved.len(), 256);
        for (row, seq) in saved.iter().zip(&seqs[1..]) {
            assert_eq!(row.seq, *seq);
            assert_eq!(row.kind, "public.activity");
            assert_eq!(row.created_at, "2026-12-03T00:30:00Z");
            assert_eq!(row.payload["attempt_id"], "a");
            assert_eq!(row.payload["session_id"], Value::Null);
            assert_eq!(row.payload["current"], true);
            usage(&row.payload, 25, 1.25, "model-a");
        }
        eprintln!(
            "SQL 256 public.activity of A through seq={last}: model-a 25/100 $1.25 at 00:30Z"
        );
        let obs = Observation::collect(&host, dir.path(), &run).await?;
        let h = obs.snapshot["watermark"].as_i64().ok_or("H")?;
        history(&host, &run, h, last, "public.activity", &saved[255].payload).await?;
        assert!(host.shutdown().await);
        assert_eq!(
            obs.snapshot["projection"]["ui"]["last_activity"]["seq"],
            last
        );
        obs.check(
            json!([
                null, "no_usage", null, "no_usage", "model-b", null, null, "unknown"
            ]),
            &[
                "模型 model-b",
                "最近活动 未知",
                "上下文 未知（developer/claude，未提供用量）",
                "费用 未知（developer/claude，未提供费用）",
            ],
        )?;
        for screen in &obs.screens {
            for old in [
                "模型 model-a",
                "上下文 25%",
                "费用 $1.25",
                "最近活动 2026-12-03T00:30:00Z",
            ] {
                assert!(!screen.contains(old), "stale {old} in Focus");
            }
        }
        Ok(())
    }

    // (d) As in host_role_activity_follows_committed_tool_and_compaction_facts,
    // use the Codex start fixture and exercise Claude's standalone compact boundary.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn completed_compaction() -> R {
        let dir = tmp_dir("ctxhist-compact")?;
        let (host, run) = setup(dir.path(), "claude").await?;
        sample_a(&host).await?;
        let starts = record_native(
            &host,
            "a",
            1,
            Mode::CodexAppServer,
            "0.166.0",
            &[json!({
                "method":"item/started","params":{"item":{"id":"cmp","type":"contextCompaction"}}
            })],
        )
        .await?;
        restamp(&host, starts[0], "2026-12-03T01:30:00Z").await?;
        assert_eq!(
            persisted(&host, starts[0], "a", "public.activity", true)?["activity"],
            "compacting"
        );
        let end = write(
            &host,
            "a",
            &[json!({"type":"system","subtype":"compact_boundary","uuid":"done"})],
            LATE,
        )
        .await?;
        assert_eq!(
            persisted(&host, end, "a", "public.activity", true)?["activity"],
            "compaction_completed"
        );
        let obs = Observation::collect(&host, dir.path(), &run).await?;
        assert!(host.shutdown().await);
        obs.check(
            json!([
                null,
                "no_usage",
                1.25,
                null,
                "old-model",
                "idle",
                null,
                LATE
            ]),
            &[
                "上下文 未知（developer/claude，未提供用量）",
                "费用 $1.25",
                "活动 空闲",
            ],
        )
    }
}

#[cfg(debug_assertions)]
mod pty;
