//! The driver's means to the product's host and store (test code, as verification_live.rs's): HTTP over the host's
//! TCP port, the store read with Python's sqlite3, and the run's commands.

#![allow(dead_code)]

use hoh_app::host::Host;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::Command;

pub type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

pub fn db(project: &Path) -> PathBuf {
    project.join(".hoh/state.db")
}

/// Run `script` (Python, sqlite3 module) against `db` with `stdin`; its stdout. Test code: the product never writes
/// outside persistence.
fn python(db: &Path, script: &str, stdin: &str) -> R<String> {
    use std::io::Write as _;
    let mut child = Command::new("python3")
        .args(["-c", script])
        .arg(db)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()?;
    child
        .stdin
        .take()
        .ok_or("no stdin")?
        .write_all(stdin.as_bytes())?;
    let out = child.wait_with_output()?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).into_owned().into());
    }
    Ok(String::from_utf8(out.stdout)?)
}

/// Every row of `sql` as an object of its columns.
pub fn rows(project: &Path, sql: &str) -> R<Value> {
    Ok(serde_json::from_str(&python(
        &db(project),
        "import sqlite3,sys,json; c=sqlite3.connect(sys.argv[1], timeout=10); c.row_factory=sqlite3.Row; \
         print(json.dumps([dict(r) for r in c.execute(sys.stdin.read())]))",
        sql,
    )?)?)
}

/// Run `sql` (a script) against the project's database.
pub fn exec(project: &Path, sql: &str) -> R {
    python(
        &db(project),
        "import sqlite3,sys; c=sqlite3.connect(sys.argv[1], timeout=10); c.executescript(sys.stdin.read()); \
         c.commit(); c.close()",
        sql,
    )
    .map(drop)
}

/// `text` as an SQL string literal.
pub fn quoted(text: &str) -> String {
    format!("'{}'", text.replace('\'', "''"))
}

/// One HTTP exchange with the host over its TCP port (blocking: usable from the reconnect thread): status and body.
pub fn exchange_blocking(
    port: u16,
    token: &str,
    method: &str,
    path: &str,
    body: Option<&Value>,
) -> R<(u16, Value)> {
    use std::io::{Read as _, Write as _};
    let body = body.map(Value::to_string).unwrap_or_default();
    let mut request = format!(
        "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\nX-HoH-Token: {token}\r\n"
    );
    if !body.is_empty() {
        request.push_str(&format!(
            "Content-Type: application/json\r\nContent-Length: {}\r\n",
            body.len()
        ));
    }
    request.push_str("\r\n");
    request.push_str(&body);
    let mut stream = std::net::TcpStream::connect(("127.0.0.1", port))?;
    stream.set_read_timeout(Some(std::time::Duration::from_secs(30)))?;
    stream.write_all(request.as_bytes())?;
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw)?;
    let text = String::from_utf8(raw)?;
    let (head, body) = text.split_once("\r\n\r\n").ok_or("no response head")?;
    let status: u16 = head.split(' ').nth(1).ok_or("no status")?.parse()?;
    let body = if head
        .to_ascii_lowercase()
        .contains("transfer-encoding: chunked")
    {
        dechunk(body)?
    } else {
        body.to_owned()
    };
    Ok((status, serde_json::from_str(&body)?))
}

/// A chunked body's bytes.
fn dechunk(mut body: &str) -> R<String> {
    let mut out = String::new();
    loop {
        let (size, rest) = body.split_once("\r\n").ok_or("chunk size")?;
        let size = usize::from_str_radix(size.trim(), 16)?;
        if size == 0 {
            return Ok(out);
        }
        out.push_str(rest.get(..size).ok_or("chunk")?);
        body = rest.get(size + 2..).ok_or("chunk end")?;
    }
}

/// One HTTP exchange from async code.
pub async fn exchange(
    host: &Host,
    method: &str,
    path: &str,
    body: Option<&Value>,
) -> R<(u16, Value)> {
    let (port, token) = (host.port, host.token.clone());
    let (method, path, body) = (method.to_owned(), path.to_owned(), body.cloned());
    tokio::task::spawn_blocking(move || {
        exchange_blocking(port, &token, &method, &path, body.as_ref()).map_err(|e| e.to_string())
    })
    .await?
    .map_err(Into::into)
}

/// A started run's id.
pub async fn started(host: &Host, id: &str, goal: &str) -> R<String> {
    let body = json!({
        "schema_version": "1.0", "command_id": format!("c-{id}"), "idempotency_key": id,
        "expected_revision": 0, "kind": "StartRun", "run_id": null,
        "payload": {"goal": goal, "mode": "AUTO", "interactive": false},
    });
    let (status, accepted) = exchange(host, "POST", "/v1/commands", Some(&body)).await?;
    if status != 202 {
        return Err(format!("StartRun: {status} {accepted}").into());
    }
    Ok(accepted["run_id"].as_str().ok_or("no run_id")?.to_owned())
}

