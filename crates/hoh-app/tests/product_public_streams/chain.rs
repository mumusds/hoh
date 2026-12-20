//! The public stream's persistence chain (docs/adr/ADR-043.md slice S1-f): shapes the normaliser core rejects, Claude
//! heartbeats, Pi retries and a version off the old hard list, each through the product runner, the host's public
//! drain, the writer and the project database, read back from Persistence (never UI events injected by the test).
//! Protocol fakes, never live agents: every frame built here is synthetic; a recorded fixture under
//! `tests/fixtures/protocol` is replayed record by record and never edited (a fake's `hoh_hold`/`hoh_exit` pseudo-record
//! between two recorded records is an instruction to the fake, not sent).
use super::*;

/// A key outside every family's reviewed keys, on a frame the family projects (decision 2, last paragraph).
const UNREVIEWED_KEY: &str = "hoh_unreviewed_s1f";
/// What that key carries: it never reaches public storage.
const UNREVIEWED_VALUE: &str = "M4T11_S1F_UNREVIEWED_VALUE_5e2b90";
/// A streamed answer's first line, published before the frame that taints its block.
const PREFIX: &str = "HOH_PREFIX\n";
/// The answer's held tail (no newline): a tainted block never publishes it, not even at the stream's end.
const HELD_TAIL: &str = "HOH_HELD_TAIL";
const IDENTITY: [&str; 8] = [
    "run_id",
    "task_id",
    "role",
    "role_epoch",
    "session_id",
    "config_revision",
    "spec_id",
    "native_stream",
];

fn family_of(mode: &str) -> &'static str {
    match mode {
        "claude" => "claude-stream-json-v1",
        "codex" => "codex-app-server-v1",
        "codex-exec" => "codex-exec-v1",
        _ => "pi-rpc-v1",
    }
}

/// The public events of `attempt` in commit order, each `{kind, seq, payload}`.
pub(super) fn public_rows(project: &Path, attempt: &str) -> R<Vec<Value>> {
    let raw = query(
        project,
        &format!(
            "SELECT json_group_array(json_object('kind',kind,'seq',seq,'payload',json(payload_json))) FROM \
             (SELECT kind,seq,payload_json FROM events WHERE kind LIKE 'public.%' \
             AND json_extract(payload_json,'$.attempt_id')='{attempt}' ORDER BY seq)"
        ),
    )?;
    Ok(serde_json::from_str(&raw)?)
}

/// Every byte of the public objects `rows` refer to.
pub(super) fn object_bytes(project: &Path, rows: &[Value]) -> R<String> {
    let mut out = Vec::new();
    for row in rows {
        for reference in row["payload"]["refs"].as_array().into_iter().flatten() {
            out.extend(std::fs::read(
                project.join(reference["path"].as_str().ok_or("public object path")?),
            )?);
        }
    }
    Ok(String::from_utf8(out)?)
}

/// `attempt`'s persisted public state, one line per row: its public events, native part identities and segments.
fn persisted(project: &Path, attempt: &str) -> R<String> {
    let events = query(
        project,
        &format!(
            "SELECT group_concat(line, char(10)) FROM (SELECT seq||'|'||event_id||'|'||kind||'|'||payload_json AS line \
             FROM events WHERE kind LIKE 'public.%' AND json_extract(payload_json,'$.attempt_id')='{attempt}' ORDER BY seq)"
        ),
    )?;
    let parts = query(
        project,
        &format!(
            "SELECT group_concat(line, char(10)) FROM (SELECT native_stream||'|'||native_item_id||'|'||part||'|'||block_id\
             ||'|'||received_offset||'|'||created_seq AS line FROM public_native_parts WHERE attempt_id='{attempt}' \
             ORDER BY created_seq,native_stream,native_item_id,part)"
        ),
    )?;
    let segments = query(
        project,
        &format!(
            "SELECT group_concat(line, char(10)) FROM (SELECT block_id||'|'||stream||'|'||first_offset||'|'||artifact_id\
             ||'|'||bytes||'|'||sha256||'|'||created_seq AS line FROM public_segments WHERE attempt_id='{attempt}' \
             ORDER BY block_id,stream,first_offset)"
        ),
    )?;
    Ok(format!("{events}\n--\n{parts}\n--\n{segments}"))
}

/// Whether `frame` is the answer [`shaped_fixture`] gave [`UNREVIEWED_KEY`] (on its message or item object).
fn line_shaped(frame: &Value) -> bool {
    [&frame["message"], &frame["item"], &frame["params"]["item"]]
        .iter()
        .any(|o| o.get(UNREVIEWED_KEY).is_some())
}

/// Whether `frame` is the projected frame with a key outside the reviewed set that [`public_fixture`] appends after the
/// tool end (T11S1E-103): a block of its own with its own gap, and in Claude, App Server and exec an answer frame too.
fn s1e_appended(frame: &Value) -> bool {
    [frame, &frame["item"], &frame["params"]["item"]]
        .iter()
        .any(|o| o.get("x_s1e_unreviewed").is_some())
}

