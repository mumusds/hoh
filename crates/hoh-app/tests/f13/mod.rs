//! Shared real-producer F13 fixture from M4-T06 S2, also used by S5 PTY tests.
#![allow(dead_code)] // Each target uses its own subset.

use hoh_app::host::{Host, HostConfig};
#[cfg(debug_assertions)]
use hoh_app::verify::check::{Request, run as run_check};
#[cfg(debug_assertions)]
use hoh_app::verify::freeze::{Inputs, freeze};
#[cfg(debug_assertions)]
use hoh_core::ids::child_id;
use hoh_core::persistence::selftest::{PROBE_ARG, ProbeCommand};
#[cfg(debug_assertions)]
use hoh_core::persistence::{Frozen, NewAttempt};
#[cfg(debug_assertions)]
use hoh_core::specindex::{self, Index, Source};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use crate::world;

pub(crate) type R<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

pub(crate) struct Tmp(pub(crate) PathBuf);

impl Drop for Tmp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

pub(crate) fn tmp_dir() -> R<Tmp> {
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

pub(crate) fn probe() -> ProbeCommand {
    ProbeCommand {
        program: env!("CARGO_BIN_EXE_hoh").into(),
        args: vec![PROBE_ARG.into()],
        env: Vec::new(),
        answer_timeout: Duration::from_secs(10),
    }
}

pub(crate) async fn start_host(project: &Path) -> R<Host> {
    let mut cfg = HostConfig::new(project);
    cfg.port = 0;
    cfg.store.wal_probe = Some(probe());
    Ok(Host::start(cfg).await?)
}

pub(crate) struct Reply {
    pub(crate) status: u16,
    pub(crate) body: Vec<u8>,
}

impl Reply {
    pub(crate) fn json(&self) -> R<Value> {
        Ok(serde_json::from_slice(&self.body)?)
    }
}

pub(crate) async fn http_req(
    host: &Host,
    method: &str,
    path: &str,
    extra_headers: &[(&str, &str)],
    body: Option<&[u8]>,
) -> R<Reply> {
    let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", host.port)).await?;
    let mut req = format!(
        "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nX-HoH-Token: {}\r\nConnection: close\r\n",
        host.port, host.token
    );
    for (k, v) in extra_headers {
        req.push_str(&format!("{k}: {v}\r\n"));
    }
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

pub(crate) fn decode_chunked(mut src: &[u8]) -> R<Vec<u8>> {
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

pub(crate) async fn get(host: &Host, path: &str) -> R<Reply> {
    http_req(host, "GET", path, &[], None).await
}

/// `POST /v1/commands` with `body`: the status and the JSON body. A command shape that may approve a specification
/// goes through `world::exchange`, from its known user peer (ADR-038): the verdict never depends on this test process's
/// own ancestry (a CI runner is a systemd service). Every other command is sent from this process.
pub(crate) async fn post_command(host: &Host, body: &Value) -> R<(u16, Value)> {
    if world::approving("POST", "/v1/commands", Some(body)) {
        return world::exchange(host, "POST", "/v1/commands", Some(body))
            .await
            .map_err(|e| e.to_string().into());
    }
    let bytes = serde_json::to_vec(body)?;
    let reply = http_req(host, "POST", "/v1/commands", &[], Some(&bytes)).await?;
    Ok((reply.status, reply.json().unwrap_or(Value::Null)))
}

pub(crate) async fn start_run(host: &Host, key: &str) -> R<String> {
    let (status, value) = post_command(
        host,
        &json!({
            "schema_version": "1.0",
            "command_id": format!("cmd-{key}"),
            "idempotency_key": key,
            "expected_revision": 0,
            "run_id": null,
            "kind": "StartRun",
            "payload": { "goal": key, "mode": "BUILD", "interactive": true }
        }),
    )
    .await?;
    assert_eq!(status, 202, "StartRun {key}: {value}");
    Ok(value["run_id"].as_str().ok_or("missing run_id")?.to_owned())
}

/// A command of `kind` for run `run` at its current revision, accepted (202).
#[cfg(debug_assertions)]
pub(crate) async fn run_command(
    host: &Host,
    run: &str,
    key: &str,
    kind: &str,
    payload: Value,
) -> R<Value> {
    let snapshot = get(host, &format!("/v1/runs/{run}")).await?.json()?;
    let (status, body) = post_command(
        host,
        &json!({"schema_version": "1.0", "command_id": format!("cmd-{key}"), "idempotency_key": key,
            "expected_revision": snapshot["revision"], "run_id": run, "kind": kind, "payload": payload}),
    )
    .await?;
    assert_eq!(status, 202, "{kind} {key}: {body}");
    Ok(body)
}

/// The user's approval of the project's specification `sha256` for run `run` (ApproveSpec, the product's producer of
/// the spec rows and `spec.changed`).
#[cfg(debug_assertions)]
pub(crate) async fn approve(host: &Host, run: &str, key: &str, sha256: &str) -> R {
    run_command(
        host,
        run,
        key,
        "ApproveSpec",
        json!({"spec_sha256": sha256, "decision": "APPROVE_ONLY"}),
    )
    .await
    .map(drop)
}

pub(crate) fn url_encode(s: &str) -> String {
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

/// Commit one event whose payload a producer's own payload function built, through the Store's writer; its seq.
#[cfg(debug_assertions)]
pub(crate) async fn commit_event(
    host: &Host,
    event_id: &str,
    run: Option<&str>,
    kind: hoh_core::kinds::ProducedEventKind,
    payload: Value,
) -> R<i64> {
    use hoh_core::persistence::{Commit, Intent, NewEvent};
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

/// The one event a producer step after `before` wrote: exactly one, of `kind`; its seq.
#[cfg(debug_assertions)]
pub(crate) fn one_event(host: &Host, before: i64, kind: &str) -> R<i64> {
    let events = host.store().reader()?.events_after(before, 50)?;
    let got: Vec<(i64, &str)> = events.iter().map(|e| (e.seq, e.kind.as_str())).collect();
    assert_eq!(
        got.iter().map(|g| g.1).collect::<Vec<_>>(),
        vec![kind],
        "one {kind} event after {before}: {got:?}"
    );
    Ok(events[0].seq)
}

/// Follow `next_cursor` until it is null. An empty page must not carry a cursor.
#[cfg(debug_assertions)]
pub(crate) async fn pages(host: &Host, path: &str) -> R<Vec<Value>> {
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
            assert_eq!(
                page.get("next_cursor"),
                Some(&Value::Null),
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

#[cfg(debug_assertions)]
pub(crate) fn seqs_of(items: &[Value]) -> Vec<i64> {
    items.iter().filter_map(|i| i["seq"].as_i64()).collect()
}

/// The handoff subset of a full result, by kind (H13: the full result is never trimmed).
#[cfg(debug_assertions)]
pub(crate) fn handoffs(items: &[Value]) -> Vec<i64> {
    items
        .iter()
        .filter(|item| item["kind"].as_str().unwrap_or("").starts_with("handoff."))
        .filter_map(|item| item["seq"].as_i64())
        .collect()
}

// ---------------------------------------------------------------------------------------------------------------
// The committed project the producers read: its specification, check plan and environment, in a git repository.

#[cfg(debug_assertions)]
pub(crate) const PREFIX: &str =
    "# 用户\n用户\n# 范围\n范围\n# 非目标\n无\n# 决策\n无\n# 开放问题\n无\n# 需求\n";

/// Requirement `id` with one AC per (then, check) of `acs`, numbered from 01; each AC's TEST is `TEST-<id>-<n>`.
#[cfg(debug_assertions)]
pub(crate) fn requirement(id: &str, acs: &[(&str, &str)]) -> String {
    let mut text = format!("## REQ-{id} Requirement {id}\n");
    for (n, (then, check)) in acs.iter().enumerate() {
        let n = n + 1;
        text.push_str(&format!(
            "### AC-{id}-{n:02}\ngiven: fixture {id}\nwhen: operation {n}\nthen: {then}\ncheck: {check}\n"
        ));
    }
    text
}

/// A check's results line for `test_id` with `status`.
#[cfg(debug_assertions)]
pub(crate) fn result_line(test_id: &str, status: &str) -> String {
    json!({"schema_version": "1.0", "test_id": test_id,
        "name": format!("{}_s2", test_id.to_lowercase().replace('-', "_")), "status": status})
    .to_string()
}

/// A product check whose command writes `script`'s results file.
#[cfg(debug_assertions)]
pub(crate) fn check(script: &str) -> Value {
    json!({"mode": "product", "argv": ["sh", "-c", script], "artifacts": ["test-results.jsonl"],
        "timeout_seconds": 60})
}

/// The check that passes `test_id`.
#[cfg(debug_assertions)]
pub(crate) fn check_passing(test_id: &str) -> Value {
    check(&format!(
        "printf '%s\\n' '{}' > \"$HOH_EVIDENCE_DIR/test-results.jsonl\"",
        result_line(test_id, "PASS")
    ))
}

/// The check that fails `test_id`: its FAIL line and a failing exit (a record that exits 0 with a FAIL line is vetoed
/// as EXIT_INCONSISTENT, which would make its candidate INVALID).
#[cfg(debug_assertions)]
pub(crate) fn check_failing(test_id: &str) -> Value {
    check(&format!(
        "printf '%s\\n' '{}' > \"$HOH_EVIDENCE_DIR/test-results.jsonl\"; exit 1",
        result_line(test_id, "FAIL")
    ))
}

/// The check that observes nothing: no result line and no artifact to fall back on (INSUFFICIENT, so INVALID: it
/// vetoes its candidate). No AC names it.
#[cfg(debug_assertions)]
pub(crate) fn check_vetoing() -> Value {
    json!({"mode": "product", "argv": ["sh", "-c", "true"], "timeout_seconds": 60})
}

#[cfg(debug_assertions)]
pub(crate) struct Project {
    tmp: Tmp,
}

#[cfg(debug_assertions)]
impl Project {
    pub(crate) fn new() -> R<Project> {
        let tmp = tmp_dir()?;
        std::fs::create_dir_all(tmp.0.join("repo"))?;
        Ok(Project { tmp })
    }

    /// The git checkout and the project's root.
    pub(crate) fn root(&self) -> PathBuf {
        self.tmp.0.join("repo")
    }

    pub(crate) fn git(&self, args: &[&str]) -> R<String> {
        let out = std::process::Command::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@t"])
            .args(args)
            .current_dir(self.root())
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .output()?;
        if !out.status.success() {
            return Err(format!("git {args:?}: {}", String::from_utf8_lossy(&out.stderr)).into());
        }
        Ok(String::from_utf8(out.stdout)?)
    }

    /// `spec` (Markdown after [`PREFIX`]) with its index, `plan`'s checks, an environment and a source, committed.
    pub(crate) fn commit(&self, spec: &str, plan: &Value, source: &str) -> R<Index> {
        let source_md = Source {
            path: "docs/spec/spec.md".into(),
            bytes: format!("{PREFIX}{spec}").into_bytes(),
        };
        let index = specindex::generate_index(std::slice::from_ref(&source_md))?;
        let plan = json!({"schema_version": "1.0", "plan_id": "m4t06-s2", "checks": plan});
        for (path, bytes) in [
            (source_md.path.clone(), source_md.bytes.clone()),
            (specindex::PATH.to_owned(), index.bytes().to_vec()),
            (
                "tests/check-plan.json".to_owned(),
                format!("{}\n", serde_json::to_string_pretty(&plan)?).into_bytes(),
            ),
            ("environment.json".to_owned(), b"{}\n".to_vec()),
            (".gitignore".to_owned(), b".hoh/\n".to_vec()),
            ("src/lib.rs".to_owned(), source.as_bytes().to_vec()),
        ] {
            let file = self.root().join(path);
            std::fs::create_dir_all(file.parent().ok_or("no parent")?)?;
            std::fs::write(file, bytes)?;
        }
        if !self.root().join(".git").exists() {
            self.git(&["init", "-q"])?;
        }
        self.git(&["add", "-A"])?;
        self.git(&["commit", "-qm", "fixture"])?;
        Ok(index)
    }

    /// A one-AC specification (REQ-903) and its check, committed.
    pub(crate) fn small(&self) -> R<Index> {
        self.commit(
            &requirement("903", &[("result 1", "unit")]),
            &json!({"unit": check_passing("TEST-903-01")}),
            "pub fn small() {}\n",
        )
    }

    /// The working tree committed as it is.
    pub(crate) fn commit_tree(&self, message: &str) -> R {
        self.git(&["add", "-A"])?;
        self.git(&["commit", "-qm", message])?;
        Ok(())
    }

    /// Run `run`'s candidate frozen by the product from the checkout's HEAD.
    pub(crate) async fn freeze(&self, host: &Host, run: &str) -> R<String> {
        let frozen = freeze(
            host.store(),
            &self.root(),
            &self.root().join(".hoh"),
            run,
            &Inputs {
                spec: specindex::PATH.into(),
                environment: "environment.json".into(),
                test_plan: "tests/check-plan.json".into(),
            },
        )
        .await
        .map_err(|e| format!("freeze: {e:?}"))?;
        match frozen {
            Frozen::New { candidate_id, .. } => Ok(candidate_id),
            other => Err(format!("not a new candidate: {other:?}").into()),
        }
    }

    /// Check `check_id` of the frozen plan run by the product on `candidate` for `producer` (a qa or reviewer attempt):
    /// its evidence id, outcome and validity reasons.
    pub(crate) async fn check(
        &self,
        host: &Host,
        candidate: &str,
        check_id: &str,
        producer: &str,
    ) -> R<(String, String, String)> {
        let plan: Value =
            serde_json::from_slice(&std::fs::read(self.root().join("tests/check-plan.json"))?)?;
        let argv = plan["checks"][check_id]["argv"]
            .as_array()
            .ok_or("no argv")?
            .iter()
            .filter_map(|a| a.as_str().map(str::to_owned))
            .collect();
        let ran = run_check(
            host.store(),
            &self.root(),
            &self.root().join(".hoh"),
            &Request {
                candidate_id: candidate.to_owned(),
                check_id: check_id.to_owned(),
                argv,
                producer_attempt_id: producer.to_owned(),
            },
        )
        .await
        .map_err(|e| format!("check {check_id}: {e:?}"))?;
        Ok((
            ran.record_id,
            ran.outcome.status.code().to_owned(),
            format!("{:?}", ran.reasons),
        ))
    }
}

/// Session `id` of `agent` for `role`, as the store keeps it.
#[cfg(debug_assertions)]
pub(crate) fn session(id: &str, agent: &str, role: &str) -> hoh_core::persistence::Session {
    hoh_core::persistence::Session {
        session_id: id.to_owned(),
        agent: agent.to_owned(),
        role: role.to_owned(),
        native_id: None,
        native_path: None,
        agent_version: "1".to_owned(),
        capabilities: json!({}),
    }
}

#[cfg(debug_assertions)]
pub(crate) fn new_attempt(attempt: &str, task: &str, session: Option<&str>) -> NewAttempt {
    NewAttempt {
        attempt_id: attempt.to_owned(),
        task_id: task.to_owned(),
        session_id: session.map(str::to_owned),
        role_epoch: 1,
        host_epoch: 1,
        config_revision: 1,
        agent: None,
    }
}

/// Tasks of `run` outside any plan (`(task_id, role)`), LEASED at the run's specification, through the Store's
/// debug-only seam: no producer writes one (a planned task waits for its revision's independent review before an
/// attempt, and the host's runner settles, reviews and dispatches planned tasks itself).
#[cfg(debug_assertions)]
pub(crate) async fn seed_tasks(host: &Host, run: &str, tasks: &[(&str, &str)]) -> R {
    for (task, role) in tasks {
        host.store()
            .debug_insert_unplanned_task(run, task, role)
            .await
            .map_err(|e| format!("task {task}: {e}"))?;
    }
    Ok(())
}

/// A public part of `kind` with `text` (and tool `name`), complete, as a native stream gives it.
#[cfg(debug_assertions)]
pub(crate) fn public_part(
    item: &str,
    kind: hoh_core::public_output::PublicKind,
    name: Option<&str>,
    text: &str,
) -> hoh_core::public_output::PublicPart {
    hoh_core::public_output::PublicPart {
        native_stream: "claude".into(),
        native_item_id: item.into(),
        part: 0,
        received_offset: 0,
        block_key: item.into(),
        stream: "text".into(),
        first_offset: 0,
        kind,
        speaker: Some("assistant".into()),
        name: name.map(str::to_owned),
        text: text.into(),
        activity: None,
        model: None,
        usage: None,
        redacted: false,
        complete: true,
        frame_kind: None,
        count: None,
        withheld_bytes: None,
        input_id: None,
    }
}

// ---------------------------------------------------------------------------------------------------------------
// AC-013-02: F13 over both timeline routes.

#[cfg(debug_assertions)]
pub(crate) fn pick(seqs: &[i64], idx: &[usize]) -> Vec<i64> {
    idx.iter().map(|n| seqs[n - 1]).collect()
}

#[cfg(debug_assertions)]
pub(crate) const F13_KINDS: [&str; 12] = [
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
pub(crate) async fn expect_levels(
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

/// The same F13 producers, split only at the requested disconnect boundary.
#[cfg(debug_assertions)]
pub(crate) struct F13 {
    pub(crate) r1: String,
    pub(crate) r2: String,
    pub(crate) spec_id: String,
    pub(crate) candidate: String,
    pub(crate) evidence: String,
    pub(crate) after: i64,
    pub(crate) seqs: Vec<i64>,
}

#[cfg(debug_assertions)]
impl F13 {
    pub(crate) async fn through_seven(host: &Host, project: &Project, index: &Index) -> R<Self> {
        use hoh_core::kinds::ProducedEventKind;
        use hoh_core::public_output::PublicKind;
        let store = host.store();
        let r1 = start_run(host, "f13-r1").await?;
        approve(host, &r1, "f13-approve", &index.sha256()).await?;
        let spec_id = child_id("cmd-f13-approve", "spec");
        let r2 = start_run(host, "f13-r2").await?;
        store
            .upsert_session(session("S1", "claude", "developer"))
            .await?;
        store.upsert_session(session("S2", "pi", "qa")).await?;
        seed_tasks(host, &r1, &[("T1", "developer"), ("T-rev", "reviewer")]).await?;
        seed_tasks(host, &r2, &[("T2", "qa")]).await?;
        store
            .create_attempt(new_attempt("A2", "T2", Some("S2")))
            .await?;
        store
            .create_attempt(new_attempt("A-rev", "T-rev", None))
            .await?;
        let after = store.reader()?.max_seq()?;

        let mut seqs: Vec<i64> = Vec::with_capacity(12);
        // 1. A project spec.changed (no run): no producer writes one without a run, so the approval's payload function.
        seqs.push(
            commit_event(
                host,
                "f13/01",
                None,
                ProducedEventKind::SpecChanged,
                hoh_core::persistence::spec_changed_payload(
                    "cmd-f13-project",
                    None,
                    &spec_id,
                    1,
                    &index.sha256(),
                    None,
                ),
            )
            .await?,
        );
        // 2. Dispatch of T1: the attempt created bound to S1.
        let before = store.reader()?.max_seq()?;
        store
            .create_attempt(new_attempt("A1", "T1", Some("S1")))
            .await?;
        seqs.push(one_event(host, before, "attempt.created")?);
        // 3, 4. A1's public message and tool result.
        for (item, kind, name, text, want) in [
            ("m3", PublicKind::Message, None, "msg-3", "public.message"),
            (
                "t4",
                PublicKind::ToolEnd,
                Some("tool-4"),
                "tool-4",
                "public.tool_completed",
            ),
        ] {
            let before = store.reader()?.max_seq()?;
            let recorded = store
                .record_public("A1", 1, public_part(item, kind, name, text))
                .await?;
            let seq = one_event(host, before, want)?;
            assert_eq!(recorded, Some(seq));
            seqs.push(seq);
        }
        // 5. R1's candidate frozen from the commit.
        let before = store.reader()?.max_seq()?;
        let candidate = project.freeze(host, &r1).await?;
        seqs.push(one_event(host, before, "candidate.frozen")?);
        // 6. Its check's evidence, by the reviewer attempt.
        let before = store.reader()?.max_seq()?;
        let (evidence, outcome, why) = project.check(host, &candidate, "unit", "A-rev").await?;
        assert_eq!(outcome, "PASS", "{why}");
        seqs.push(one_event(host, before, "evidence.recorded")?);
        // 7-10. No producer writes these at the table's position without other events between them (a report's findings,
        // a Commander turn, a round's close, R2's start): their producers' payload functions, through the writer.
        let fingerprint = hoh_core::verification::acceptance::fingerprint(
            "high",
            "ac-fail AC-901-01 TEST-901-01",
            &[],
        );
        let issue = child_id(&candidate, "acceptance/AC-901-01/TEST-901-01");
        seqs.push(
            commit_event(
                host,
                &child_id(&issue, "opened"),
                Some(&r1),
                ProducedEventKind::IssueOpened,
                hoh_core::persistence::acceptance_issue_payload(
                    &issue,
                    &candidate,
                    &fingerprint,
                    "AC-901-01",
                    Some("TEST-901-01"),
                    Some(&evidence),
                ),
            )
            .await?,
        );
        Ok(Self {
            r1,
            r2,
            spec_id,
            candidate,
            evidence,
            after,
            seqs,
        })
    }

    pub(crate) async fn through_eight(host: &Host, project: &Project, index: &Index) -> R<Self> {
        let mut fixture = Self::through_seven(host, project, index).await?;
        fixture.eighth(host).await?;
        Ok(fixture)
    }

    pub(crate) async fn eighth(&mut self, host: &Host) -> R {
        use hoh_core::kinds::ProducedEventKind;
        assert_eq!(self.seqs.len(), 7);
        let r1 = &self.r1;
        let seqs = &mut self.seqs;
        let assumption =
            hoh_core::protocol::encode(&hoh_core::protocol::DecisionPayload::RecordAssumption {
                statement: "fixture".into(),
                basis: "F13".into(),
            })?;
        seqs.push(
            commit_event(
                host,
                &child_id("f13-dec-8", "applied"),
                Some(r1),
                ProducedEventKind::DecisionApplied,
                hoh_core::persistence::decision_applied_payload(
                    "f13-dec-8",
                    "record_assumption",
                    &assumption,
                    None,
                    &hoh_core::time::now_rfc3339(),
                ),
            )
            .await?,
        );
        Ok(())
    }

    pub(crate) async fn through_twelve(&mut self, host: &Host) -> R {
        use hoh_core::kinds::ProducedEventKind;
        use hoh_core::persistence::DebugUnknownEvent;
        use hoh_core::public_output::PublicKind;
        let store = host.store();
        let Self {
            r1,
            r2,
            candidate,
            seqs,
            ..
        } = self;
        seqs.push(
            commit_event(
                host,
                &child_id(candidate, "iteration"),
                Some(r1),
                ProducedEventKind::IterationCompleted,
                hoh_core::persistence::iteration_completed_payload(1, candidate, "passable"),
            )
            .await?,
        );
        seqs.push(
            commit_event(
                host,
                "f13/10",
                Some(r2),
                ProducedEventKind::RunCreated,
                hoh_app::host::command_event_payload(
                    "cmd-f13-r2",
                    &hoh_app::host::start_run_details("f13-r2", "BUILD", true),
                ),
            )
            .await?,
        );
        // 11. A2's public message in R2.
        let before = store.reader()?.max_seq()?;
        let recorded = store
            .record_public(
                "A2",
                1,
                public_part("m11", PublicKind::Message, None, "qa-11"),
            )
            .await?;
        let seq = one_event(host, before, "public.message")?;
        assert_eq!(recorded, Some(seq));
        seqs.push(seq);
        // 12. The fixture's unknown kind, through the debug-only entry to the same writer.
        seqs.push(
            store
                .debug_commit_unknown_event(DebugUnknownEvent {
                    project_id: host.project_id.clone(),
                    event_id: "f13/12".to_owned(),
                    run_id: Some(r2.clone()),
                    kind: "fixture.unknown".to_owned(),
                    payload: json!({"note": "future kind"}),
                })
                .await
                .map_err(|e| format!("f13/12: {e}"))?,
        );
        Ok(())
    }
}
