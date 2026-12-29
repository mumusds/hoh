//! Included by product integration; protocol fakes drive the actual runner and writer, never live agents.
use super::*;
mod admission;
mod chain;
mod decisions;
mod end_facts;
mod handover;
mod hold;
mod tool_output;
const SECRET: &str = "M4T09_NATIVE_FAULT_SECRET_c17d40b2";
fn public_fixture(mode: &str) -> R<String> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!(
        "../hoh-agents/src/compat/fixtures/{mode}/tool.jsonl"
    ));
    // Since docs/adr/ADR-043.md decision 4 a projected frame with a key outside its family's reviewed keys is diagnosed
    // and never published (proved by the normaliser's test_011_05_an_unreviewed_key_on_a_mapped_object_is_diagnosed_and_never_complete):
    // the forbidden native fields go on the frames the family does not project.
    let family = match mode {
        "claude" => "claude-stream-json-v1",
        "codex" => "codex-app-server-v1",
        "codex-exec" => "codex-exec-v1",
        _ => "pi-rpc-v1",
    };
    let keys = hoh_agents::compat::public::reviewed_keys(family)?;
    let mut out = String::new();
    for line in std::fs::read_to_string(path)?.lines() {
        let mut frame: Value = serde_json::from_str(line)?;
        let output = format!("Authorization: Bearer {SECRET}\nhoh\n").repeat(2000);
        if frame["type"] == "user"
            && let Some(parts) = frame["message"]["content"].as_array_mut()
        {
            for part in parts {
                if part["type"] == "tool_result" {
                    part["content"] = json!(output);
                }
            }
        }
        if frame["method"] == "item/completed"
            && frame["params"]["item"]["type"] == "commandExecution"
        {
            frame["params"]["item"]["aggregatedOutput"] = json!(output);
        }
        if frame["type"] == "item.completed" && frame["item"]["type"] == "command_execution" {
            frame["item"]["aggregated_output"] = json!(output);
        }
        if frame["type"] == "tool_execution_end" {
            frame["result"]["content"] = json!([{"type":"text","text":output}]);
        }
        if keys.frame_spec_of(&frame).is_none() {
            frame["env"] = json!({"TOKEN":SECRET});
            frame["authorization"] = json!(SECRET);
            frame["system_prompt"] = json!(SECRET);
            frame["thinking"] = json!(SECRET);
        }
        // T11S1E-103: after the tool end, one projected frame of a block of its own carries a key outside the reviewed
        // set (its value the secret), so the reject path runs through the real runner, writer and Persistence: only a
        // public.gap on that block and the unreviewed_native_shape diagnostic. S1-f adds the rest of this path's
        // regressions (reopen, DB_BUSY, epoch, migration, public_segments) and the other decision 4 shapes.
        let tool_end = frame["type"] == "user"
            || (frame["method"] == "item/completed"
                && frame["params"]["item"]["type"] == "commandExecution")
            || (frame["type"] == "item.completed" && frame["item"]["type"] == "command_execution")
            || frame["type"] == "tool_execution_end";
        out.push_str(&format!("{frame}\n"));
        if tool_end {
            let rejected = match mode {
                "claude" => {
                    json!({"type":"assistant","uuid":"s1e-unreviewed","message":{"id":"s1e-unreviewed","content":[{"type":"text","text":REJECTED}]},"x_s1e_unreviewed":SECRET})
                }
                "codex" => {
                    json!({"method":"item/completed","params":{"item":{"type":"agentMessage","id":"s1e-unreviewed","text":REJECTED,"x_s1e_unreviewed":SECRET}}})
                }
                "codex-exec" => {
                    json!({"type":"item.completed","item":{"id":"s1e-unreviewed","type":"agent_message","text":REJECTED,"x_s1e_unreviewed":SECRET}})
                }
                _ => {
                    json!({"type":"tool_execution_end","toolCallId":"s1e-unreviewed","toolName":"bash","result":{"content":[{"type":"text","text":REJECTED}]},"isError":false,"x_s1e_unreviewed":SECRET})
                }
            };
            out.push_str(&format!("{rejected}\n"));
        }
    }
    Ok(out)
}
/// The body of the frame [`public_fixture`] gives a key outside its family's reviewed set (T11S1E-103).
const REJECTED: &str = "S1E_REJECTED_BODY";
fn install_public_fixtures(world: &World) -> R {
    install_fixtures_with(world, &public_fixture)
}
/// [`install_public_fixtures`] with each mode's turn from `frames` (called with a mode as [`public_fixture`] is).
fn install_fixtures_with(world: &World, frames: &dyn Fn(&str) -> R<String>) -> R {
    let claude = frames("claude")?;
    let file = world.bin().join("claude.d/public.jsonl");
    std::fs::write(file, &claude)?;
    world.script(
        "claude",
        &world
            .claude_body(None)?
            .replace("$f/success/stdout.jsonl", "$d/public.jsonl"),
    )?;
    std::fs::write(world.bin().join("codex.d/frames.jsonl"), frames("codex")?)?;
    std::fs::write(
        world.bin().join("codex.d/requests.json"),
        json!({"0":"initialize","1":"thread/start","2":"turn/start"}).to_string(),
    )?;
    let exec = world.bin().join("codex.d/public-exec.jsonl");
    std::fs::write(&exec, frames("codex-exec")?)?;
    let script = std::fs::read_to_string(world.bin().join("codex"))?;
    std::fs::write(
        world.bin().join("codex"),
        script.replace("$f/exec/stdout.jsonl", "$d/public-exec.jsonl"),
    )?;
    // An exec turn of an App Server entry is admitted by the same implementation's exec groups (docs/adr/ADR-043.md
    // decision 1): the fake answers `exec resume --help` (common::world).
    world.answer_exec_resume_help()?;
    std::fs::write(world.bin().join("pi.d/frames.jsonl"), frames("pi")?)?;
    std::fs::write(
        world.bin().join("pi.d/commands.json"),
        json!({"hoh-state-1":"get_state","hoh-prompt-2":"prompt"}).to_string(),
    )?;
    Ok(())
}
#[tokio::test]
async fn test_011_05_native_recordings_reach_public_storage_through_product_runner() -> R {
    let mut mode_summaries: Vec<(&str, Value)> = Vec::new();
    for mode in ["claude", "codex", "codex-exec", "pi"] {
        eprintln!("public native mode: {mode}");
        let world = World::new()?;
        world.claude(None)?;
        world.codex("gpt-6-astra")?;
        world.pi()?;
        install_public_fixtures(&world)?;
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
        let outcome = async {
            let project = world.project();
            let role = match mode {
                "claude" => "developer",
                "codex" => "reviewer",
                "codex-exec" => "developer",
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
            let run = started(&host, &project, "public").await?;
            ready(&project, &run, &[("PUBLIC", role)])?;
            if let Err(e) = until(
                &project,
                "SELECT state FROM attempts WHERE attempt_id='PUBLIC/attempt-1'",
                "SETTLED",
                Duration::from_secs(30),
            )
            .await
            {
                return Err(format!(
                    "{mode}: {e}; task={}; binding={}",
                    query(
                        &project,
                        "SELECT state||'/'||coalesce(blocked_reason,'') FROM tasks WHERE task_id='PUBLIC'"
                    )?,
                    query(
                        &project,
                        &format!(
                            "SELECT state||'/'||coalesce(blocked_reason,'') FROM role_bindings WHERE run_id='{run}' AND role='{role}'"
                        )
                    )?
                )
                .into());
            }
            let raw = query(
                &project,
                "SELECT json_group_array(json_object('kind',kind,'seq',seq,'payload',json(payload_json))) FROM (SELECT kind,seq,payload_json FROM events WHERE kind LIKE 'public.%' AND json_extract(payload_json,'$.attempt_id')='PUBLIC/attempt-1' ORDER BY seq)",
            )?;
            let rows: Vec<Value> = serde_json::from_str(&raw)?;
            // docs/adr/ADR-022.md, M4-T08 S1 note: the default-identity file makes no team revision (builtin 0 stays).
            let (config_revision, source) = if mode == "codex-exec" {
                (1, json!({"kind": "command", "command_id": "c-exec-binding"}))
            } else {
                (0, json!({"kind": "builtin"}))
            };
            let revisions: Value = serde_json::from_str(&query(
                &project,
                "SELECT json_group_array(json_object('revision', revision, 'state', state, \
                 'source', json_extract(config_json, '$.source'))) FROM (SELECT * FROM team_revisions ORDER BY revision)",
            )?)?;
            let revisions = revisions.as_array().ok_or("team revisions")?;
            let carried = revisions
                .iter()
                .find(|r| r["revision"] == config_revision)
                .ok_or_else(|| format!("{mode}: no team revision {config_revision}: {revisions:?}"))?;
            assert_eq!(
                carried["source"], source,
                "{mode}: the source of the revision the attempt carries: {revisions:?}"
            );
            let sources: Vec<&Value> = revisions.iter().map(|r| &r["source"]).collect();
            let builtin = json!({"kind": "builtin"});
            let expected: Vec<&Value> = if mode == "codex-exec" {
                vec![&builtin, &source]
            } else {
                vec![&builtin]
            };
            assert_eq!(sources, expected, "{mode}: no file revision is made: {revisions:?}");
            eprintln!("{mode}: team revisions {revisions:?}");
            let messages: Vec<&Value> = rows.iter().map(|r| &r["payload"]).collect();
            assert!(
                !messages.is_empty(),
                "{mode}: real runner must persist native public messages"
            );
            assert!(
                !raw.contains(SECRET),
                "{mode}: forbidden native fields must not reach public storage"
            );
            assert!(
                messages.iter().any(|p| p["text"] == "HOH_SUITE_OK"),
                "{mode}: original assistant text"
            );
            for p in &messages {
                assert_eq!(p["role"], role);
                assert_eq!(p["role_epoch"], 1);
                assert!(p["session_id"].is_string());
                assert_eq!(p["config_revision"], config_revision);
                assert_eq!(p["attempt_id"], "PUBLIC/attempt-1");
                assert!(p["block_id"].is_string());
                assert!(p["native_stream"].is_string());
            }
            let start_row = rows
                .iter()
                .find(|r| r["kind"] == "public.tool_started")
                .ok_or("tool start")?;
            let end_row = rows
                .iter()
                .find(|r| r["kind"] == "public.tool_completed")
                .ok_or("tool end")?;
            let msg_row = rows
                .iter()
                .find(|r| r["kind"] == "public.message" && r["payload"]["text"] == "HOH_SUITE_OK")
                .ok_or("assistant message")?;
            let usage_row = rows
                .iter()
                .find(|r| r["kind"] == "public.activity" && r["payload"]["activity"] == "usage")
                .ok_or("usage activity")?;
            assert!(
                start_row["seq"].as_i64() < end_row["seq"].as_i64(),
                "{mode}: tool_started must precede tool_completed"
            );
            assert!(
                end_row["seq"].as_i64() < msg_row["seq"].as_i64(),
                "{mode}: tool_completed must precede final answer"
            );
            let start = &start_row["payload"];
            let end = &end_row["payload"];
            assert_eq!(start["block_id"], end["block_id"]);
            assert!(end.get("text").is_none(), "large tool body is an object");
            assert_eq!(end["redacted"], true);
            let refs = end["refs"].as_array().ok_or("public result references")?;
            let mut expanded = Vec::new();
            for reference in refs {
                expanded.extend(std::fs::read(
                    project.join(reference["path"].as_str().ok_or("public object path")?),
                )?);
            }
            let expanded = String::from_utf8(expanded)?;
            assert!(expanded.contains("hoh"));
            assert!(
                !expanded.contains(SECRET),
                "{mode}: public objects exclude credentials"
            );
            let usage = usage_row["payload"]["usage"]
                .as_object()
                .ok_or("usage object")?;
            assert!(usage["input_tokens"].is_number(), "{mode}: explicit usage");
            // Explicit JSON null for unknown capability fields (AC-011-05).
            if matches!(mode, "pi" | "codex-exec" | "claude") {
                assert_eq!(
                    usage.get("context_limit"),
                    Some(&Value::Null),
                    "{mode}: unknown context_limit must be explicit null"
                );
            }
            if matches!(mode, "codex" | "codex-exec") {
                assert_eq!(
                    usage.get("cost_usd"),
                    Some(&Value::Null),
                    "{mode}: unknown cost_usd must be explicit null"
                );
            }
            assert_ne!(
                query(
                    &project,
                    "SELECT count(*) FROM public_native_parts WHERE attempt_id='PUBLIC/attempt-1'"
                )?,
                "0"
            );
            // T11S1E-103: the frame with the unreviewed key left one gap on its block and nothing else there, the
            // diagnostic names the key, and neither its body nor the secret it carried was persisted.
            let rejected: Vec<&Value> = rows
                .iter()
                .filter(|r| {
                    r["kind"] == "public.gap"
                        && r["payload"]["reason"] == "unreviewed_native_shape"
                })
                .collect();
            assert_eq!(rejected.len(), 1, "{mode}: one gap on the rejected frame's block: {raw}");
            let gap = &rejected[0]["payload"];
            assert!(
                gap["native_item_id"]
                    .as_str()
                    .is_some_and(|id| id.contains("s1e-unreviewed")),
                "{mode}: the gap names the rejected block: {gap}"
            );
            assert_eq!(gap["complete"], false);
            assert!(
                rows.iter()
                    .filter(|r| r["payload"]["block_id"] == gap["block_id"])
                    .all(|r| r["kind"] == "public.gap"),
                "{mode}: no message or tool event on the rejected block: {raw}"
            );
            assert!(!raw.contains(REJECTED), "{mode}: the rejected body is not published");
            assert!(
                rows.iter().any(|r| r["kind"] == "public.diagnostic"
                    && r["payload"]["activity"] == "unreviewed_native_shape"
                    && r["payload"]["text"]
                        .as_str()
                        .is_some_and(|t| t.contains("/\"x_s1e_unreviewed\": key outside the reviewed set"))),
                "{mode}: the unreviewed_native_shape diagnostic: {raw}"
            );
            let summary = json!({
                "ordered": [
                    start_row["kind"],
                    end_row["kind"],
                    msg_row["kind"],
                    usage_row["kind"],
                ],
                "tool_block_equal": start["block_id"] == end["block_id"],
                "tool_streams": [start["stream"], end["stream"]],
                "tool_end_complete": end["complete"],
                "tool_end_redacted": end["redacted"],
                "tool_end_has_hoh": expanded.contains("hoh"),
                "msg_speaker": msg_row["payload"]["speaker"],
                "msg_text": msg_row["payload"]["text"],
                "msg_complete": msg_row["payload"]["complete"],
                "msg_stream": msg_row["payload"]["stream"],
                "usage_activity": usage_row["payload"]["activity"],
                "usage_has_input": usage["input_tokens"].is_number(),
                "usage_has_output": usage["output_tokens"].is_number(),
            });
            R::Ok(summary)
        }
        .await;
        host.shutdown().await;
        world.stop_fakes()?;
        mode_summaries.push((mode, outcome?));
    }
    for (mode, summary) in &mode_summaries[1..] {
        assert_eq!(
            &mode_summaries[0].1, summary,
            "cross-mode public normalized fields, order, and identity invariants must match ({} vs {mode})",
            mode_summaries[0].0
        );
    }
    Ok(())
}

#[derive(Debug, Default)]
struct PublicBusy {
    busy: std::sync::atomic::AtomicBool,
    public: std::sync::atomic::AtomicBool,
    group: std::sync::atomic::AtomicBool,
    seen: std::sync::atomic::AtomicUsize,
    /// Busy answers given to a grouped job (C5SSE-R-354: the group path ran).
    group_refusals: std::sync::atomic::AtomicUsize,
}
impl hoh_core::persistence::FaultHooks for PublicBusy {
    fn before_job(&self, job: &'static str) {
        self.public.store(
            job == "Public" || job == "PublicGroup",
            std::sync::atomic::Ordering::SeqCst,
        );
        self.group
            .store(job == "PublicGroup", std::sync::atomic::Ordering::SeqCst);
    }
    fn before_commit(&self) -> Result<(), hoh_core::persistence::PersistError> {
        if self.public.load(std::sync::atomic::Ordering::SeqCst)
            && self.busy.load(std::sync::atomic::Ordering::SeqCst)
        {
            if self.group.load(std::sync::atomic::Ordering::SeqCst) {
                self.group_refusals
                    .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            }
            self.seen.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Err(hoh_core::persistence::PersistError::Busy(
                "public stream fault injection".into(),
            ))
        } else {
            Ok(())
        }
    }
}
#[tokio::test]
async fn test_011_05_db_busy_pauses_inactivity_and_cancel_still_reaches_process() -> R {
    use std::sync::{Arc, atomic::Ordering};
    for cancel_while_busy in [true, false] {
        let world = World::new()?;
        let body = world.claude_body(None)?;
        // All frames in one write (C5SSE-R-453): the reader's first read holds the init and many frames, so the drain's
        // first take while Busy holds several parts and meets the group path (a lone first part would stay on the
        // single path for as long as Busy lasts).
        let script = world.bin().join("claude.d/public-busy.py");
        let emitted = world.bin().join("claude.d/public-emitted");
        std::fs::write(
            &script,
            r#"import json,signal,sys
signal.signal(signal.SIGINT,lambda *_:sys.exit(0))
signal.signal(signal.SIGTERM,lambda *_:sys.exit(0))
frames=[json.dumps({'type':'system','subtype':'init','session_id':'public-busy','model':'fixture'})]
frames+=[json.dumps({'type':'assistant','uuid':str(n),'message':{'id':str(n),'content':[{'type':'text','text':'x'*4096}]}}) for n in range(300)]
sys.stdout.write(''.join(f+'\n' for f in frames));sys.stdout.flush()
open(sys.argv[1],'w').close()
signal.pause()
"#,
        )?;
        let body = body.replace(
            "case \"$HOH_ATTEMPT_ID\" in",
            &format!(
                "case \"$HOH_ATTEMPT_ID\" in\n *PUBLIC-BUSY*) exec python3 '{}' '{}' ;;",
                script.display(),
                emitted.display()
            ),
        );
        world.script("claude", &body)?;
        world.bind_installed()?;
        let faults = Arc::new(PublicBusy::default());
        faults.busy.store(true, Ordering::SeqCst);
        let mut config = watched(&world);
        // M4T09R-105: keep quiet generous enough for fake startup under load while sleeping longer than quiet during DB_BUSY.
        config.watchdog.quiet = Duration::from_millis(1000);
        config.watchdog.every = Duration::from_millis(50);
        config.store.faults = faults.clone();
        let host = start_when_free(config).await?;
        let outcome=async {
            let project=world.project();let run=started(&host,&project,"busy").await?;
            ready(&project,&run,&[("PUBLIC-BUSY","developer")])?;
            let until=Instant::now()+Duration::from_secs(10);
            while faults.seen.load(Ordering::SeqCst)==0 {if Instant::now()>until{return Err("no real public persistence attempt".into());}tokio::time::sleep(Duration::from_millis(10)).await;}
            tokio::time::sleep(Duration::from_millis(1500)).await;
            assert_eq!(query(&project,&watchdog_events("PUBLIC-BUSY/attempt-1","attempt.inactive"))?,"0","local storage blocking is not agent silence");
            let grouped=faults.group_refusals.load(Ordering::SeqCst);
            assert!(grouped>=1,"the Busy fault met the group path (a PublicGroup job), group_refusals={grouped}");
            if !cancel_while_busy {
                faults.busy.store(false,Ordering::SeqCst);until_file(&emitted,Duration::from_secs(10)).await?;
                super::until(&project,&watchdog_events("PUBLIC-BUSY/attempt-1","attempt.inactive"),"1",Duration::from_secs(10)).await?;
                assert_ne!(query(&project,"SELECT count(*) FROM events WHERE kind='runner.diagnostic' AND json_extract(payload_json,'$.reason')='public_storage_backpressure'")?,"0","local blocking has a persisted diagnostic");
            }
            let revision=query(&project,&format!("SELECT revision FROM runs WHERE run_id='{run}'"))?.parse::<i64>()?;
            let(status,answer)=common::fresh(json!(revision),|revision|{let body=json!({"schema_version":"1.0","command_id":"cancel-public","idempotency_key":"cancel-public","expected_revision":revision,"kind":"CancelRun","run_id":run,"payload":{"reason":"stop fixture"}});let host=&host;async move{exchange(host,"POST","/v1/commands",Some(&body)).await}}).await?;
            assert_eq!(status,202,"{answer}");
            super::until(&project,&format!("SELECT state FROM runs WHERE run_id='{run}'"),"CANCELLED",Duration::from_secs(15)).await?;
            assert_eq!(query(&project,"SELECT count(*) FROM attempts WHERE task_id='PUBLIC-BUSY' AND state IN ('PREPARED','STARTING','RUNNING')")?,"0");
            R::Ok(())
        }.await;
        faults.busy.store(false, Ordering::SeqCst);
        host.shutdown().await;
        world.stop_fakes()?;
        outcome?;
    }
    Ok(())
}
#[derive(Debug)]
struct PublicCapacity(std::sync::atomic::AtomicU64);
impl hoh_core::persistence::FaultHooks for PublicCapacity {
    fn public_available_bytes(&self) -> Option<u64> {
        Some(self.0.load(std::sync::atomic::Ordering::SeqCst))
    }
}
#[tokio::test]
async fn test_011_05_http_input_original_objects_idempotency_and_single_low_space_error() -> R {
    let world = World::new()?;
    let capacity = std::sync::Arc::new(PublicCapacity(std::sync::atomic::AtomicU64::new(u64::MAX)));
    let mut config = world.config();
    config.runner = None;
    config.store.faults = capacity.clone();
    let host = start_when_free(config).await?;
    let result=async {
        let project=world.project();let run=started(&host,&project,"input-public").await?;ready(&project,&run,&[])?;
        capacity.0.store(0,std::sync::atomic::Ordering::SeqCst);
        let text="original\r\n用户\rtext\n".repeat(2000);let normalized=text.replace("\r\n","\n").replace('\r',"\n");
        let revision=query(&project,&format!("SELECT revision FROM runs WHERE run_id='{run}'"))?.parse::<i64>()?;
        let body=json!({"schema_version":"1.0","command_id":"public-input-one","idempotency_key":"public-input-one","expected_revision":revision,"kind":"SendInput","run_id":run,"payload":{"text":text,"target_role":"commander","input_kind":"ASK"}});
        let before=query(&project,"SELECT count(*) FROM input_queue")?;
        for _ in 0..2 {
            let(status,answer)=exchange(&host,"POST","/v1/commands",Some(&body)).await?;
            assert_eq!(status,503,"{answer}");assert_eq!(answer["code"],"STORAGE_LOW_SPACE");assert_eq!(answer["retryable"],false);assert_eq!(answer["details"]["available_bytes"],0);
            assert_eq!(answer["details"]["required_bytes"],(normalized.len() as u64)+(32<<20));
            assert_eq!(query(&project,"SELECT count(*) FROM input_queue")?,before);
            assert_eq!(query(&project,"SELECT count(*) FROM events WHERE kind='public.message'")?,"0");
            assert_eq!(query(&project,"SELECT count(*) FROM commands WHERE command_id='public-input-one'")?,"0");
        }
        capacity.0.store(u64::MAX,std::sync::atomic::Ordering::SeqCst);
        let(status,first)=exchange(&host,"POST","/v1/commands",Some(&body)).await?;assert_eq!(status,202,"{first}");
        let(status,replay)=exchange(&host,"POST","/v1/commands",Some(&body)).await?;assert_eq!(status,202,"{replay}");
        assert_eq!(query(&project,"SELECT count(*) FROM public_input_blocks")?,"1");
        let mut second=body.clone();second["command_id"]=json!("public-input-two");second["idempotency_key"]=json!("public-input-two");second["expected_revision"]=json!(query(&project,&format!("SELECT revision FROM runs WHERE run_id='{run}'"))?.parse::<i64>()?);
        let(status,answer)=exchange(&host,"POST","/v1/commands",Some(&second)).await?;assert_eq!(status,202,"{answer}");
        assert_eq!(query(&project,"SELECT count(*) FROM public_input_blocks")?,"2");
        assert_eq!(query(&project,"SELECT count(*) FROM public_segments")?,"2");assert_eq!(query(&project,"SELECT count(DISTINCT artifact_id) FROM public_segments")?,"1");
        let path=query(&project,"SELECT a.path FROM artifacts a JOIN public_segments p USING(artifact_id) LIMIT 1")?;
        assert_eq!(std::fs::read(project.join(path))?,normalized.as_bytes());
        let public:Value=serde_json::from_str(&query(&project,"SELECT payload_json FROM events WHERE kind='public.message' ORDER BY seq LIMIT 1")?)?;
        assert!(public.get("text").is_none());assert_eq!(public["speaker"],"user");assert!(public["attempt_id"].is_null());
        R::Ok(())
    }.await;
    host.shutdown().await;
    world.stop_fakes()?;
    result
}

#[derive(Debug, Default)]
struct PublicDiagnosticFault {
    job: std::sync::Mutex<&'static str>,
    public_count: std::sync::atomic::AtomicUsize,
    arm_diag_refusal: std::sync::atomic::AtomicBool,
    refuse_next_commit: std::sync::atomic::AtomicBool,
    diagnostic_refusals: std::sync::atomic::AtomicUsize,
    public_refusals: std::sync::atomic::AtomicUsize,
}
impl hoh_core::persistence::FaultHooks for PublicDiagnosticFault {
    fn before_job(&self, job: &'static str) {
        if let Ok(mut current) = self.job.lock() {
            *current = job;
        }
    }
    fn before_commit(&self) -> Result<(), hoh_core::persistence::PersistError> {
        use std::sync::atomic::Ordering;
        let current = self.job.lock().map(|g| *g).unwrap_or("");
        if current == "Public" || current == "PublicGroup" {
            let n = self.public_count.fetch_add(1, Ordering::SeqCst);
            // The single-thread product runtime publishes this fixture's six parts before the drain
            // runs, so they are one PublicGroup. n=0 refuses that group (every member is blocked)
            // and n=1 commits it. A lone Public job still refuses n in {0, 3, 5}, the single-path
            // frames. One diagnostic is written per blocked member after the guard is released;
            // refusing the next Commit drops the first of those diagnostics.
            if matches!(n, 0 | 3 | 5) {
                self.public_refusals.fetch_add(1, Ordering::SeqCst);
                if n == 0 && self.arm_diag_refusal.load(Ordering::SeqCst) {
                    self.refuse_next_commit.store(true, Ordering::SeqCst);
                }
                return Err(hoh_core::persistence::PersistError::Busy(
                    "injected public DB_BUSY".into(),
                ));
            }
        } else if current == "Commit" && self.refuse_next_commit.swap(false, Ordering::SeqCst) {
            self.diagnostic_refusals.fetch_add(1, Ordering::SeqCst);
            return Err(hoh_core::persistence::PersistError::Busy(
                "injected diagnostic commit DB_BUSY".into(),
            ));
        }
        Ok(())
    }
}

/// No public drain but DIAG's receives anything. A fault hook is told a job's name, never its attempt, so
/// [`PublicDiagnosticFault`]'s count holds only while every public job is DIAG's (FLAKE-120).
#[derive(Debug, Default)]
struct DiagDrainAlone(std::sync::Arc<tokio::sync::Notify>);
impl hoh_app::host::HostHooks for DiagDrainAlone {
    fn public_drain_gate(&self, attempt: &str) -> Option<std::sync::Arc<tokio::sync::Notify>> {
        (attempt != "DIAG/attempt-1").then(|| self.0.clone())
    }
}

#[tokio::test]
async fn test_011_05_drain_survives_backpressure_diagnostic_busy_and_same_offset_parts() -> R {
    use std::sync::{Arc, atomic::Ordering};
    for refuse_diag_commit in [true, false] {
        let world = World::new()?;
        let body = world.claude_body(None)?;
        let frames = world.bin().join("claude.d/public-diag-fault.jsonl");
        std::fs::write(
            &frames,
            [
                json!({"type":"system","subtype":"init","session_id":"diag-fault","model":"fixture"}),
                json!({"type":"assistant","uuid":"f1","session_id":"diag-fault","message":{"id":"m1","content":[{"type":"text","text":"FIRST_BLOCK"}]}}),
                json!({"type":"assistant","uuid":"f2","session_id":"diag-fault","message":{"id":"m2","content":[{"type":"text","text":"PART_ZERO"},{"type":"tool_use","id":"call-1","name":"Bash","input":{"command":"echo ok"}}]}}),
                json!({"type":"assistant","uuid":"f3","session_id":"diag-fault","message":{"id":"m3","content":[{"type":"text","text":"FINAL_BLOCK"}]}}),
                json!({"type":"result","uuid":"f4","subtype":"success","is_error":false,"result":"FINAL_BLOCK","session_id":"diag-fault","usage":{"input_tokens":10,"output_tokens":5}}),
            ]
            .into_iter()
            .map(|v| v.to_string())
            .collect::<Vec<_>>()
            .join("\n")
                + "\n",
        )?;
        // DIAG's turn alone; the Commander's replays the recorded one.
        let body = body.replace(
            "case \"$HOH_ATTEMPT_ID\" in",
            &format!(
                "case \"$HOH_ATTEMPT_ID\" in\n *DIAG/*) cat '{}'; exit 0 ;;",
                frames.display()
            ),
        );
        world.script("claude", &body)?;
        world.bind_installed()?;
        let faults = Arc::new(PublicDiagnosticFault::default());
        faults
            .arm_diag_refusal
            .store(refuse_diag_commit, Ordering::SeqCst);
        let mut config = world.config();
        config.store.faults = faults.clone();
        config.hooks = Arc::new(DiagDrainAlone::default());
        let host = start_when_free(config).await?;
        let outcome = async {
            let project = world.project();
            let run = started(&host, &project, "diag-fault").await?;
            // The Commander's own turn has stored its public parts first (FLAKE-120, as FLAKE-45): its attempt shares
            // the writer, and its jobs are not DIAG's.
            until(
                &project,
                "SELECT count(*)>0 FROM attempts WHERE attempt_id LIKE '%/trigger/%' AND state='SETTLED'",
                "1",
                Duration::from_secs(30),
            )
            .await?;
            ready(&project, &run, &[("DIAG", "developer")])?;
            until(
                &project,
                "SELECT state FROM attempts WHERE attempt_id='DIAG/attempt-1'",
                "SETTLED",
                Duration::from_secs(30),
            )
            .await?;
            assert_eq!(faults.public_refusals.load(Ordering::SeqCst), 1, "refuse_diag_commit={refuse_diag_commit}");
            assert_eq!(
                faults.diagnostic_refusals.load(Ordering::SeqCst),
                usize::from(refuse_diag_commit),
                "refuse_diag_commit={refuse_diag_commit}"
            );
            let raw = query(
                &project,
                "SELECT json_group_array(json(payload_json)) FROM events WHERE kind LIKE 'public.%' AND json_extract(payload_json,'$.attempt_id')='DIAG/attempt-1'",
            )?;
            let messages: Vec<Value> = serde_json::from_str(&raw)?;
            assert!(
                messages.iter().any(|p| p["text"] == "FIRST_BLOCK"),
                "refuse_diag_commit={refuse_diag_commit}: first block persisted: {raw}"
            );
            assert!(
                messages.iter().any(|p| p["text"] == "PART_ZERO"),
                "refuse_diag_commit={refuse_diag_commit}: same-offset part 0 persisted: {raw}"
            );
            assert!(
                messages
                    .iter()
                    .any(|p| p["name"] == "Bash" && p["stream"] == "input"),
                "refuse_diag_commit={refuse_diag_commit}: same-offset part 1 persisted: {raw}"
            );
            assert!(
                messages.iter().any(|p| p["text"] == "FINAL_BLOCK"),
                "refuse_diag_commit={refuse_diag_commit}: drain must stay alive and persist final block: {raw}"
            );
            assert_eq!(
                query(
                    &project,
                    "SELECT count(*) FROM events WHERE kind='public.gap' AND json_extract(payload_json,'$.attempt_id')='DIAG/attempt-1'",
                )?,
                "0",
                "refuse_diag_commit={refuse_diag_commit}: no drain death gap expected"
            );
            // The group Busy blocks all six members, so each gets one diagnostic after the guard is
            // released (today's single path writes one per blocked part). Refusing the next Commit
            // drops the first of those six.
            assert_eq!(
                query(
                    &project,
                    "SELECT count(*) FROM events WHERE kind='runner.diagnostic' AND json_extract(payload_json,'$.attempt_id')='DIAG/attempt-1' AND json_extract(payload_json,'$.reason')='public_storage_backpressure'",
                )?,
                if refuse_diag_commit { "5" } else { "6" },
                "refuse_diag_commit={refuse_diag_commit}: per-part backpressure diagnostics"
            );
            R::Ok(())
        }
        .await;
        host.shutdown().await;
        world.stop_fakes()?;
        outcome?;
    }
    Ok(())
}

/// DB_FULL for the one body that is stored as an object, and for every group. A hook is told a job's name, never its
/// attempt or its parts, and every attempt's jobs pass here (FLAKE-45: the Commander's turn too), so no count of jobs
/// finds the body; that the writer asks for the space of an object while it runs the job does.
#[derive(Debug, Default)]
struct PublicFullFault {
    /// The writer's thread, its job, and whether that job stores a body as an object.
    job: std::sync::Mutex<Option<(std::thread::ThreadId, &'static str, bool)>>,
    gap_refusals_left: std::sync::atomic::AtomicUsize,
    gap_attempts: std::sync::atomic::AtomicUsize,
    /// DB_FULL answers given to a grouped job (C5SSE-R-354: the group path ran and fell back).
    group_refusals: std::sync::atomic::AtomicUsize,
}
impl hoh_core::persistence::FaultHooks for PublicFullFault {
    fn before_job(&self, job: &'static str) {
        if let Ok(mut current) = self.job.lock() {
            *current = Some((std::thread::current().id(), job, false));
        }
    }
    /// Asked for each object a body needs, on the writer's thread; other threads ask for their own reasons.
    fn public_available_bytes(&self) -> Option<u64> {
        if let Ok(mut current) = self.job.lock()
            && let Some((writer, _, object)) = current.as_mut()
            && *writer == std::thread::current().id()
        {
            *object = true;
        }
        None
    }
    fn before_commit(&self) -> Result<(), hoh_core::persistence::PersistError> {
        use std::sync::atomic::Ordering;
        let (current, object) = self
            .job
            .lock()
            .ok()
            .and_then(|g| *g)
            .map_or(("", false), |(_, job, object)| (job, object));
        // A grouped job is the same full database; its parts then come one by one.
        if current == "PublicGroup" {
            self.group_refusals.fetch_add(1, Ordering::SeqCst);
            return Err(hoh_core::persistence::PersistError::Full(
                "injected public DB_FULL".into(),
            ));
        }
        // The dropped body meets a full state DB.
        if current == "Public" && object {
            return Err(hoh_core::persistence::PersistError::Full(
                "injected public DB_FULL".into(),
            ));
        }
        if current == "PublicGap" {
            self.gap_attempts.fetch_add(1, Ordering::SeqCst);
            if self
                .gap_refusals_left
                .try_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1))
                .is_ok()
            {
                return Err(hoh_core::persistence::PersistError::Full(
                    "injected gap DB_FULL".into(),
                ));
            }
        }
        Ok(())
    }
}