/// The M4-T09 fault fixture of `mode` ([`public_fixture`], without the one frame S1-e appends to it: [`s1e_appended`])
/// with its final answer's frame, one the family projects, carrying [`UNREVIEWED_KEY`] on its mapped message/item
/// object; in Claude and exec its envelope also carries the fixture's forbidden native fields (auth/env, system prompt,
/// thinking) that [`public_fixture`] puts only on frames the family does not project (S1-e departure 4: here they are
/// on a projected frame). All synthetic. App Server and Pi first stream that answer as two synthetic deltas, [`PREFIX`]
/// then [`HELD_TAIL`], and their fakes wait for `release` before the frame.
fn shaped_fixture(mode: &str, release: &Path) -> R<String> {
    let hold = json!({"hoh_hold": release.display().to_string()});
    let answer = json!(format!("{PREFIX}{HELD_TAIL}"));
    let mut out = String::new();
    let mut shaped = 0;
    let mut dropped = 0;
    for line in public_fixture(mode)?.lines() {
        let mut frame: Value = serde_json::from_str(line)?;
        // T11S1F-100: S1-e's frame is one more rejected block (and one more answer frame); this turn keeps one, the
        // answer's, so its gap and diagnostic are the only ones.
        if s1e_appended(&frame) {
            dropped += 1;
            continue;
        }
        match mode {
            "claude"
                if frame["type"] == "assistant"
                    && frame["message"]["content"][0]["type"] == "text" =>
            {
                frame["message"][UNREVIEWED_KEY] = json!(UNREVIEWED_VALUE);
                shaped += 1;
            }
            "codex"
                if frame["method"] == "item/completed"
                    && frame["params"]["item"]["type"] == "agentMessage" =>
            {
                let p = frame["params"].clone();
                for delta in [PREFIX, HELD_TAIL] {
                    let d = json!({"method": "item/agentMessage/delta", "params": {"threadId": p["threadId"],
                        "turnId": p["turnId"], "itemId": p["item"]["id"], "delta": delta}});
                    out.push_str(&format!("{d}\n"));
                }
                out.push_str(&format!("{hold}\n"));
                frame["params"]["item"]["text"] = answer.clone();
                frame["params"]["item"][UNREVIEWED_KEY] = json!(UNREVIEWED_VALUE);
                shaped += 1;
            }
            "codex-exec"
                if frame["type"] == "item.completed"
                    && frame["item"]["type"] == "agent_message" =>
            {
                frame["item"][UNREVIEWED_KEY] = json!(UNREVIEWED_VALUE);
                shaped += 1;
            }
            "pi" if frame["type"] == "message_end"
                && frame["message"]["role"] == "assistant"
                && frame["message"]["content"][0]["type"] == "text" =>
            {
                for delta in [PREFIX, HELD_TAIL] {
                    let d = json!({"type": "message_update", "assistantMessageEvent": {"type": "text_delta",
                        "contentIndex": 0, "delta": delta}});
                    out.push_str(&format!("{d}\n"));
                }
                out.push_str(&format!("{hold}\n"));
                frame["message"]["content"][0]["text"] = answer.clone();
                frame["message"][UNREVIEWED_KEY] = json!(UNREVIEWED_VALUE);
                shaped += 1;
            }
            _ => {}
        }
        if matches!(mode, "claude" | "codex-exec") && line_shaped(&frame) {
            frame["env"] = json!({"TOKEN": SECRET});
            frame["authorization"] = json!(SECRET);
            frame["system_prompt"] = json!(SECRET);
            frame["thinking"] = json!(SECRET);
        }
        out.push_str(&format!("{frame}\n"));
    }
    if (shaped, dropped) != (1, 1) {
        return Err(format!(
            "{mode}: {shaped} answer frames shaped and {dropped} S1-e frames dropped, not 1 and 1"
        )
        .into());
    }
    Ok(out)
}

