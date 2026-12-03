//! M4-T06 S3: getRun.projection.progress is the requirement-progress aggregation (AC-014-02, CR-028).
//! Self-test, not acceptance. The TUI half of REQ-014 is S4 and is not started here.

#![forbid(clippy::disallowed_methods)]
#![forbid(unsafe_code)]

use hoh_app::host::{Host, HostConfig};
use hoh_core::persistence::selftest::{PROBE_ARG, ProbeCommand};
use serde_json::{Value, json};
use std::path::PathBuf;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

type R<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

struct Tmp(PathBuf);

impl Drop for Tmp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn tmp_dir(name: &str) -> R<Tmp> {
    let out = std::process::Command::new("mktemp")
        .args(["-d", "-p", "/home/ai/dev", name])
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
    let dir = tmp_dir("m4t06-s3-nospec-XXXXXX")?;
    let host = start_host(dir.0.as_path()).await?;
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
    let dir = tmp_dir("m4t06-s3-three-XXXXXX")?;
    let host = start_host(dir.0.as_path()).await?;
    let run = start_run(&host, "s3-three").await?;
    let project = host.project_id.clone();
    let sha_prev = "b".repeat(64);
    let sha_cur = "a".repeat(64);
    let commit = "1".repeat(40);
    seed_sql(
        &dir.0.join(".hoh/state.db"),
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
        &dir.0.join(".hoh/state.db"),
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