#[tokio::test]
async fn test_011_05_db_full_drops_body_retries_its_gap_and_reports_unrecorded_loss_at_end() -> R {
    use std::sync::{Arc, atomic::Ordering};
    // (gap refusals, whether the inline gap is finally written)
    for (refusals, recorded) in [(2usize, true), (usize::MAX, false)] {
        let world = World::new()?;
        let body = world.claude_body(None)?;
        let frames = world.bin().join("claude.d/public-full.jsonl");
        // Above the 16 KiB a body may have in its event: the only body here that needs an object.
        let dropped = "DROPPED_BODY ".repeat(2000);
        std::fs::write(
            &frames,
            [
                json!({"type":"system","subtype":"init","session_id":"full","model":"fixture"}),
                json!({"type":"assistant","uuid":"f1","session_id":"full","message":{"id":"m1","content":[{"type":"text","text":dropped}]}}),
                json!({"type":"assistant","uuid":"f2","session_id":"full","message":{"id":"m2","content":[{"type":"text","text":"AFTER_FULL"}]}}),
                json!({"type":"result","uuid":"f3","subtype":"success","is_error":false,"result":"AFTER_FULL","session_id":"full","usage":{"input_tokens":10,"output_tokens":5}}),
            ]
            .into_iter()
            .map(|v| v.to_string())
            .collect::<Vec<_>>()
            .join("\n")
                + "\n",
        )?;
        // FULL's turn alone; the Commander's replays the recorded one.
        let body = body.replace(
            "case \"$HOH_ATTEMPT_ID\" in",
            &format!(
                "case \"$HOH_ATTEMPT_ID\" in\n *FULL/*) cat '{}'; exit 0 ;;",
                frames.display()
            ),
        );
        world.script("claude", &body)?;
        world.bind_installed()?;
        let faults = Arc::new(PublicFullFault::default());
        faults.gap_refusals_left.store(refusals, Ordering::SeqCst);
        let mut config = world.config();
        config.store.faults = faults.clone();
        let host = start_when_free(config).await?;
        let outcome = async {
            let project = world.project();
            let run = started(&host, &project, "db-full").await?;
            // The Commander's own turn stores its public parts first (FLAKE-45): its attempt shares the writer, and
            // its jobs are not FULL's.
            until(
                &project,
                "SELECT count(*)>0 FROM attempts WHERE attempt_id LIKE '%/trigger/%' AND state='SETTLED'",
                "1",
                Duration::from_secs(30),
            )
            .await?;
            ready(&project, &run, &[("FULL", "developer")])?;
            until(
                &project,
                "SELECT state FROM attempts WHERE attempt_id='FULL/attempt-1'",
                "SETTLED",
                Duration::from_secs(30),
            )
            .await?;
            let label = format!("refusals={refusals}");
            assert_eq!(
                faults.gap_attempts.load(Ordering::SeqCst),
                3,
                "{label}: the gap is tried a bounded number of times"
            );
            let grouped = faults.group_refusals.load(Ordering::SeqCst);
            assert!(
                grouped >= 1,
                "{label}: DB_FULL met the group path and it fell back (a PublicGroup job), group_refusals={grouped}"
            );
            assert_eq!(
                query(&project, "SELECT count(*) FROM events WHERE kind='public.message' AND json_extract(payload_json,'$.attempt_id')='FULL/attempt-1' AND json_extract(payload_json,'$.text')='AFTER_FULL'")?,
                "1",
                "{label}: the drain keeps going after DB_FULL"
            );
            assert_eq!(
                query(&project, "SELECT count(*) FROM events WHERE instr(payload_json,'DROPPED_BODY')>0 OR (kind='public.message' AND json_extract(payload_json,'$.native_item_id')='f1')")?,
                "0",
                "{label}: DB_FULL drops the body"
            );
            let inline = query(&project, "SELECT count(*) FROM events WHERE kind='public.gap' AND json_extract(payload_json,'$.attempt_id')='FULL/attempt-1' AND json_extract(payload_json,'$.reason')='public_storage_error'")?;
            let end = query(&project, "SELECT coalesce((SELECT payload_json FROM events WHERE kind='public.gap' AND json_extract(payload_json,'$.attempt_id')='FULL/attempt-1' AND json_extract(payload_json,'$.reason')='public_output_lost'),'null')")?;
            let end: Value = serde_json::from_str(&end)?;
            if recorded {
                assert_eq!(inline, "1", "{label}: the retried gap is written");
                let gap: Value = serde_json::from_str(&query(&project, "SELECT payload_json FROM events WHERE kind='public.gap' AND json_extract(payload_json,'$.attempt_id')='FULL/attempt-1' AND json_extract(payload_json,'$.reason')='public_storage_error'")?)?;
                assert!(gap["error"].as_str().is_some_and(|e| e.contains("DB_FULL")), "{gap}");
                assert_eq!(gap["dropped_bytes"], dropped.len());
                assert!(end.is_null(), "{label}: nothing unrecorded, no end gap: {end}");
            } else {
                assert_eq!(inline, "0", "{label}");
                assert_eq!(end["first_dropped_offset"], 1, "{label}: {end}");
                assert_eq!(end["unrecorded_parts"], 1, "{label}: {end}");
                assert_eq!(end["dropped_bytes"], dropped.len(), "{label}: {end}");
                assert_eq!(end["complete"], false, "{label}: {end}");
                // The process-end gap carries the attempt's identity and is indexed in its session (DC-M4T09c,
                // M4T09R-500/402).
                let after: Value = serde_json::from_str(&query(&project, "SELECT payload_json FROM events WHERE kind='public.message' AND json_extract(payload_json,'$.attempt_id')='FULL/attempt-1' AND json_extract(payload_json,'$.text')='AFTER_FULL'")?)?;
                for key in ["run_id", "task_id", "role", "role_epoch", "session_id", "config_revision", "spec_id"] {
                    assert_eq!(end[key], after[key], "{label}: end gap {key}: {end} vs {after}");
                }
                assert!(end["session_id"].is_string(), "{label}: {end}");
                assert_eq!(end["current"], false, "{label}: {end}");
                super::until(
                    &project,
                    "SELECT count(*) FROM events e JOIN ui_event_index i ON i.seq=e.seq WHERE e.kind='public.gap' AND json_extract(e.payload_json,'$.reason')='public_output_lost' AND i.attempt_id='FULL/attempt-1' AND i.session_id IS NOT NULL AND i.session_id IN (SELECT i2.session_id FROM events m JOIN ui_event_index i2 ON i2.seq=m.seq WHERE m.kind='public.message' AND json_extract(m.payload_json,'$.text')='AFTER_FULL')",
                    "1",
                    Duration::from_secs(10),
                )
                .await?;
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

#[tokio::test]
async fn test_011_05_low_space_body_writes_gap_without_stalling_attempt_or_inactivity() -> R {
    use std::sync::{Arc, atomic::AtomicU64};
    let world = World::new()?;
    let body = world.claude_body(None)?;
    let script = world.bin().join("claude.d/public-lowspace.py");
    let emitted = world.bin().join("claude.d/public-lowspace-emitted");
    // The attempt starts with space; the test takes it away before the big body (stream B: StartRun's resource pin and
    // the attempt's start objects are refused under low space, so capacity drops only once the attempt runs).
    let begun = world.bin().join("claude.d/public-lowspace-begun");
    let go = world.bin().join("claude.d/public-lowspace-go");
    std::fs::write(
        &script,
        r#"import json,os,signal,sys,time
signal.signal(signal.SIGINT,lambda *_:sys.exit(0))
signal.signal(signal.SIGTERM,lambda *_:sys.exit(0))
print(json.dumps({'type':'system','subtype':'init','session_id':'lowspace','model':'fixture'}),flush=True)
open(sys.argv[2],'w').close()
while not os.path.exists(sys.argv[3]):
    time.sleep(0.02)
print(json.dumps({'type':'assistant','uuid':'big','session_id':'lowspace','message':{'id':'m1','content':[{'type':'text','text':'L'*24576}]}}),flush=True)
print(json.dumps({'type':'assistant','uuid':'small','session_id':'lowspace','message':{'id':'m2','content':[{'type':'text','text':'AFTER_LOW_SPACE'}]}}),flush=True)
open(sys.argv[1],'w').close()
signal.pause()
"#,
    )?;
    let body = body.replace(
        "case \"$HOH_ATTEMPT_ID\" in",
        &format!(
            "case \"$HOH_ATTEMPT_ID\" in\n *LOWSPACE*) exec python3 '{}' '{}' '{}' '{}' ;;",
            script.display(),
            emitted.display(),
            begun.display(),
            go.display()
        ),
    );
    world.script("claude", &body)?;
    world.bind_installed()?;
    let capacity = Arc::new(PublicCapacity(AtomicU64::new(u64::MAX)));
    let mut config = watched(&world);
    config.watchdog.quiet = Duration::from_millis(500);
    config.watchdog.every = Duration::from_millis(25);
    config.store.faults = capacity.clone();
    let host = start_when_free(config).await?;
    let outcome = async {
        let project = world.project();
        let run = started(&host, &project, "lowspace").await?;
        ready(&project, &run, &[("LOWSPACE", "developer")])?;
        until_file(&begun, Duration::from_secs(10)).await?;
        capacity.0.store(0, std::sync::atomic::Ordering::SeqCst);
        std::fs::write(&go, "")?;
        until_file(&emitted, Duration::from_secs(10)).await?;
        super::until(
            &project,
            "SELECT count(*) FROM events WHERE kind='public.gap' AND json_extract(payload_json,'$.attempt_id')='LOWSPACE/attempt-1' AND json_extract(payload_json,'$.reason')='storage_low_space'",
            "1",
            Duration::from_secs(10),
        )
        .await?;
        super::until(
            &project,
            "SELECT count(*) FROM events WHERE kind='public.message' AND json_extract(payload_json,'$.attempt_id')='LOWSPACE/attempt-1' AND json_extract(payload_json,'$.text')='AFTER_LOW_SPACE'",
            "1",
            Duration::from_secs(10),
        )
        .await?;
        assert_eq!(
            query(&project, "SELECT count(*) FROM public_segments")?,
            "0",
            "low-space body must not write an object"
        );
        // The gap carries the identity public::native binds and the dropped part's place (M4T09R-201).
        let gap: Value = serde_json::from_str(&query(
            &project,
            "SELECT payload_json FROM events WHERE kind='public.gap' AND json_extract(payload_json,'$.attempt_id')='LOWSPACE/attempt-1' AND json_extract(payload_json,'$.reason')='storage_low_space'",
        )?)?;
        let after: Value = serde_json::from_str(&query(
            &project,
            "SELECT payload_json FROM events WHERE kind='public.message' AND json_extract(payload_json,'$.attempt_id')='LOWSPACE/attempt-1' AND json_extract(payload_json,'$.text')='AFTER_LOW_SPACE'",
        )?)?;
        for key in ["run_id", "task_id", "role", "role_epoch", "session_id", "config_revision", "spec_id", "native_stream", "current"] {
            assert_eq!(gap[key], after[key], "gap {key}: {gap} vs {after}");
        }
        assert!(gap["session_id"].is_string(), "{gap}");
        assert_eq!(gap["task_id"], "LOWSPACE");
        assert_eq!(gap["role"], "developer");
        assert_eq!(gap["stream"], "text");
        assert_eq!(gap["first_offset"], 0);
        assert_eq!(gap["received_offset"], 1);
        assert_eq!(gap["dropped_bytes"], 24576);
        assert_eq!(gap["complete"], false);
        assert!(gap.get("spec_id").is_some(), "{gap}");
        assert_eq!(
            query(
                &project,
                &format!(
                    "SELECT count(*) FROM public_native_parts WHERE attempt_id='LOWSPACE/attempt-1' AND block_id='{}'",
                    gap["block_id"].as_str().unwrap_or_default()
                ),
            )?,
            "1",
            "the gap takes the dropped part's place"
        );
        // A session-filtered Focus finds the gap beside the session's later message.
        super::until(
            &project,
            "SELECT count(*)>0 FROM events e JOIN ui_event_index i ON i.seq=e.seq WHERE e.kind='public.gap' AND json_extract(e.payload_json,'$.reason')='storage_low_space' AND i.attempt_id='LOWSPACE/attempt-1' AND i.role='developer' AND i.session_id IS NOT NULL AND i.session_id IN (SELECT i2.session_id FROM events m JOIN ui_event_index i2 ON i2.seq=m.seq WHERE m.kind='public.message' AND json_extract(m.payload_json,'$.text')='AFTER_LOW_SPACE')",
            "1",
            Duration::from_secs(10),
        )
        .await?;
        super::until(
            &project,
            &watchdog_events("LOWSPACE/attempt-1", "attempt.inactive"),
            "1",
            Duration::from_secs(10),
        )
        .await?;
        let revision = query(&project, &format!("SELECT revision FROM runs WHERE run_id='{run}'"))?
            .parse::<i64>()?;
        let (status, answer) = common::fresh(json!(revision), |revision| {
            let body = json!({"schema_version":"1.0","command_id":"cancel-lowspace","idempotency_key":"cancel-lowspace","expected_revision":revision,"kind":"CancelRun","run_id":run,"payload":{"reason":"stop lowspace"}});
            let host = &host;
            async move { exchange(host, "POST", "/v1/commands", Some(&body)).await }
        })
        .await?;
        assert_eq!(status, 202, "{answer}");
        super::until(
            &project,
            &format!("SELECT state FROM runs WHERE run_id='{run}'"),
            "CANCELLED",
            Duration::from_secs(15),
        )
        .await?;
        R::Ok(())
    }
    .await;
    host.shutdown().await;
    world.stop_fakes()?;
    outcome
}

#[tokio::test]
async fn test_011_05_committed_public_blocks_are_readable_before_attempt_ends() -> R {
    let world = World::new()?;
    let body = world.claude_body(None)?;
    let script = world.bin().join("claude.d/public-live-read.py");
    let emitted = world.bin().join("claude.d/public-live-emitted");
    let release = world.bin().join("claude.d/public-live-release");
    std::fs::write(
        &script,
        r#"import json,os,sys,time
print(json.dumps({'type':'system','subtype':'init','session_id':'live-read','model':'fixture'}),flush=True)
print(json.dumps({'type':'assistant','uuid':'m1','session_id':'live-read','message':{'id':'msg1','content':[{'type':'text','text':'LIVE_BEFORE_END'},{'type':'tool_use','id':'call-live','name':'Bash','input':{'command':'echo live'}}]}}),flush=True)
open(sys.argv[1],'w').close()
while not os.path.exists(sys.argv[2]):
    time.sleep(0.02)
print(json.dumps({'type':'user','uuid':'m2','session_id':'live-read','message':{'role':'user','content':[{'type':'tool_result','tool_use_id':'call-live','content':'done','is_error':False}]}}),flush=True)
print(json.dumps({'type':'result','uuid':'m3','subtype':'success','is_error':False,'result':'LIVE_BEFORE_END','session_id':'live-read','usage':{'input_tokens':5,'output_tokens':2}}),flush=True)
"#,
    )?;
    let body = body.replace(
        "case \"$HOH_ATTEMPT_ID\" in",
        &format!(
            "case \"$HOH_ATTEMPT_ID\" in\n *LIVE-READ*) exec python3 '{}' '{}' '{}' ;;",
            script.display(),
            emitted.display(),
            release.display()
        ),
    );
    world.script("claude", &body)?;
    world.bind_installed()?;
    let host = start_when_free(world.config()).await?;
    let outcome = async {
        let project = world.project();
        let run = started(&host, &project, "live-read").await?;
        ready(&project, &run, &[("LIVE-READ", "developer")])?;
        until_file(&emitted, Duration::from_secs(10)).await?;
        // Read committed message and tool_started while the attempt is STILL RUNNING.
        super::until(
            &project,
            "SELECT count(*) FROM events WHERE kind='public.message' AND json_extract(payload_json,'$.attempt_id')='LIVE-READ/attempt-1' AND json_extract(payload_json,'$.text')='LIVE_BEFORE_END'",
            "1",
            Duration::from_secs(10),
        )
        .await?;
        super::until(
            &project,
            "SELECT count(*) FROM events WHERE kind='public.tool_started' AND json_extract(payload_json,'$.attempt_id')='LIVE-READ/attempt-1'",
            "1",
            Duration::from_secs(10),
        )
        .await?;
        assert_eq!(
            query(&project, "SELECT state FROM attempts WHERE attempt_id='LIVE-READ/attempt-1'")?,
            "RUNNING",
            "committed public blocks must be readable before the attempt ends"
        );
        // Before result arrives, Claude usage is still unknown (no usage event yet).
        assert_eq!(
            query(
                &project,
                "SELECT count(*) FROM events WHERE kind='public.activity' AND json_extract(payload_json,'$.attempt_id')='LIVE-READ/attempt-1' AND json_extract(payload_json,'$.activity')='usage'"
            )?,
            "0",
            "Claude usage must remain unknown until result arrives"
        );
        std::fs::write(&release, "go")?;
        super::until(
            &project,
            "SELECT state FROM attempts WHERE attempt_id='LIVE-READ/attempt-1'",
            "SETTLED",
            Duration::from_secs(15),
        )
        .await?;
        R::Ok(())
    }
    .await;
    let _ = std::fs::write(&release, "go");
    host.shutdown().await;
    world.stop_fakes()?;
    outcome
}

/// ADAPTER-ITEM-RAW (REQ-011 / AC-011-05, REQ-014): real HTTP `GET /v1/events` through the product host must never
/// emit unredacted `adapter.item` (`command`, `aggregatedOutput`, `aggregated_output`, `changes`), `adapter.error`
/// (`error`), `adapter.ui_request` (`request`), or `adapter.ui_data` (`request`) content while keeping the raw audit
/// rows intact in SQLite and keeping the public stream's redaction unchanged.
#[tokio::test]
async fn test_011_05_adapter_item_raw_http_sse_withholds_unredacted_adapter_content() -> R {
    let bearer = format!("Authorization: Bearer {SECRET}");
    let frames = |mode: &str| -> R<String> {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!(
            "../hoh-agents/src/compat/fixtures/{mode}/tool.jsonl"
        ));
        let mut parsed: Vec<Value> = std::fs::read_to_string(path)?
            .lines()
            .map(serde_json::from_str)
            .collect::<Result<_, _>>()?;
        match mode {
            "codex" => {
                for frame in &mut parsed {
                    if frame["method"] == "item/started"
                        && frame["params"]["item"]["type"] == "commandExecution"
                    {
                        frame["params"]["item"]["command"] =
                            json!(format!("curl -H '{bearer}' https://example.invalid"));
                    }
                    if frame["method"] == "item/completed"
                        && frame["params"]["item"]["type"] == "commandExecution"
                    {
                        frame["params"]["item"]["command"] =
                            json!(format!("curl -H '{bearer}' https://example.invalid"));
                        frame["params"]["item"]["aggregatedOutput"] =
                            json!(format!("{bearer}\nhoh\n"));
                    }
                }
                let end = parsed
                    .iter()
                    .position(|f| f["method"] == "turn/completed")
                    .ok_or("no turn/completed")?;
                let thread = parsed[end]["params"]["threadId"].clone();
                let turn_id = parsed[end]["params"]["turn"]["id"].clone();
                parsed.splice(
                    end..end,
                    [
                        json!({
                            "method": "item/started",
                            "params": {
                                "threadId": thread,
                                "turnId": turn_id,
                                "item": {
                                    "type": "fileChange",
                                    "id": "item-airaw-fc",
                                    "status": "inProgress",
                                    "changes": [{"path": "secret.txt", "kind": {"type": "update"}, "diff": format!("+{bearer}\n")}]
                                }
                            }
                        }),
                        json!({
                            "method": "item/completed",
                            "params": {
                                "threadId": thread,
                                "turnId": turn_id,
                                "item": {
                                    "type": "fileChange",
                                    "id": "item-airaw-fc",
                                    "status": "completed",
                                    "changes": [{"path": "secret.txt", "kind": {"type": "update"}, "diff": format!("+{bearer}\n")}]
                                }
                            }
                        }),
                        json!({
                            "method": "error",
                            "params": {
                                "threadId": thread,
                                "turnId": turn_id,
                                "willRetry": true,
                                "error": {
                                    "message": bearer,
                                    "codexErrorInfo": null,
                                    "additionalDetails": format!("api_key={SECRET}")
                                }
                            }
                        }),
                    ],
                );
            }
            "codex-exec" => {
                for frame in &mut parsed {
                    if frame["type"] == "item.completed"
                        && frame["item"]["type"] == "command_execution"
                    {
                        frame["item"]["aggregated_output"] = json!(format!("{bearer}\nhoh\n"));
                    }
                }
                let end = parsed
                    .iter()
                    .position(|f| f["type"] == "turn.completed")
                    .ok_or("no turn.completed")?;
                parsed.insert(
                    end,
                    json!({"type": "error", "message": format!("token={SECRET}")}),
                );
            }
            "pi" => {
                let start = parsed
                    .iter()
                    .position(|f| f["type"] == "agent_start")
                    .ok_or("no agent_start")?;
                parsed.splice(
                    start + 1..start + 1,
                    [
                        json!({
                            "type": "extension_ui_request",
                            "id": "airaw-confirm",
                            "method": "confirm",
                            "title": "Run?",
                            "message": bearer
                        }),
                        json!({
                            "type": "extension_ui_request",
                            "id": "airaw-notify",
                            "method": "notify",
                            "message": format!("api_key={SECRET}")
                        }),
                    ],
                );
            }
            _ => {}
        }
        Ok(parsed.iter().map(|f| format!("{f}\n")).collect())
    };

    for mode in ["codex", "codex-exec", "pi"] {
        let world = World::new()?;
        world.claude(None)?;
        world.codex("gpt-6-astra")?;
        world.pi()?;
        install_fixtures_with(&world, &frames)?;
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
        let outcome = async {
            let role = match mode {
                "codex" => "reviewer",
                "codex-exec" => "developer",
                _ => "qa",
            };
            if mode == "codex-exec" {
                configure(
                    &host,
                    "airaw-exec-binding",
                    team_revision(&project)?,
                    json!({"developer":{"agent":"codex"},"commander":{"agent":"claude"}}),
                )
                .await?;
            }
            let run = started(&host, &project, &format!("airaw-{mode}")).await?;
            ready(&project, &run, &[("AIRAW", role)])?;
            until(
                &project,
                "SELECT state FROM attempts WHERE attempt_id='AIRAW/attempt-1'",
                "SETTLED",
                Duration::from_secs(45),
            )
            .await?;

            let sse = hold::client_sse(&host, &run).await?;
            let stored: Vec<(&str, String)> = match mode {
                "codex" => vec![
                    (
                        "codex commandExecution",
                        query(
                            &project,
                            "SELECT payload_json FROM events WHERE kind='adapter.item' AND json_extract(payload_json,'$.method')='item/completed' AND json_extract(payload_json,'$.itemType')='commandExecution'",
                        )?,
                    ),
                    (
                        "codex fileChange",
                        query(
                            &project,
                            "SELECT payload_json FROM events WHERE kind='adapter.item' AND json_extract(payload_json,'$.method')='item/completed' AND json_extract(payload_json,'$.itemType')='fileChange'",
                        )?,
                    ),
                    (
                        "codex error",
                        query(&project, "SELECT payload_json FROM events WHERE kind='adapter.error'")?,
                    ),
                ],
                "codex-exec" => vec![
                    (
                        "exec command_execution",
                        query(
                            &project,
                            "SELECT payload_json FROM events WHERE kind='adapter.item' AND json_extract(payload_json,'$.method')='item.completed' AND json_extract(payload_json,'$.itemType')='command_execution'",
                        )?,
                    ),
                    (
                        "exec error",
                        query(&project, "SELECT payload_json FROM events WHERE kind='adapter.error'")?,
                    ),
                ],
                _ => vec![
                    (
                        "pi ui_request",
                        query(&project, "SELECT payload_json FROM events WHERE kind='adapter.ui_request'")?,
                    ),
                    (
                        "pi ui_data",
                        query(&project, "SELECT payload_json FROM events WHERE kind='adapter.ui_data'")?,
                    ),
                ],
            };
            R::Ok((sse, stored))
        }
        .await;
        host.shutdown().await;
        world.stop_fakes()?;
        let (sse, stored) = outcome?;

        // Raw audit rows in SQLite retain the unredacted fields verbatim.
        for (label, raw) in &stored {
            assert!(raw.contains(SECRET), "{label}: raw audit must stay intact");
        }
        assert!(
            !sse.contains(SECRET),
            "{mode}: HTTP /v1/events SSE leaked secret"
        );
        let sse_events: Vec<Value> = sse
            .lines()
            .filter_map(|line| line.strip_prefix("data: "))
            .map(serde_json::from_str)
            .collect::<Result<_, _>>()?;
        let find_sse = |kind: &str, pred: &dyn Fn(&Value) -> bool| {
            sse_events
                .iter()
                .find(|e| e["kind"] == kind && pred(&e["payload"]))
                .cloned()
                .ok_or_else(|| format!("{mode}: missing SSE event {kind}"))
        };
        match mode {
            "codex" => {
                let cmd = find_sse("adapter.item", &|p| {
                    p["method"] == "item/completed" && p["itemType"] == "commandExecution"
                })?;
                assert!(cmd["payload"].get("command").is_none());
                assert!(cmd["payload"].get("aggregatedOutput").is_none());
                assert_eq!(
                    cmd["payload"]["raw_audit_only"],
                    json!(["command", "aggregatedOutput"])
                );
                let fc = find_sse("adapter.item", &|p| {
                    p["method"] == "item/completed" && p["itemType"] == "fileChange"
                })?;
                assert!(fc["payload"].get("changes").is_none());
                assert_eq!(fc["payload"]["raw_audit_only"], json!(["changes"]));
                let err = find_sse("adapter.error", &|_| true)?;
                assert!(err["payload"].get("error").is_none());
                assert_eq!(err["payload"]["raw_audit_only"], json!(["error"]));
                let pub_tool = find_sse("public.tool_completed", &|_| true)?;
                assert_eq!(pub_tool["payload"]["redacted"], json!(true));
            }
            "codex-exec" => {
                let cmd = find_sse("adapter.item", &|p| {
                    p["method"] == "item.completed" && p["itemType"] == "command_execution"
                })?;
                assert!(cmd["payload"].get("aggregated_output").is_none());
                assert_eq!(
                    cmd["payload"]["raw_audit_only"],
                    json!(["aggregated_output"])
                );
                let err = find_sse("adapter.error", &|_| true)?;
                assert!(err["payload"].get("error").is_none());
                assert_eq!(err["payload"]["raw_audit_only"], json!(["error"]));
                let pub_tool = find_sse("public.tool_completed", &|_| true)?;
                assert_eq!(pub_tool["payload"]["redacted"], json!(true));
            }
            _ => {
                let req = find_sse("adapter.ui_request", &|p| p["method"] == "confirm")?;
                assert!(req["payload"].get("request").is_none());
                assert_eq!(req["payload"]["raw_audit_only"], json!(["request"]));
                let data = find_sse("adapter.ui_data", &|p| p["method"] == "notify")?;
                assert!(data["payload"].get("request").is_none());
                assert_eq!(data["payload"]["raw_audit_only"], json!(["request"]));
            }
        }
    }
    Ok(())
}