/// TEST-011-05 (decision 2's runtime guard and decision 4 through the real chain; S1-e departure 4's projected-frame
/// variant): in each mode the final answer's frame carries a key outside its family's reviewed keys. The writer stores
/// one diagnostic naming the key (never its value) and one gap on the answer's block with the attempt's identity; the
/// block is never complete; a streamed answer's committed prefix is readable before the attempt ends, its held tail is
/// never published; the rest of the turn is stored and the attempt ends normally. A reopened store keeps every row in
/// all four modes; in Claude and exec a replay of the same frames through the same guarded core adds none.
#[tokio::test]
async fn test_011_05_unreviewed_shapes_persist_as_gaps_and_survive_reopen_through_product_runner()
-> R {
    let attempt = "PUBLIC/attempt-1";
    let mut summaries: Vec<(&str, Value)> = Vec::new();
    for mode in ["claude", "codex", "codex-exec", "pi"] {
        eprintln!("unreviewed shape mode: {mode}");
        let world = World::new()?;
        world.claude(None)?;
        world.codex("gpt-6-astra")?;
        world.pi()?;
        let release = |m: &str| {
            world.bin().join(match m {
                "pi" => "pi.d/shape-release",
                _ => "codex.d/shape-release",
            })
        };
        install_fixtures_with(&world, &|m| shaped_fixture(m, &release(m)))?;
        world.bind_installed()?;
        let registry = world.registry();
        if mode == "codex-exec" {
            let ready = registry.look(hoh_agents::compat::Agent::Codex)?;
            registry.exec_degraded(hoh_agents::compat::Agent::Codex, ready.entry.identity());
        }
        let host = start_when_free(world.config_with(
            hoh_core::config::Config::default(),
            registry,
            None,
            None,
        ))
        .await?;
        let project = world.project();
        let streamed = matches!(mode, "codex" | "pi");
        let outcome = async {
            let role = match mode {
                "claude" | "codex-exec" => "developer",
                "codex" => "reviewer",
                _ => "qa",
            };
            if mode == "codex-exec" {
                configure(
                    &host,
                    "exec-binding",
                    team_revision(&project)?,
                    json!({"developer":{"agent":"codex"},"commander":{"agent":"claude"}}),
                )
                .await?;
            }
            let run = started(&host, &project, "shape").await?;
            ready(&project, &run, &[("PUBLIC", role)])?;
            if streamed {
                // The committed prefix is readable while the attempt runs; its tail is held (no newline yet).
                until(
                    &project,
                    &format!(
                        "SELECT count(*) FROM events WHERE kind='public.message' AND \
                         json_extract(payload_json,'$.attempt_id')='{attempt}' AND \
                         json_extract(payload_json,'$.text')='HOH_PREFIX'||char(10)"
                    ),
                    "1",
                    Duration::from_secs(30),
                )
                .await?;
                assert_eq!(
                    query(
                        &project,
                        &format!("SELECT state FROM attempts WHERE attempt_id='{attempt}'")
                    )?,
                    "RUNNING",
                    "{mode}: the prefix is read before the attempt ends"
                );
                std::fs::write(release(mode), "")?;
            }
            until(
                &project,
                &format!("SELECT state FROM attempts WHERE attempt_id='{attempt}'"),
                "SETTLED",
                Duration::from_secs(30),
            )
            .await
            .map_err(|e| format!("{mode}: {e}"))?;
            let rows = public_rows(&project, attempt)?;
            let raw = serde_json::to_string(&rows)?;
            let objects = object_bytes(&project, &rows)?;
            for needle in [UNREVIEWED_VALUE, SECRET, HELD_TAIL] {
                assert!(
                    !raw.contains(needle),
                    "{mode}: {needle} in public events: {raw}"
                );
                assert!(
                    !objects.contains(needle),
                    "{mode}: {needle} in public objects"
                );
            }
            let of = |kind: &str, activity: Option<&str>| -> Vec<&Value> {
                rows.iter()
                    .filter(|r| {
                        r["kind"] == kind
                            && activity.is_none_or(|a| {
                                r["payload"]["activity"] == a || r["payload"]["reason"] == a
                            })
                    })
                    .collect()
            };
            let diagnostics = of("public.diagnostic", Some("unreviewed_native_shape"));
            assert_eq!(
                diagnostics.len(),
                1,
                "{mode}: one aggregated diagnostic: {raw}"
            );
            // T11S1F-101: each finding is a line of its own with its key name quoted, so `authorization` forms no
            // credential header: the diagnostic names every key outside the review (with the forbidden envelope fields
            // in Claude and exec), once each, and no key name here is secret-like, so nothing is redacted.
            let diagnostic = &diagnostics[0]["payload"];
            let text = diagnostic["text"].as_str().unwrap_or_default();
            let keys: &[&str] = if matches!(mode, "claude" | "codex-exec") {
                &[
                    UNREVIEWED_KEY,
                    "env",
                    "authorization",
                    "system_prompt",
                    "thinking",
                ]
            } else {
                &[UNREVIEWED_KEY]
            };
            let named = keys.iter().all(|key| {
                let line = format!("/\"{key}\": key outside the reviewed set");
                text.lines().filter(|l| l.ends_with(&line)).count() == 1
            });
            let gaps = of("public.gap", Some("unreviewed_native_shape"));
            assert_eq!(
                gaps.len(),
                1,
                "{mode}: one gap on the answer's block: {raw}"
            );
            let gap = &gaps[0]["payload"];
            let block = gap["block_id"].as_str().ok_or("gap block")?;
            let answer: Vec<&Value> = rows
                .iter()
                .filter(|r| r["kind"] == "public.message" && r["payload"]["block_id"] == block)
                .collect();
            let committed: String = answer
                .iter()
                .filter_map(|r| r["payload"]["text"].as_str())
                .collect();
            assert_eq!(
                committed,
                if streamed { PREFIX } else { "" },
                "{mode}: only the prefix committed before the rejected frame: {raw}"
            );
            let start = of("public.tool_started", None);
            let end = of("public.tool_completed", None);
            let usage = of("public.activity", Some("usage"));
            assert_eq!(
                (start.len(), end.len()),
                (1, 1),
                "{mode}: the turn's tool: {raw}"
            );
            for key in IDENTITY {
                assert_eq!(gap[key], start[0]["payload"][key], "{mode}: gap {key}");
            }
            R::Ok(json!({
                "diagnostics": diagnostics.len(),
                "diagnostic": {"names_the_key": named, "redacted": diagnostic["redacted"]},
                "gaps": gaps.len(),
                "gap_complete": gap["complete"],
                "gap_stream": gap["stream"],
                "gap_after_the_committed_prefix": gap["first_offset"] == json!(committed.len()),
                "answer_parts_complete": answer.iter().any(|r| r["payload"]["complete"] == true),
                "tool_end_complete": end[0]["payload"]["complete"],
                "usage_stored": !usage.is_empty(),
            }))
        }
        .await;
        let _ = std::fs::write(release(mode), "");
        host.shutdown().await;
        world.stop_fakes()?;
        let summary = outcome?;
        // T11S1F-102: every mode's rows survive a reopen of the store, the coalesced App Server and Pi parts too. The
        // segments compared are there to compare (T11S1F-202): equality across the reopen holds on none as well.
        let segments: u64 = query(
            &project,
            &format!("SELECT count(*) FROM public_segments WHERE attempt_id='{attempt}'"),
        )?
        .parse()?;
        assert!(
            segments > 0,
            "{mode}: no public_segments row of the attempt before the reopen"
        );
        let before = persisted(&project, attempt)?;
        let store = hoh_core::persistence::Store::open(&db(&project), world.config().store)?;
        assert_eq!(
            persisted(&project, attempt)?,
            before,
            "{mode}: reopening changes no row"
        );
        if matches!(mode, "claude" | "codex-exec") {
            // No coalescing in these modes: the offline guarded core gives the product's part identities, so the same
            // frames replay through it into the same writer (the offline core and a direct writer call, not the runner).
            let file = world.bin().join(if mode == "claude" {
                "claude.d/public.jsonl"
            } else {
                "codex.d/public-exec.jsonl"
            });
            let frames: Vec<(u64, Value)> = std::fs::read_to_string(file)?
                .lines()
                .enumerate()
                .map(|(i, l)| Ok((i as u64, serde_json::from_str(l)?)))
                .collect::<R<_>>()?;
            let family = hoh_agents::compat::public::table()?
                .family(family_of(mode))
                .ok_or("family")?;
            let parts = hoh_agents::compat::public::normalise(family, &frames)?;
            assert!(
                parts
                    .iter()
                    .any(|p| p.activity.as_deref() == Some("unreviewed_native_shape")),
                "{mode}: the replay holds the rejected frame's gap and diagnostic"
            );
            let epoch: i64 = query(
                &project,
                &format!("SELECT role_epoch FROM attempts WHERE attempt_id='{attempt}'"),
            )?
            .parse()?;
            let last: i64 = query(&project, "SELECT max(seq) FROM events")?.parse()?;
            for part in parts {
                let seq = store.record_public(attempt, epoch, part).await?;
                assert!(
                    seq.is_some_and(|s| s <= last),
                    "{mode}: a replayed part is stored again"
                );
            }
            assert_eq!(
                persisted(&project, attempt)?,
                before,
                "{mode}: a replay adds no row"
            );
        }
        drop(store);
        summaries.push((mode, summary));
    }
    for (mode, summary) in &summaries {
        assert_eq!(
            summary,
            &json!({
                "diagnostics": 1,
                "diagnostic": {"names_the_key": true, "redacted": false},
                "gaps": 1,
                "gap_complete": false,
                "gap_stream": "text",
                "gap_after_the_committed_prefix": true,
                "answer_parts_complete": false,
                "tool_end_complete": true,
                "usage_stored": true,
            }),
            "{mode}"
        );
    }
    Ok(())
}