/// CancelRun on `run_id` at its current revision, again on a stale one: the answers and whether one was accepted.
pub async fn cancel(
    host: &Host,
    project: &Path,
    run_id: &str,
    tag: &str,
    reason: &str,
) -> (bool, Value) {
    let mut answers = Vec::new();
    for attempt in 0..5 {
        let revision = rows(
            project,
            &format!(
                "SELECT revision FROM runs WHERE run_id = {}",
                quoted(run_id)
            ),
        )
        .ok()
        .and_then(|r| r[0]["revision"].as_i64());
        let body = json!({
            "schema_version": "1.0", "command_id": format!("c-{tag}-{attempt}"),
            "idempotency_key": format!("{tag}-{attempt}"), "expected_revision": revision,
            "kind": "CancelRun", "run_id": run_id, "payload": {"reason": reason},
        });
        let answer = exchange(host, "POST", "/v1/commands", Some(&body)).await;
        let accepted = matches!(answer, Ok((202, _)));
        answers.push(match answer {
            Ok((status, body)) => json!({"status": status, "body": body}),
            Err(e) => json!({"error": e.to_string()}),
        });
        if accepted {
            return (true, Value::Array(answers));
        }
    }
    (false, Value::Array(answers))
}

/// The run's timeline items with seq in `(after, upto]`, every page, read at the watermark `upto`.
pub fn timeline_blocking(
    port: u16,
    token: &str,
    run_id: &str,
    after: i64,
    upto: i64,
) -> R<Vec<Value>> {
    let mut items = Vec::new();
    let mut cursor: Option<String> = None;
    for _ in 0..1000 {
        let mut path =
            format!("/v1/runs/{run_id}/timeline?limit=200&after_seq={after}&watermark={upto}");
        if let Some(c) = &cursor {
            path.push_str(&format!("&cursor={c}"));
        }
        let (status, page) = exchange_blocking(port, token, "GET", &path, None)?;
        if status != 200 {
            return Err(format!("timeline: {status} {page}").into());
        }
        items.extend(
            page["items"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|i| i["seq"].as_i64().is_some_and(|s| s > after && s <= upto))
                .cloned(),
        );
        cursor = page["next_cursor"].as_str().map(str::to_owned);
        if cursor.is_none() {
            return Ok(items);
        }
    }
    Err("timeline: too many pages".into())
}

/// Kill every process whose environment carries this project's attempt marker (`HOH_ATTEMPT_ID=<project id>/…`,
/// which each turn's processes inherit, the turns this test started): what is left once the host stopped. Only the
/// marker's NAME and the project id are compared; no other variable is read.
pub fn kill_marked(project_id: &str) -> Vec<u32> {
    let marker = format!("{}={project_id}/", hoh_app::host::ATTEMPT_ENV);
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return Vec::new();
    };
    let found: Vec<u32> = entries
        .flatten()
        .filter_map(|e| e.file_name().to_str()?.parse::<u32>().ok())
        .filter(|pid| *pid != std::process::id())
        .filter(|pid| {
            std::fs::read(format!("/proc/{pid}/environ")).is_ok_and(|env| {
                env.split(|b| *b == 0)
                    .any(|v| v.starts_with(marker.as_bytes()))
            })
        })
        .collect();
    for pid in &found {
        let _ = Command::new("kill")
            .args(["-KILL", &pid.to_string()])
            .status();
    }
    found
}

/// The native sessions the project's turns ran in, as contracts/live-session.schema.json lists them.
pub fn native_sessions(project: &Path) -> R<Vec<Value>> {
    let found = rows(
        project,
        "SELECT s.agent, s.agent_version, s.native_id, (SELECT a.resolved_model FROM attempts a \
         WHERE a.session_id = s.session_id AND a.resolved_model IS NOT NULL ORDER BY a.started_at DESC LIMIT 1) \
         AS resolved_model FROM sessions s WHERE s.native_id IS NOT NULL AND s.native_id != '' ORDER BY s.session_id",
    )?;
    Ok(found
        .as_array()
        .into_iter()
        .flatten()
        .map(|s| {
            json!({"agent": s["agent"], "cli_version": s["agent_version"], "session_id": s["native_id"],
                   "resolved_model": s["resolved_model"].as_str().unwrap_or("unknown")})
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_io_a_chunked_body_is_joined() {
        assert_eq!(
            dechunk("3\r\n{\"a\r\n4\r\n\":1}\r\n0\r\n\r\n").unwrap(),
            "{\"a\":1}"
        );
        assert!(dechunk("zz\r\n").is_err());
        assert_eq!(quoted("it's"), "'it''s'");
    }
}