/// TEST-011-05 with AC-014-04's producer half (decision 4: Claude `keep_alive` is a heartbeat): through the runner
/// and writer, keep_alive frames store their aggregated diagnostic only — no activity, usage, wait, tool or message
/// completion — so while they arrive the run's last current activity stays the compaction (t1); the result's usage
/// (t2) moves it. A usage without context window keeps `context_limit` null. The frames are synthetic.
#[tokio::test]
async fn test_011_05_keep_alive_makes_no_progress_and_last_activity_follows_committed_facts() -> R {
    let world = World::new()?;
    let body = world.claude_body(None)?;
    let script = world.bin().join("claude.d/public-keep-alive.py");
    let emitted = world.bin().join("claude.d/public-keep-alive-emitted");
    let release = world.bin().join("claude.d/public-keep-alive-release");
    std::fs::write(
        &script,
        r#"import json,os,sys,time
# Synthetic frames (M4-T11 S1-f): the compat compaction fixture's compact_boundary, a tool_use, keep_alive heartbeats.
def say(frame): print(json.dumps(frame), flush=True)
say({'type':'system','subtype':'init','session_id':'keep-alive','model':'fixture'})
say({'type':'system','subtype':'compact_boundary','session_id':'keep-alive','uuid':'ka-compact','compact_metadata':{'trigger':'auto','pre_tokens':1000}})
say({'type':'assistant','uuid':'ka-tool','session_id':'keep-alive','message':{'id':'m1','content':[{'type':'tool_use','id':'call-ka','name':'Bash','input':{'command':'sleep 1'}}]}})
for _ in range(3): say({'type':'keep_alive'})
open(sys.argv[1],'w').close()
while not os.path.exists(sys.argv[2]):
    time.sleep(0.02)
for _ in range(2): say({'type':'keep_alive'})
say({'type':'user','uuid':'ka-result','session_id':'keep-alive','message':{'role':'user','content':[{'type':'tool_result','tool_use_id':'call-ka','content':'slept','is_error':False}]}})
say({'type':'result','uuid':'ka-done','subtype':'success','is_error':False,'result':'KA_DONE','session_id':'keep-alive','usage':{'input_tokens':5,'output_tokens':2}})
"#,
    )?;
    let body = body.replace(
        "case \"$HOH_ATTEMPT_ID\" in",
        &format!(
            "case \"$HOH_ATTEMPT_ID\" in\n *KEEP-ALIVE*) exec python3 '{}' '{}' '{}' ;;",
            script.display(),
            emitted.display(),
            release.display()
        ),
    );
    world.script("claude", &body)?;
    world.bind_installed()?;
    let host = start_when_free(world.config()).await?;
    let attempt = "KEEP-ALIVE/attempt-1";
    let outcome = async {
        let project = world.project();
        let run = started(&host, &project, "keep-alive").await?;
        ready(&project, &run, &[("KEEP-ALIVE", "developer")])?;
        until_file(&emitted, Duration::from_secs(10)).await?;
        let keep_alive = format!(
            "SELECT {{}} FROM events WHERE kind='public.diagnostic' AND json_extract(payload_json,'$.attempt_id')='{attempt}' \
             AND json_extract(payload_json,'$.frame_kind')='keep_alive'"
        );
        until(&project, &keep_alive.replace("{}", "count(*)"), "1", Duration::from_secs(10)).await?;
        // The two heartbeats after the first add nothing to wait for; let them pass the reader.
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(
            query(&project, &format!("SELECT state FROM attempts WHERE attempt_id='{attempt}'"))?,
            "RUNNING"
        );
        let rows = public_rows(&project, attempt)?;
        let raw = serde_json::to_string(&rows)?;
        let progress: Vec<&Value> = rows
            .iter()
            .filter(|r| r["kind"] == "public.activity" || r["kind"] == "public.usage")
            .collect();
        assert_eq!(progress.len(), 1, "only the compaction is activity: {raw}");
        assert_eq!(progress[0]["payload"]["activity"], "compaction_completed", "{raw}");
        assert_eq!(progress[0]["payload"]["current"], true, "{raw}");
        let t1 = progress[0]["seq"].as_i64().ok_or("t1")?;
        let count = |kind: &str| rows.iter().filter(|r| r["kind"] == kind).count();
        assert_eq!(count("public.tool_started"), 1, "{raw}");
        assert_eq!(count("public.tool_completed"), 0, "a heartbeat completes no tool: {raw}");
        assert_eq!(count("public.message"), 0, "{raw}");
        assert!(
            !rows.iter().any(|r| r["payload"]["activity"]
                .as_str()
                .is_some_and(|a| a.contains("wait"))),
            "no wait activity is invented: {raw}"
        );
        let first: i64 = query(&project, &keep_alive.replace("{}", "min(seq)"))?.parse()?;
        assert!(first > t1);
        let indexed = |seq: i64| {
            format!("SELECT count(*) FROM ui_index_generations WHERE active=1 AND indexed_through>={seq}")
        };
        let last_current = format!(
            "SELECT max(f.seq) FROM ui_run_last_activity_facts f JOIN ui_index_generations g USING(generation) \
             WHERE g.active=1 AND f.run_id='{run}' AND f.current=1"
        );
        until(&project, &indexed(first), "1", Duration::from_secs(10)).await?;
        assert_eq!(
            query(&project, &last_current)?,
            t1.to_string(),
            "heartbeats leave the run's last activity at t1"
        );
        std::fs::write(&release, "")?;
        until(
            &project,
            &format!("SELECT state FROM attempts WHERE attempt_id='{attempt}'"),
            "SETTLED",
            Duration::from_secs(15),
        )
        .await?;
        let rows = public_rows(&project, attempt)?;
        let raw = serde_json::to_string(&rows)?;
        let usage: Vec<&Value> = rows
            .iter()
            .filter(|r| r["kind"] == "public.activity" && r["payload"]["activity"] == "usage")
            .collect();
        assert_eq!(usage.len(), 1, "{raw}");
        let t2 = usage[0]["seq"].as_i64().ok_or("t2")?;
        assert!(t2 > t1);
        let u = &usage[0]["payload"]["usage"];
        assert_eq!(u["input_tokens"], 5, "{raw}");
        assert_eq!(u.get("context_limit"), Some(&Value::Null), "unknown stays null: {raw}");
        assert_eq!(u.get("cost_usd"), Some(&Value::Null), "unknown stays null: {raw}");
        assert_eq!(
            rows.iter()
                .filter(|r| r["kind"] == "public.activity" || r["kind"] == "public.usage")
                .count(),
            2,
            "the compaction and the usage, nothing from heartbeats: {raw}"
        );
        assert_eq!(
            rows.iter().filter(|r| r["kind"] == "public.tool_completed").count(),
            1,
            "{raw}"
        );
        let counts: Vec<i64> = rows
            .iter()
            .filter(|r| r["kind"] == "public.diagnostic" && r["payload"]["frame_kind"] == "keep_alive")
            .filter_map(|r| r["payload"]["count"].as_i64())
            .collect();
        assert_eq!(counts, vec![1, 5], "first, then the running total at the end: {raw}");
        until(&project, &indexed(t2), "1", Duration::from_secs(10)).await?;
        // FLAKE-88 reproduction: let the next Commander wake commit before reading the index.
        tokio::time::sleep(Duration::from_secs(6)).await;
        let h = query(&project, "SELECT max(seq) FROM events")?.parse()?;
        until(&project, &indexed(h), "1", Duration::from_secs(10)).await?;
        let newest = query(&project, &last_current)?;
        let commander = query(
            &project,
            &format!(
                "SELECT count(*) FROM events WHERE seq={newest} AND kind='public.activity' \
                 AND json_extract(payload_json,'$.attempt_id') LIKE '{run}/trigger/%/turn/%/attempt-%'"
            ),
        )?;
        eprintln!("FLAKE-88 t2={t2} latest={newest} Commander activity={commander}");
        assert_eq!(query(&project, &last_current)?, t2.to_string(), "the usage is t2");
        R::Ok(())
    }
    .await;
    let _ = std::fs::write(&release, "");
    host.shutdown().await;
    world.stop_fakes()?;
    outcome
}

/// TEST-011-05 (the field table's "auto_retry 只保留活动标记"; Pi's `agent_end` is not the end): pi 1.5.0's recorded
/// 429 turn (`_provider-faults/pi/1.5.0/rpc-fault-429-retry-after`, replayed record by record) retries three times.
/// Held after its last `auto_retry_end`, every retry activity is stored and current while the attempt still runs
/// and no stream-end gap exists; released, pi settles on the recorded 429 and the attempt fails with that error's
/// provider class, never a stream-end gap; cut there instead (the stream ends before `agent_settled`), the attempt
/// fails and the writer stores the `native_stream_unfinished` gap with the attempt's identity.
#[tokio::test]
async fn test_011_05_pi_retry_is_not_settled_through_product_runner() -> R {
    let recorded = std::fs::read_to_string(format!(
        "{FAULTS}/pi/1.5.0/rpc-fault-429-retry-after/stdout.jsonl"
    ))?;
    let lines: Vec<&str> = recorded.lines().collect();
    let kind = |l: &str| {
        serde_json::from_str::<Value>(l)
            .map(|v| v["type"].clone())
            .ok()
    };
    let last_end = lines
        .iter()
        .rposition(|l| kind(l) == Some(json!("auto_retry_end")))
        .ok_or("no auto_retry_end")?;
    assert_eq!(kind(lines[last_end + 1]), Some(json!("agent_settled")));
    // The provider error the recorded turn stops with (its final assistant message), and its class.
    let error = lines
        .iter()
        .rev()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .find(|f| f["type"] == "message_end" && f["message"]["role"] == "assistant")
        .and_then(|f| f["message"]["errorMessage"].as_str().map(str::to_owned))
        .ok_or("no final provider error")?;
    assert!(error.starts_with("429 "), "{error}");
    let class = hoh_agents::pi::error_class(&error);
    assert_eq!(class, "PERMANENT_EXTERNAL");
    let attempt = "RETRY/attempt-1";
    for cut in [false, true] {
        let world = World::new()?;
        world.claude(None)?;
        world.codex("gpt-6-astra")?;
        world.pi()?;
        let release = world.bin().join("pi.d/retry-release");
        let mut frames = lines[..=last_end].join("\n") + "\n";
        if cut {
            frames.push_str(&format!("{}\n", json!({"hoh_exit": 0})));
        } else {
            frames.push_str(&format!(
                "{}\n",
                json!({"hoh_hold": release.display().to_string()})
            ));
            frames.push_str(&(lines[last_end + 1..].join("\n") + "\n"));
        }
        std::fs::write(world.bin().join("pi.d/frames.jsonl"), frames)?;
        world.bind_installed()?;
        let host = start_when_free(world.config()).await?;
        let project = world.project();
        let state = format!("SELECT state FROM attempts WHERE attempt_id='{attempt}'");
        let outcome = async {
            let run = started(&host, &project, "retry").await?;
            ready(&project, &run, &[("RETRY", "qa")])?;
            let activity = |name: &str| {
                format!(
                    "SELECT count(*) FROM events WHERE kind='public.activity' AND \
                     json_extract(payload_json,'$.attempt_id')='{attempt}' AND json_extract(payload_json,'$.activity')='{name}'"
                )
            };
            let unfinished = format!(
                "SELECT count(*) FROM events WHERE kind='public.gap' AND json_extract(payload_json,'$.attempt_id')='{attempt}' \
                 AND json_extract(payload_json,'$.reason')='native_stream_unfinished'"
            );
            if cut {
                until(
                    &project,
                    &format!("SELECT state<>'RUNNING' AND state<>'STARTING' AND state<>'PREPARED' FROM attempts WHERE attempt_id='{attempt}'"),
                    "1",
                    Duration::from_secs(30),
                )
                .await?;
                assert_eq!(
                    query(&project, &format!("SELECT state||'/'||coalesce(failure_reason,'') FROM attempts WHERE attempt_id='{attempt}'"))?,
                    "FAILED/PROTOCOL_INCOMPLETE",
                    "a retry's end is not the turn's end"
                );
                assert_eq!(query(&project, &activity("auto_retry_end"))?, "1");
                assert_eq!(query(&project, &unfinished)?, "1", "the stream ended before pi settled");
                let rows = public_rows(&project, attempt)?;
                let gap = rows
                    .iter()
                    .find(|r| r["kind"] == "public.gap" && r["payload"]["reason"] == "native_stream_unfinished")
                    .ok_or("gap")?;
                let retry = rows
                    .iter()
                    .find(|r| r["payload"]["activity"] == "auto_retry_end")
                    .ok_or("retry")?;
                for key in IDENTITY {
                    assert_eq!(gap["payload"][key], retry["payload"][key], "gap {key}");
                }
                assert_eq!(gap["payload"]["complete"], false);
            } else {
                until(&project, &activity("auto_retry_end"), "1", Duration::from_secs(30)).await?;
                tokio::time::sleep(Duration::from_millis(300)).await;
                assert_eq!(query(&project, &state)?, "RUNNING", "every retry ended, pi not settled");
                assert_eq!(query(&project, &activity("auto_retry_start"))?, "3");
                assert_eq!(
                    query(
                        &project,
                        &format!(
                            "SELECT count(*) FROM events WHERE kind='public.activity' AND \
                             json_extract(payload_json,'$.attempt_id')='{attempt}' AND \
                             json_extract(payload_json,'$.activity') LIKE 'auto_retry_%' AND \
                             json_extract(payload_json,'$.current')=0"
                        )
                    )?,
                    "0",
                    "retry activity of a running attempt is current"
                );
                assert_eq!(query(&project, &unfinished)?, "0");
                std::fs::write(&release, "")?;
                until(
                    &project,
                    &format!("SELECT state<>'RUNNING' FROM attempts WHERE attempt_id='{attempt}'"),
                    "1",
                    Duration::from_secs(30),
                )
                .await?;
                // T11S1F-103: pi settled on the recorded 429: the attempt fails with that error's provider class.
                assert_eq!(
                    query(&project, &format!("SELECT state||'/'||coalesce(failure_reason,'') FROM attempts WHERE attempt_id='{attempt}'"))?,
                    format!("FAILED/{class}"),
                    "the recorded provider error ends the turn"
                );
                let failed: Vec<(Value, Value)> = attempt_events(&project, attempt, "adapter.turn_failed")?
                    .into_iter()
                    .map(|p| (p["reason"].clone(), p["errorMessage"].clone()))
                    .collect();
                assert_eq!(failed, vec![(json!(class), json!(error))], "the final error is kept with its class");
                assert_eq!(query(&project, &unfinished)?, "0", "pi settled: no unfinished gap");
            }
            R::Ok(())
        }
        .await;
        let _ = std::fs::write(&release, "");
        host.shutdown().await;
        world.stop_fakes()?;
        outcome.map_err(|e| format!("cut={cut}: {e}"))?;
    }
    Ok(())
}

/// TEST-011-05 (decision 1, S1-d's hard-list removal through the real chain): claude 2.1.333, a version the old
/// allow-list (2.1.317/318) never had, is verified on its own (its recorded help, the current suite) and its recorded
/// read-file turn (`claude/2.1.333/read-file-success`, replayed unchanged) reaches public storage: the Read tool's start
/// and end, the recorded reply complete, its usage, no unsupported or unreviewed diagnostic. A codex reporting 0.171.0
/// with that version's recorded helps and App Server schema runs its turn (core Verified) while its App Server public
/// group is NOT_RUN (`schema_closed`, S1-c): only the unsupported diagnostic, naming the version, the transport and the
/// case, is stored.
#[tokio::test]
async fn test_011_05_a_new_version_verified_on_its_own_publishes_through_product_runner() -> R {
    let recording = std::fs::read_to_string(format!(
        "{PROTOCOL}/claude/2.1.333/read-file-success/stdout.jsonl"
    ))?;
    let reply = recording
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .filter(|f| f["type"] == "assistant")
        .flat_map(|f| {
            f["message"]["content"]
                .as_array()
                .cloned()
                .unwrap_or_default()
        })
        .find(|c| c["type"] == "text")
        .and_then(|c| c["text"].as_str().map(str::to_owned))
        .ok_or("no recorded reply")?;
    for agent in ["claude", "codex"] {
        let world = World::new()?;
        world.pi()?;
        if agent == "claude" {
            world.codex("gpt-6-astra")?;
            let old = world.claude_body(None)?;
            let body = old
                .replace(
                    &format!("{PROTOCOL}/claude/2.1.318"),
                    &format!("{PROTOCOL}/claude/2.1.333"),
                )
                .replace(
                    "echo '2.1.318 (Claude Code)'",
                    "echo '2.1.333 (Claude Code)'",
                )
                .replace(
                    "cat \"$f/success/stdout.jsonl\"\n",
                    "cat \"$f/read-file-success/stdout.jsonl\"\n",
                );
            assert_eq!(body.matches("2.1.333").count(), 2, "{body}");
            assert!(body.contains("read-file-success"), "{body}");
            world.script("claude", &body)?;
        } else {
            world.claude(None)?;
            let old = world.codex_body("gpt-6-astra", "A")?;
            let body = old
                .replace(
                    &format!("{PROTOCOL}/codex/0.166.0'"),
                    &format!("{PROTOCOL}/codex/0.171.0'"),
                )
                .replace("echo 'codex-cli 0.166.0'", "echo 'codex-cli 0.171.0'");
            assert_eq!(body.matches("0.171.0").count(), 2, "{body}");
            world.script("codex", &body)?;
        }
        world.bind_installed()?;
        let host = start_when_free(world.config()).await?;
        let project = world.project();
        let (task, role) = if agent == "claude" {
            ("NEW-VERSION", "developer")
        } else {
            ("NEW-APP-SERVER", "reviewer")
        };
        let attempt = format!("{task}/attempt-1");
        let outcome = async {
            let run = started(&host, &project, "new-version").await?;
            ready(&project, &run, &[(task, role)])?;
            until(
                &project,
                &format!("SELECT state FROM attempts WHERE attempt_id='{attempt}'"),
                "SETTLED",
                Duration::from_secs(30),
            )
            .await
            .map_err(|e| {
                let why = query(
                    &project,
                    &format!(
                        "SELECT state||'/'||coalesce(blocked_reason,'') FROM tasks WHERE task_id='{task}'"
                    ),
                )
                .unwrap_or_default();
                format!("{agent}: {e}; task {why}")
            })?;
            let rows = public_rows(&project, &attempt)?;
            let raw = serde_json::to_string(&rows)?;
            let unsupported: Vec<&Value> = rows
                .iter()
                .filter(|r| r["payload"]["activity"] == "public_stream_unsupported")
                .collect();
            if agent == "claude" {
                assert!(unsupported.is_empty(), "{raw}");
                assert!(
                    !rows.iter().any(|r| r["payload"]["activity"] == "unreviewed_native_shape"),
                    "the recorded 2.1.333 frames are inside the reviewed keys: {raw}"
                );
                let start = rows
                    .iter()
                    .find(|r| r["kind"] == "public.tool_started")
                    .ok_or("tool start")?;
                assert_eq!(start["payload"]["name"], "Read", "{raw}");
                assert!(rows.iter().any(|r| r["kind"] == "public.tool_completed"
                    && r["payload"]["block_id"] == start["payload"]["block_id"]));
                assert!(
                    rows.iter().any(|r| r["kind"] == "public.message"
                        && r["payload"]["text"] == json!(reply)
                        && r["payload"]["complete"] == true),
                    "the recorded reply: {raw}"
                );
                assert!(
                    rows.iter().any(|r| r["kind"] == "public.activity"
                        && r["payload"]["activity"] == "usage"
                        && r["payload"]["usage"]["input_tokens"].is_number()),
                    "{raw}"
                );
            } else {
                assert!(
                    rows.iter().all(|r| r["kind"] == "public.diagnostic"),
                    "no native public block of an unverified group: {raw}"
                );
                assert!(!unsupported.is_empty(), "{raw}");
                let text = unsupported[0]["payload"]["text"].as_str().ok_or("first text")?;
                for needle in ["0.171.0", "app-server", "schema_closed", "NOT_RUN"] {
                    assert!(text.contains(needle), "{needle} in {text}");
                }
            }
            R::Ok(())
        }
        .await;
        host.shutdown().await;
        world.stop_fakes()?;
        outcome?;
    }
    Ok(())
}
