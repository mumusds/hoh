//! TEST-011-05, the CR-049 matrix through the product: the host's own prepare, gate, runner and Persistence decide
//! each row, with the compat manifest of the row in the registry the turn's prepare reads. The manifests are SYNTHETIC
//! variants of the entries the product's suite registered for the world's fakes (schema-valid; what each row changes is
//! in its own line). One host and one Run carry every row.
use super::*;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

/// What happens at the start of one attempt's prepare, before it reads the registry.
enum Turned {
    /// The registry holds this manifest (`None`: the project has none).
    Manifest(Option<Value>),
    /// The file is renamed over the agent's executable.
    Replaced(PathBuf, PathBuf),
}

/// A row of the core verdict: its task, role and agent, the manifest its prepare reads, the verdict its refusal names and
/// the whole reason.
type CoreRow<'a> = (
    &'a str,
    &'a str,
    &'a str,
    Option<Value>,
    &'static str,
    String,
);

type Steps = Arc<Mutex<BTreeMap<String, Turned>>>;

/// Make `manifest` the project's compat manifest and have `registry` read it.
fn hold_manifest(
    project: &Path,
    registry: &hoh_app::host::agents::Registry,
    manifest: Option<&Value>,
) -> R {
    let path = project.join(".hoh/compat-manifest.json");
    match manifest {
        Some(manifest) => {
            if let Err(errors) = hoh_core::schema::compat_manifest().validate(manifest) {
                return Err(format!("the row's manifest is not schema-valid: {errors:?}").into());
            }
            let staged = path.with_extension("json.row");
            std::fs::write(&staged, serde_json::to_vec(manifest)?)?;
            std::fs::rename(&staged, &path)?;
        }
        None => std::fs::remove_file(&path)?,
    }
    match registry.open_manifest(project) {
        None => Ok(()),
        Some(said) => Err(format!("the row's manifest was not read: {said:?}").into()),
    }
}

/// `base` with `change` done to `agent`'s entry.
fn varied(base: &Value, agent: &str, change: impl FnOnce(&mut Value)) -> Value {
    let mut manifest = base.clone();
    change(&mut manifest["agents"][agent]);
    manifest
}

/// `base` with `agent`'s cases kept, dropped or changed: `of` gives each case's status, `None` to take it out.
fn cases(base: &Value, agent: &str, of: impl Fn(&str, &str) -> Option<&'static str>) -> Value {
    varied(base, agent, |entry| {
        let kept: Vec<Value> = entry["suite"]["cases"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|c| {
                let (case, status) = (c["case"].as_str()?, c["status"].as_str()?);
                of(case, status).map(|status| json!({"case": case, "status": status}))
            })
            .collect();
        entry["suite"]["cases"] = json!(kept);
    })
}

fn same(status: &str) -> Option<&'static str> {
    match status {
        "PASS" => Some("PASS"),
        "FAIL" => Some("FAIL"),
        _ => Some("NOT_RUN"),
    }
}

/// Whether the entry of `agent` records every case of the public group `prefix` PASS (and has one).
fn group_passes(manifest: &Value, agent: &str, prefix: &str) -> bool {
    let group: Vec<&Value> = manifest["agents"][agent]["suite"]["cases"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|c| c["case"].as_str().is_some_and(|c| c.starts_with(prefix)))
        .collect();
    !group.is_empty() && group.iter().all(|c| c["status"] == "PASS")
}

/// The runs of the fake `agent` for `attempt` (a line of its `calls`), the names only.
fn runs_of(world: &World, agent: &str, attempt: &str) -> usize {
    std::fs::read_to_string(world.bin().join(format!("{agent}.d/calls")))
        .unwrap_or_default()
        .lines()
        .filter(|l| {
            l.split(' ')
                .nth(1)
                .is_some_and(|m| m.ends_with(&format!("/{attempt}")))
        })
        .count()
}

async fn over(project: &Path, attempt: &str, want: &str) -> R {
    until(project, &ended(attempt), want, Duration::from_secs(30))
        .await
        .map_err(|e| {
            let task = attempt.split('/').next().unwrap_or_default();
            let said = query(
                project,
                &format!(
                    "SELECT json_object('task', (SELECT state||'/'||coalesce(blocked_reason,'') FROM tasks WHERE \
                     task_id='{task}'), 'attempt', (SELECT state||'/'||coalesce(failure_reason,'') FROM attempts \
                     WHERE attempt_id='{attempt}'), 'role', (SELECT b.state||'/'||coalesce(b.blocked_reason,'') FROM \
                     role_bindings b JOIN tasks t ON t.role=b.role AND t.run_id=b.run_id WHERE t.task_id='{task}'), \
                     'refused', (SELECT group_concat(payload_json) FROM events WHERE kind='attempt.start_refused' \
                     AND event_id LIKE '{attempt}/%'))"
                ),
            )
            .unwrap_or_else(|q| q.to_string());
            format!("{attempt}: {e}: {said}").into()
        })
}

/// The attempt of `task` that ran to its end, after its `agent` was replaced. The host may have started the task before
/// its staffing bound the role again: such a try is refused for exactly that and the host tries again by itself.
async fn settled(world: &World, task: &str, agent: &str) -> R<String> {
    let project = &world.project();
    let of = format!("FROM attempts WHERE task_id='{task}'");
    until(
        project,
        &format!("SELECT count(*) {of} AND state='SETTLED'"),
        "1",
        Duration::from_secs(60),
    )
    .await?;
    let early: Vec<String> = serde_json::from_str(&query(
        project,
        &format!("SELECT json_group_array(attempt_id) {of} AND state!='SETTLED'"),
    )?)?;
    for attempt in early {
        let events = attempt_events(project, &attempt, "attempt.start_refused")?;
        assert_eq!(events.len(), 1, "{attempt}: {events:?}");
        assert_eq!(events[0]["reason"], "COMPAT_UNVERIFIED", "{attempt}");
        let detail = events[0]["detail"].as_str().ok_or("no detail")?;
        // Exactly those two refusals: its role's session, granted for the agent before; or the file met before a look.
        let session = &attempt_row(project, &attempt)?["session_id"];
        let old = format!(
            "session {} was granted for {{",
            session.as_str().ok_or("no session")?
        );
        let file = world.bin().join(agent);
        let file = file.display();
        let new = format!("{agent}: files changed since the last look: {file} and {file} were {{");
        assert!(
            (detail.starts_with(&old)
                && detail.contains("}, the agent is now {")
                && detail.ends_with("}; it waits for its rebind"))
                || (detail.starts_with(&new) && detail.contains("}, are {")),
            "{attempt}: {detail}"
        );
    }
    query(
        project,
        &format!("SELECT attempt_id {of} AND state='SETTLED'"),
    )
}

/// `attempt` was refused by its prepare: FAILED COMPAT_UNVERIFIED, one `attempt.start_refused` whose detail is `want`,
/// the agent never run for it and no public event of it.
fn refused(world: &World, agent: &str, attempt: &str, want: &str) -> R<Value> {
    let project = world.project();
    let events = attempt_events(&project, attempt, "attempt.start_refused")?;
    assert_eq!(events.len(), 1, "{attempt}: {events:?}");
    assert_eq!(events[0]["reason"], "COMPAT_UNVERIFIED", "{attempt}");
    let detail = events[0]["detail"].as_str().ok_or("no detail")?;
    assert_eq!(detail, want, "{attempt}");
    assert_eq!(
        runs_of(world, agent, attempt),
        0,
        "{attempt}: the agent ran"
    );
    let public = chain::public_rows(&project, attempt)?;
    assert!(public.is_empty(), "{attempt}: {public:?}");
    Ok(json!({"attempt": attempt, "started": false, "detail": detail}))
}

/// The whole diagnostic of an unsupported channel on a Verified core: `who` is the agent, its version and the transport,
/// `families` the candidates, `entry` the manifest's of the agent, `group` the public group with its cases (or nothing).
pub(super) fn diagnosis(
    who: &str,
    families: &str,
    entry: &Value,
    group: &str,
    why: &str,
) -> String {
    let of = |value: &Value| value.as_str().unwrap_or("(none)").to_owned();
    format!(
        "公开流 unsupported：{who}；族候选 {families}；实现 sha256 {}；套件摘要 {}；核心判定 Verified；{group}原因：{why}",
        of(&entry["implementation_sha256"]),
        of(&entry["suite"]["fixture_set_sha256"]),
    )
}

/// `attempt` ran to its end with its public channel unsupported: nothing public but diagnostics (and the all-zero gap
/// of a drain cut at the process end), and no text in them but `want`, whole.
pub(super) fn unsupported(project: &Path, attempt: &str, want: &str) -> R<Value> {
    let rows = chain::public_rows(project, attempt)?;
    for row in &rows {
        let p = &row["payload"];
        let end_gap = row["kind"] == "public.gap"
            && p["reason"] == "public_storage_interrupted_at_process_end"
            && ["dropped_bytes", "dropped_parts", "unrecorded_parts"]
                .iter()
                .all(|k| p[*k] == 0);
        assert!(
            row["kind"] == "public.diagnostic" || end_gap,
            "{attempt}: a public block of an unsupported channel: {row}"
        );
    }
    // One for each kind of frame it met: said once with its text, then counted without one.
    let said: Vec<&Value> = rows
        .iter()
        .map(|r| &r["payload"])
        .filter(|p| p["text"].as_str().is_some_and(|text| !text.is_empty()))
        .collect();
    let kinds: std::collections::BTreeSet<String> =
        said.iter().map(|p| p["frame_kind"].to_string()).collect();
    assert!(
        !said.is_empty() && kinds.len() == said.len(),
        "{attempt}: a diagnostic for each kind of frame: {rows:?}"
    );
    for part in said {
        assert_eq!(
            (&part["activity"], part["text"].as_str()),
            (&json!("public_stream_unsupported"), Some(want)),
            "{attempt}: the only public text is the whole unsupported diagnostic"
        );
    }
    Ok(json!({"attempt": attempt, "started": true, "public": "unsupported", "detail": want}))
}

/// `attempt` published its agent's `answer` complete, and no unsupported diagnostic.
fn published(project: &Path, attempt: &str, answer: &str) -> R<Value> {
    let rows = chain::public_rows(project, attempt)?;
    assert!(unsupported_in(&rows).is_empty(), "{attempt}: {rows:?}");
    let (text, complete, _) = agent_answer(&rows);
    assert_eq!(
        (text.as_str(), complete),
        (answer, true),
        "{attempt}: {rows:?}"
    );
    Ok(json!({"attempt": attempt, "started": true, "public": "published", "text": text}))
}

/// The transports the fake codex ran a turn on for `attempt`, in order.
fn ran_on(world: &World, attempt: &str) -> Vec<String> {
    codex_calls(world, attempt)
        .iter()
        .filter_map(|l| l.split(' ').nth(2).map(str::to_owned))
        .collect()
}

/// `script` renamed over the world's `agent`.
fn install(world: &World, agent: &str, script: &str) -> R {
    let staged = world.bin().join(format!(".{agent}-next"));
    std::fs::write(&staged, script)?;
    std::fs::set_permissions(&staged, std::fs::Permissions::from_mode(0o755))?;
    std::fs::rename(&staged, world.bin().join(agent))?;
    Ok(())
}

/// One turn of `task` on exec with `manifest` in the registry: it runs to its end on exec and publishes its answer, or,
/// given `short` (its public group with its cases, and why), its channel is unsupported for that.
async fn exec_row(
    world: &World,
    registry: &hoh_app::host::agents::Registry,
    run: &str,
    manifest: &Value,
    (task, role): (&str, &str),
    short: Option<(&str, &str)>,
) -> R<Value> {
    let project = world.project();
    hold_manifest(&project, registry, Some(manifest))?;
    ready(&project, run, &[(task, role)])?;
    let attempt = settled(world, task, "codex").await?;
    assert_eq!(ran_on(world, &attempt), ["exec"], "{attempt}");
    let entry = &manifest["agents"]["codex"];
    match short {
        None => published(&project, &attempt, SAMPLE),
        Some((group, why)) => {
            let who = "codex codex-cli 0.166.0 / exec";
            let want = diagnosis(who, "codex-exec-v1", entry, group, why);
            unsupported(&project, &attempt, &want)
        }
    }
}

/// The identity of `entry` as a refusal prints it.
fn printed(entry: &Value) -> String {
    format!(
        "AgentIdentity {{ launcher_path: {}, launcher_sha256: {}, implementation_path: {}, implementation_sha256: {} }}",
        entry["launcher_path"],
        entry["launcher_sha256"],
        entry["implementation_path"],
        entry["implementation_sha256"]
    )
}

/// The stamp of `file`, an agent that is its own launcher, as a refusal prints it.
fn stamped(file: &Path) -> R<Value> {
    use std::os::unix::fs::MetadataExt as _;
    let m = std::fs::metadata(file)?;
    let one = json!({"dev": m.dev(), "ino": m.ino(), "ctime_sec": m.ctime(), "ctime_nsec": m.ctime_nsec()});
    Ok(json!({"launcher": one, "implementation": one}))
}

/// What a prepare read of its agent (the registry's one read for it): the compat judgement, F's own, the public
/// admission's verdict, and why that admission grants the agent's transport no channel (`None`: it does).
#[cfg(debug_assertions)]
#[derive(Debug, Clone, PartialEq)]
struct Judged {
    compat: hoh_core::staffing::Compat,
    fact: Option<hoh_core::staffing::Compat>,
    admission: hoh_core::staffing::Compat,
    no_channel: Option<String>,
}

#[cfg(debug_assertions)]
impl Judged {
    fn of(current: &hoh_app::host::agents::Current) -> Judged {
        Judged {
            compat: current.compat.clone(),
            fact: match &current.fact {
                hoh_core::staffing::Fact::Usable(usable) => Some(usable.compat.clone()),
                _ => None,
            },
            admission: current.public.verdict().clone(),
            no_channel: current
                .public
                .grant(current.public.probed())
                .unverified()
                .map(|u| u.why.clone()),
        }
    }
}

/// The recorded answer of the fakes' turns.
const SAMPLE: &str = "HOH_SAMPLE_OK";

const ZEROS: &str = "0000000000000000000000000000000000000000000000000000000000000000";
const APP_SERVER_GROUP: &str = "public_stream/app-server/";
const EXEC_GROUP: &str = "public_stream/exec/";
/// What GET /v1/runs/{run} shows of `role`'s activity now.
async fn activity(host: &Host, run: &str, role: &str) -> R<Value> {
    let (status, body) = exchange(host, "GET", &format!("/v1/runs/{run}"), None).await?;
    assert_eq!(status, 200, "{body}");
    body["projection"]["activity"]["bindings"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|b| b["role"] == role)
        .cloned()
        .ok_or_else(|| format!("no activity of {role}: {}", body["projection"]["activity"]).into())
}

/// A tool start, a message and a compaction that an ended attempt's stream still had: each would move a current activity.
fn late_parts() -> Vec<hoh_core::public_output::PublicPart> {
    use hoh_core::public_output::{PublicKind, PublicPart};
    let part = |id: &str, stream: &str, kind, text: &str| PublicPart {
        native_stream: "pi".into(),
        native_item_id: id.into(),
        part: 0,
        received_offset: 1 << 20,
        block_key: id.into(),
        stream: stream.into(),
        first_offset: 0,
        kind,
        speaker: (kind == PublicKind::Message).then(|| "assistant".to_owned()),
        name: (kind == PublicKind::ToolStart).then(|| "bash".to_owned()),
        text: text.into(),
        activity: (kind == PublicKind::Activity).then(|| "compaction_start".to_owned()),
        model: None,
        usage: None,
        redacted: false,
        complete: kind == PublicKind::Message,
        frame_kind: None,
        count: None,
        withheld_bytes: None,
        input_id: None,
    };
    vec![
        part(
            "late-message",
            "text",
            PublicKind::Message,
            "LATE_OLD_EPOCH",
        ),
        part("late-compaction", "text", PublicKind::Activity, ""),
        part(
            "late-tool",
            "input",
            PublicKind::ToolStart,
            "command: echo late",
        ),
    ]
}

const CLAUDE_GROUP: &str = "public_stream/stream-json/claude-stream-json-v1/";
const REQUESTS: &str = "supplemental/exec/request_conformance";
/// The six replays of exec's supplementary group (REQ-027 behaviour 3), by name.
const REPLAYS: [&str; 6] = [
    "supplemental/exec/replay/success",
    "supplemental/exec/replay/failure",
    "supplemental/exec/replay/cancel",
    "supplemental/exec/replay/compaction",
    "supplemental/exec/replay/tool",
    "supplemental/exec/replay/unknown_fields",
];

/// `agent`'s cases in `manifest` whose name starts with `prefix`, with their status, sorted.
fn recorded(manifest: &Value, agent: &str, prefix: &str) -> Vec<(String, String)> {
    let mut cases: Vec<(String, String)> = manifest["agents"][agent]["suite"]["cases"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|c| Some((c["case"].as_str()?, c["status"].as_str()?)))
        .filter(|(case, _)| case.starts_with(prefix))
        .map(|(case, status)| (case.to_owned(), status.to_owned()))
        .collect();
    cases.sort();
    cases
}

/// The codex roles of the matrix, one per row: the fake answers no resumed thread.
const CODEX_ROLES: [&str; 15] = [
    "cx_main_own",
    "cx_two",
    "cx_hits",
    "cx_none",
    "cx_other",
    "cx_all",
    "cx_request",
    "cx_replay",
    "cx_replays",
    "cx_case",
    "cx_group",
    "cx_main",
    "cx_main_case",
    "cx_member",
    "cx_schema",
];

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn test_011_05_one_fact_admits_the_attempt_and_its_public_channel_through_product_runner() -> R
{
    let world = World::new()?;
    let project = world.project();
    std::fs::create_dir_all(project.join(".hoh"))?;
    let mut team = "config_version = \"1.0\"\n[team.commander]\nagent = \"claude\"\n".to_owned();
    for role in CODEX_ROLES {
        team.push_str(&format!(
            "[team.{role}]\nagent = \"codex\"\nprompt = \"builtin:reviewer\"\n"
        ));
    }
    std::fs::write(project.join(".hoh/config.toml"), team)?;
    world.claude(None)?;
    world.pi()?;
    // pi's held turn: its answer committed, then the test's release, then a second answer.
    let frames: Vec<Value> = std::fs::read_to_string(world.bin().join("pi.d/frames.jsonl"))?
        .lines()
        .filter(|l| !l.is_empty())
        .map(serde_json::from_str)
        .collect::<Result<_, _>>()?;
    let spoken: Vec<usize> = (0..frames.len())
        .filter(|i| {
            frames[*i]["type"]
                .as_str()
                .is_some_and(|t| t.starts_with("message_"))
                && (frames[*i]["type"] == "message_update"
                    || frames[*i]["message"]["role"] == "assistant")
        })
        .collect();
    let (first, last) = (
        *spoken.first().ok_or("no assistant message")?,
        *spoken.last().ok_or("no assistant message")?,
    );
    let mut held = frames[..=last].to_vec();
    held.push(json!({"hoh_hold": world.bin().join("pi.d/release").display().to_string()}));
    // Another message: its text and its native id are its own.
    let id = frames[last]["message"]["responseId"]
        .as_str()
        .ok_or("no responseId")?;
    for frame in &frames[first..=last] {
        let frame = frame.to_string().replace("H_SAMPLE_OK", "H_AFTER_SWAP");
        held.push(serde_json::from_str(&frame.replace(id, "resp-after-swap"))?);
    }
    held.extend_from_slice(&frames[last + 1..]);
    // The codex of the rows (App Server, exec beside it); beside it one without an App Server, and one whose App Server
    // schema has one more optional member on a mapped object.
    world.codex("gpt-6-astra")?;
    world.answer_exec_resume_help()?;
    let codex = world.bin().join("codex");
    let script = std::fs::read_to_string(&codex)?;
    let help = world.dir.path().join("help-without-app-server.txt");
    std::fs::write(
        &help,
        std::fs::read_to_string(format!("{PROTOCOL}/codex/0.166.0/help.txt"))?
            .lines()
            .filter(|l| !l.starts_with("  app-server "))
            .map(|l| format!("{l}\n"))
            .collect::<String>(),
    )?;
    let no_app_server = script.replace("cat \"$f/help.txt\"", &format!("cat '{}'", help.display()));
    assert_ne!(no_app_server, script);
    // The codex whose App Server answers `name`, the recorded schema with `change` done to the variants of ThreadItem.
    let answering = |name: &str, change: &dyn Fn(&mut Vec<Value>)| -> R<String> {
        let schema = world.dir.path().join(name);
        let copied = Command::new("cp")
            .args([
                "-R",
                &format!("{PROTOCOL}/codex/0.166.0/app-server-schema"),
                &schema.display().to_string(),
            ])
            .status()?;
        assert!(copied.success());
        let notification = schema.join("ServerNotification.json");
        let mut document: Value = serde_json::from_slice(&std::fs::read(&notification)?)?;
        change(
            document["definitions"]["ThreadItem"]["oneOf"]
                .as_array_mut()
                .ok_or("no ThreadItem")?,
        );
        std::fs::write(&notification, serde_json::to_vec(&document)?)?;
        let answers = script.replace("$f/app-server-schema/.", &format!("{}/.", schema.display()));
        assert_ne!(answers, script);
        Ok(answers)
    };
    let is = |item: &Value, kind: &str| item["properties"]["type"]["enum"] == json!([kind]);
    let new_member = answering("schema-new-member", &|items| {
        let mapped: Vec<&mut Value> = items.iter_mut().filter(|i| is(i, "agentMessage")).collect();
        assert_eq!(mapped.len(), 1, "the mapped object of the schema");
        for item in mapped {
            item["properties"]["hohOptional"] = json!({"type": ["string", "null"]});
        }
    })?;
    // No family's predicate holds on a schema without this item (each names it; no core case replays one).
    let no_family = answering("schema-no-family", &|items| {
        let all = items.len();
        items.retain(|i| !is(i, "dynamicToolCall"));
        assert_eq!(items.len(), all - 1);
    })?;
    world.bind_installed()?;
    let path: std::ffi::OsString = world.path().into();
    let manifest_path = project.join(".hoh/compat-manifest.json");
    let register = |agent| -> R<Value> {
        hoh_app::compat::register(&project, agent, &path)?;
        Ok(serde_json::from_slice(&std::fs::read(&manifest_path)?)?)
    };
    use hoh_agents::compat::Agent;
    register(Agent::Claude)?;
    let pi = std::fs::read_to_string(world.bin().join("pi"))?;
    // While `look` is there a look at this pi, its `--version` first, waits: the host cannot find the replacement before
    // the test lets it, however long the prepare that meets the new file takes.
    let look = world.bin().join("pi.d/hold-look");
    let pi_b_body = world.pi_body("B")?.replace(
        "--version) echo '1.5.0'",
        &format!(
            "--version) while [ -e '{}' ]; do sleep 0.02; done; echo '1.5.0'",
            look.display()
        ),
    );
    assert!(pi_b_body.contains("hold-look"));
    world.script("pi", &pi_b_body)?;
    let pi_b = register(Agent::Pi)?["agents"]["pi"].clone();
    let staged_pi = world.bin().join(".pi-B");
    std::fs::rename(world.bin().join("pi"), &staged_pi)?;
    install(&world, "pi", &pi)?;
    register(Agent::Pi)?;
    install(&world, "codex", &no_app_server)?;
    let exec_only = register(Agent::Codex)?;
    install(&world, "codex", &new_member)?;
    let member = register(Agent::Codex)?;
    install(&world, "codex", &no_family)?;
    let unselected = register(Agent::Codex)?;
    install(&world, "codex", &script)?;
    let base = register(Agent::Codex)?;
    for (manifest, transport) in [
        (&exec_only, "exec"),
        (&member, "app-server"),
        (&unselected, "app-server"),
        (&base, "app-server"),
    ] {
        let entry = &manifest["agents"]["codex"];
        assert_eq!(
            (&entry["transport"], &entry["suite"]["status"]),
            (&json!(transport), &json!("PASS")),
            "{entry}"
        );
    }
    // pi_body wrote the held turn of the world's own again.
    std::fs::write(
        world.bin().join("pi.d/hold.jsonl"),
        held.iter().map(|f| format!("{f}\n")).collect::<String>(),
    )?;

    let suites = tempfile::tempdir()?;
    let steps: Steps = Steps::default();
    let failed: Arc<Mutex<Vec<String>>> = Arc::default();
    let registry = world.registry();
    let (their_steps, their_registry, their_project, said) = (
        steps.clone(),
        registry.clone(),
        project.clone(),
        failed.clone(),
    );
    let preparing: hoh_app::host::product::PreparingSeen = Arc::new(move |_role, attempt| {
        let Some(step) = their_steps.lock().ok().and_then(|mut s| s.remove(attempt)) else {
            return;
        };
        let done = match step {
            Turned::Manifest(manifest) => {
                hold_manifest(&their_project, &their_registry, manifest.as_ref())
            }
            Turned::Replaced(from, to) => std::fs::rename(from, to).map_err(Into::into),
        };
        if let (Err(e), Ok(mut said)) = (done, said.lock()) {
            said.push(format!("{attempt}: {e}"));
        }
    });
    #[cfg(debug_assertions)]
    let judged: Arc<Mutex<BTreeMap<String, Judged>>> = Arc::default();
    let mut config = world.config_with(
        hoh_core::config::Config::default(),
        registry.clone(),
        None,
        None,
    );
    let resources = (*config.store.resource_bundle).clone();
    if let Some(runner) = config.runner.as_mut() {
        let executor = hoh_app::host::product::ProductExecutor::new(
            registry.clone(),
            project.clone(),
            env!("CARGO_BIN_EXE_hoh").into(),
            (Duration::from_secs(10), Duration::from_secs(5)),
        )
        .with_global_root(Some(world.global_root()))
        .with_resources(resources)
        .with_preparing(preparing);
        #[cfg(debug_assertions)]
        let executor = {
            let judged = judged.clone();
            executor.with_prepared(Arc::new(move |attempt, current| {
                if let Ok(mut judged) = judged.lock() {
                    judged.insert(attempt.to_owned(), Judged::of(current));
                }
            }))
        };
        runner.executor = Arc::new(executor);
    }
    // A suite the host runs meanwhile (a row's Pending) never publishes over a row's manifest.
    config.hooks = Arc::new(Points {
        hold: Some(suites.path().to_path_buf()),
        ..Points::default()
    });
    let host = start_when_free(config).await?;
    let outcome = async {
        let mut record: Vec<Value> = Vec::new();
        let run = started(&host, &project, "admission").await?;
        // The developer's session and binding, granted once.
        developer_session(&project, &run).await?;
        let binding = developer_binding_and_session(&project, &run)?;
        let granted_at = query(&project, "SELECT max(seq) FROM events")?;
        ready(&project, &run, &[("OWN-CLAUDE", "developer"), ("OWN-PI", "qa")])?;
        over(&project, "OWN-CLAUDE/attempt-1", "SETTLED/").await?;
        over(&project, "OWN-PI/attempt-1", "SETTLED/").await?;
        record.push(published(&project, "OWN-CLAUDE/attempt-1", SAMPLE)?);
        record.push(published(&project, "OWN-PI/attempt-1", SAMPLE)?);

        // G7: the core verdict. Each row's manifest is in the registry as that attempt's prepare reads it (staffing had
        // seen the agent verified); the reason is the row's own.
        let own = base["agents"]["pi"].clone();
        let not_run = |entry: &mut Value| {
            let set = entry["suite"]["fixture_set_sha256"].clone();
            entry["suite"] = json!({"status": "NOT_RUN", "fixture_set_sha256": set});
        };
        let core = |status: &'static str| {
            let mut first = true;
            varied(&base, "pi", |entry| {
                entry["suite"]["status"] = json!(status);
                for case in entry["suite"]["cases"].as_array_mut().into_iter().flatten() {
                    let public = case["case"].as_str().is_some_and(|c| {
                        c.starts_with("public_stream/") || c.starts_with("supplemental/")
                    });
                    if !public && std::mem::take(&mut first) {
                        case["case"] = json!("the_rows_core_case");
                        case["status"] = json!(status);
                    }
                }
            })
        };
        // Nothing of the bare version's record but its version line is the probed agent's.
        let bare = varied(&base, "pi", |e| {
            for key in ["launcher_sha256", "implementation_sha256", "help_sha256"] {
                e[key] = json!(ZEROS);
            }
            e["launcher_path"] = json!("/elsewhere/pi");
            e["implementation_path"] = json!("/elsewhere/pi");
            assert_eq!(e["cli_version"], own["cli_version"]);
        });
        let other_hash = varied(&base, "pi", |e| e["implementation_sha256"] = json!(ZEROS));
        let identity = |on: &Value| {
            format!(
                "the manifest's identity is {}, the probe found {}",
                printed(&on["agents"]["pi"]),
                printed(&own)
            )
        };
        let (bare_says, hash_says) = (identity(&bare), identity(&other_hash));
        let undecided = format!(
            "the compat suite ran at {} and could not decide (cases: the_rows_core_case, live)",
            own["suite"]["run_at"].as_str().ok_or("no run_at")?
        );
        let rows: Vec<CoreRow> = vec![
            ("NO-MANIFEST", "qa", "pi", None, "pending", "there is no compat manifest".to_owned()),
            (
                "PROBED-ONLY",
                "qa",
                "pi",
                Some(varied(&base, "pi", not_run)),
                "pending",
                "the compat suite has not run for this identity".to_owned(),
            ),
            ("BARE-VERSION", "qa", "pi", Some(bare), "pending", bare_says),
            ("OTHER-HASH", "qa", "pi", Some(other_hash), "pending", hash_says),
            (
                "OTHER-HELP",
                "qa",
                "pi",
                Some(varied(&base, "pi", |e| e["help_sha256"] = json!(ZEROS))),
                "pending",
                format!("the manifest's help_sha256 is \"{ZEROS}\", the probe found {}", own["help_sha256"]),
            ),
            (
                "OTHER-VERSION",
                "qa",
                "pi",
                Some(varied(&base, "pi", |e| e["cli_version"] = json!("1.4.9"))),
                "pending",
                "the manifest's cli_version is \"1.4.9\", the probe found \"1.5.0\"".to_owned(),
            ),
            (
                "OLD-SUITE",
                "qa",
                "pi",
                Some(varied(&base, "pi", |e| e["suite"]["fixture_set_sha256"] = json!(ZEROS))),
                "pending",
                format!(
                    "the manifest's suite ran under suite set \"{ZEROS}\", not this build's {}",
                    own["suite"]["fixture_set_sha256"]
                ),
            ),
            (
                // The proof of the exec transport (an entry of it has no schema) for a codex that has the App Server.
                "OTHER-TRANSPORT",
                "cx_schema",
                "codex",
                Some(varied(&base, "codex", |e| {
                    e["transport"] = json!("exec");
                    e["schema_sha256"] = Value::Null;
                })),
                "pending",
                format!(
                    "the manifest's schema_sha256 is None, the probe found Some({})",
                    base["agents"]["codex"]["schema_sha256"]
                ),
            ),
            (
                "CORE-FAILED",
                "qa",
                "pi",
                Some(core("FAIL")),
                "failed",
                "the compat suite failed (cases: the_rows_core_case)".to_owned(),
            ),
            ("CORE-UNDECIDED", "qa", "pi", Some(core("NOT_RUN")), "undecided", undecided),
        ];
        for (task, role, agent, manifest, verdict, why) in rows {
            let attempt = format!("{task}/attempt-1");
            if let Ok(mut steps) = steps.lock() {
                steps.insert(attempt.clone(), Turned::Manifest(manifest));
            }
            ready(&project, &run, &[(task, role)])?;
            let over = over(&project, &attempt, "FAILED/COMPAT_UNVERIFIED").await;
            hold_manifest(&project, &registry, Some(&base))?;
            over?;
            let version = if agent == "pi" { "pi 1.5.0" } else { "codex codex-cli 0.166.0" };
            let want = format!("{version} is not verified: {}", json!({verdict: why}));
            record.push(refused(&world, agent, &attempt, &want)?);
        }
        assert_eq!(*failed.lock().map_err(|e| e.to_string())?, Vec::<String>::new());
        // G8: the core verdict stays Verified and only the public groups differ: the agent runs to its end, its public
        // channel alone is unsupported. claude's rows and codex's App Server rows share a manifest, each its own entry.
        let message = |status: Option<&'static str>, on: &Value| {
            cases(on, "claude", |case, was| {
                if case == format!("{CLAUDE_GROUP}message") {
                    status
                } else {
                    same(was)
                }
            })
        };
        let v1 = format!("{APP_SERVER_GROUP}codex-app-server-v1/");
        assert!(group_passes(&base, "codex", &v1) && group_passes(&base, "claude", CLAUDE_GROUP));
        let two = varied(&base, "codex", |e| {
            if let Some(cases) = e["suite"]["cases"].as_array_mut() {
                cases.push(json!({"case": format!("{APP_SERVER_GROUP}codex-app-server-v2/message"), "status": "PASS"}));
            }
        });
        // Two families hit: no schema does that to this build's two predicates (they are complements), so the probe's
        // answer is the test's, both families hit and closed, and the suite's own choice makes the entry's cases of it.
        let app_server = |on: &Value, group: Vec<Value>| {
            varied(on, "codex", |e| {
                if let Some(cases) = e["suite"]["cases"].as_array_mut() {
                    cases.retain(|c| !c["case"].as_str().is_some_and(|c| c.starts_with(APP_SERVER_GROUP)));
                    cases.extend(group);
                }
            })
        };
        let both = ["codex-app-server-v1", "codex-app-server-v2"];
        let answered = hoh_agents::compat::public::SchemaFacts {
            hits: both.map(str::to_owned).to_vec(),
            closed: both
                .map(|f| (f.to_owned(), (hoh_agents::probe::Truth::Yes, String::new())))
                .into(),
            ..Default::default()
        };
        let codex_entry = base["agents"]["codex"].clone();
        let of = |value: &Value| value.as_str().unwrap_or_default().to_owned();
        let chosen = hoh_agents::compat::public::group(
            hoh_agents::compat::Transport::AppServer,
            Some(&answered),
            &of(&codex_entry["implementation_sha256"]),
            &of(&codex_entry["suite"]["fixture_set_sha256"]),
        );
        let hits = app_server(
            &base,
            chosen.iter().map(|c| json!({"case": c.case, "status": c.status})).collect(),
        );
        let other = varied(&base, "codex", |e| e["transport"] = json!("exec"));
        let on_claude = "claude 2.1.318 (Claude Code) / stream-json";
        let on_app_server = "codex codex-cli 0.166.0 / app-server";
        let not_pass = "the public group of stream-json is not PASS";
        let nobody = "（无）";
        for (manifest, claude, claude_group, codex, role, (families, group, why)) in [
            (
                // A record that itself names two families, which no choice makes.
                message(Some("FAIL"), &two),
                "PUBLIC-FAIL",
                "公开组 FAIL；FAIL: message；",
                "TWO-FAMILIES",
                "cx_two",
                (
                    "codex-app-server-v1, codex-app-server-v2",
                    "公开组 NOT_RUN；",
                    "the record names several families: {\"codex-app-server-v1\", \"codex-app-server-v2\"}",
                ),
            ),
            (
                message(Some("NOT_RUN"), &hits),
                "PUBLIC-NOT-RUN",
                "公开组 NOT_RUN；NOT_RUN: message；",
                "TWO-HITS",
                "cx_hits",
                (nobody, "公开组 NOT_RUN；", "no unique family was selected"),
            ),
            (
                message(None, &other),
                "PUBLIC-MISSING",
                "公开组 NOT_RUN；缺项: message；",
                "OTHER-PROOF",
                "cx_other",
                (
                    nobody,
                    "",
                    "the manifest's entry was recorded for transport exec, this look probed app-server",
                ),
            ),
        ] {
            hold_manifest(&project, &registry, Some(&manifest))?;
            ready(&project, &run, &[(claude, "developer"), (codex, role)])?;
            let (claude, codex) = (format!("{claude}/attempt-1"), format!("{codex}/attempt-1"));
            over(&project, &claude, "SETTLED/").await?;
            over(&project, &codex, "SETTLED/").await?;
            let entry = &base["agents"]["claude"];
            let want = diagnosis(on_claude, "claude-stream-json-v1", entry, claude_group, not_pass);
            record.push(unsupported(&project, &claude, &want)?);
            let want = diagnosis(on_app_server, families, &codex_entry, group, why);
            record.push(unsupported(&project, &codex, &want)?);
            assert_eq!(ran_on(&world, &codex), ["app-server"], "{codex}");
        }

        // G9, the supplementary branch: the same implementation's turns run on exec beside an App Server entry whose own
        // group stays PASS and is never borrowed.
        let ready_codex = registry.look(Agent::Codex)?;
        registry.exec_degraded(Agent::Codex, ready_codex.entry.identity());
        let without = |on: &Value, gone: &str| {
            let left = cases(on, "codex", |case, was| {
                (!case.starts_with(gone)).then(|| same(was)).flatten()
            });
            assert_ne!(&left, on, "{gone}");
            left
        };
        // What the suite recorded: the requests and each of the six replays once, each PASS, and no other.
        let mut required: Vec<(String, String)> = std::iter::once(REQUESTS)
            .chain(REPLAYS)
            .map(|case| (case.to_owned(), "PASS".to_owned()))
            .collect();
        required.sort();
        assert_eq!(recorded(&base, "codex", "supplemental/"), required);
        let (replay, replays) = (REPLAYS[2], "supplemental/exec/replay/");
        let own_case = format!("{EXEC_GROUP}codex-exec-v1/message");
        let supplements = "exec's public stream is not verified: its supplemental request conformance and six replays \
                           are not all PASS";
        let exec_short = "the public group of exec is not PASS";
        let lacks = |missing: &str| format!("公开组 PASS；缺项: {missing}；");
        let (no_requests, no_replay, no_replays) = (lacks(REQUESTS), lacks(replay), lacks(&REPLAYS.join(", ")));
        let no_case = "公开组 NOT_RUN；缺项: message；";
        for (manifest, task, role, short) in [
            (base.clone(), "EXEC-ALL", "cx_all", None),
            (without(&base, REQUESTS), "EXEC-NO-REQUESTS", "cx_request", Some((no_requests.as_str(), supplements))),
            (without(&base, replay), "EXEC-NO-REPLAY", "cx_replay", Some((no_replay.as_str(), supplements))),
            (without(&base, replays), "EXEC-NO-REPLAYS", "cx_replays", Some((no_replays.as_str(), supplements))),
            (without(&base, &own_case), "EXEC-NO-CASE", "cx_case", Some((no_case, exec_short))),
            (
                without(&base, EXEC_GROUP),
                "EXEC-NO-GROUP",
                "cx_group",
                Some(("公开组 NOT_RUN；", "no public case is recorded")),
            ),
        ] {
            assert!(group_passes(&manifest, "codex", &v1), "{task}");
            record.push(exec_row(&world, &registry, &run, &manifest, (task, role), short).await?);
        }

        // G9, the main branch: a codex without an App Server, its entry's own transport exec.
        install(&world, "codex", &no_app_server)?;
        registry.look(Agent::Codex)?;
        // Its suite cannot prove that no display decision is dropped (there is no schema to read, CR-054 section 4); the
        // whole PASS of its own group is SYNTHETIC in that one case.
        let own_group = format!("{EXEC_GROUP}codex-exec-v1/");
        let display = format!("{own_group}display_decision_absent");
        let main = cases(&exec_only, "codex", |case, was| {
            assert!(!case.starts_with(&own_group) || (case == display) == (was == "NOT_RUN"));
            if case == display { Some("PASS") } else { same(was) }
        });
        assert!(group_passes(&main, "codex", &own_group));
        let borrowed = varied(&without(&main, &own_case), "codex", |e| {
            let app_server = base["agents"]["codex"]["suite"]["cases"].as_array().into_iter().flatten();
            let app_server = app_server.filter(|c| c["case"].as_str().is_some_and(|c| c.starts_with(&v1)));
            if let Some(cases) = e["suite"]["cases"].as_array_mut() {
                cases.extend(app_server.cloned());
            }
        });
        let unproven = (
            "公开组 NOT_RUN；NOT_RUN: display_decision_absent；",
            "that this implementation makes no final-answer display decision exec would drop is not proven \
             (docs/adr/ADR-043.md decision 4; display_decision_absent NOT_RUN or missing)",
        );
        for (manifest, task, role, short) in [
            (exec_only.clone(), "MAIN-NOT-PROVEN", "cx_main_own", Some(unproven)),
            (main.clone(), "MAIN-ALL", "cx_main", None),
            (borrowed, "MAIN-NO-CASE", "cx_main_case", Some((no_case, exec_short))),
        ] {
            assert!(task != "MAIN-NO-CASE" || group_passes(&manifest, "codex", &v1));
            let mut row = exec_row(&world, &registry, &run, &manifest, (task, role), short).await?;
            if task == "MAIN-ALL" {
                row["synthetic_pass"] = json!(display);
            }
            record.push(row);
        }

        // G8, two other schemas, each the suite's own record of it, on the App Server: one that satisfies no family's
        // predicate, and one with a new optional member.
        for (installed, manifest, task, role, (families, group, why)) in [
            (
                &no_family,
                &unselected,
                "NO-FAMILY",
                "cx_none",
                (nobody, "公开组 NOT_RUN；", "no unique family was selected"),
            ),
            (
                &new_member,
                &member,
                "NEW-MEMBER",
                "cx_member",
                (
                    "codex-app-server-v1",
                    "公开组 NOT_RUN；NOT_RUN: schema_closed；",
                    "the public group of app-server is not PASS",
                ),
            ),
        ] {
            install(&world, "codex", installed)?;
            registry.look(Agent::Codex)?;
            hold_manifest(&project, &registry, Some(manifest))?;
            ready(&project, &run, &[(task, role)])?;
            let ran = settled(&world, task, "codex").await?;
            assert_eq!(ran_on(&world, &ran), ["app-server"]);
            let want = diagnosis(on_app_server, families, &manifest["agents"]["codex"], group, why);
            record.push(unsupported(&project, &ran, &want)?);
        }

        // G10: an attempt runs with its answer committed when its agent's file is replaced, so the next one is refused by
        // its own prepare; the running one keeps its authorization and its blocks.
        let committed = chain::public_rows(&project, "OWN-PI/attempt-1")?;
        let held = "HOLD-ANSWER/attempt-1";
        ready(&project, &run, &[("HOLD-ANSWER", "researcher")])?;
        until(
            &project,
            &format!(
                "SELECT count(*) FROM events WHERE kind='public.message' AND \
                 json_extract(payload_json,'$.attempt_id')='{held}' AND json_extract(payload_json,'$.complete')=1"
            ),
            "1",
            Duration::from_secs(30),
        )
        .await?;
        let before = chain::public_rows(&project, held)?;
        assert_eq!(agent_answer(&before).0, SAMPLE, "{before:?}");
        let file = world.bin().join("pi");
        let was = stamped(&file)?;
        std::fs::write(&look, "")?;
        if let Ok(mut steps) = steps.lock() {
            steps.insert(
                "SWAPPED/attempt-1".to_owned(),
                Turned::Replaced(staged_pi.clone(), file.clone()),
            );
        }
        ready(&project, &run, &[("SWAPPED", "qa")])?;
        over(&project, "SWAPPED/attempt-1", "FAILED/COMPAT_UNVERIFIED").await?;
        let file_shown = file.display();
        let why = format!(
            "files changed since the last look: {file_shown} and {file_shown} were {was}, are {}",
            stamped(&file)?
        );
        record.push(refused(&world, "pi", "SWAPPED/attempt-1", &format!("pi: {why}"))?);
        // Apart from that refusal: what the very prepare read was Pending for it, F's own judgement and the public
        // admission's too, which grants no channel. The running attempt's prepare had read it Verified.
        #[cfg(debug_assertions)]
        {
            use hoh_core::staffing::Compat;
            let judged = judged.lock().map_err(|e| e.to_string())?;
            let pending = Compat::Pending(why.clone());
            assert_eq!(
                judged.get("SWAPPED/attempt-1"),
                Some(&Judged {
                    compat: pending.clone(),
                    fact: Some(pending.clone()),
                    admission: pending,
                    no_channel: Some(format!("the core compat verdict is Pending ({why})")),
                })
            );
            assert_eq!(
                judged.get(held),
                Some(&Judged {
                    compat: Compat::Verified,
                    fact: Some(Compat::Verified),
                    admission: Compat::Verified,
                    no_channel: None,
                })
            );
        }
        assert_eq!(attempt_row(&project, held)?["state"], "RUNNING");
        assert_eq!(chain::public_rows(&project, held)?, before, "the running attempt's committed blocks");
        std::fs::write(world.bin().join("pi.d/release"), "")?;
        over(&project, held, "SETTLED/").await?;
        let after = chain::public_rows(&project, held)?;
        assert_eq!(after[..before.len()], before[..], "the committed blocks stay");
        assert_eq!(agent_answer(&after).0, "HOH_SAMPLE_OKHOH_AFTER_SWAP", "{after:?}");
        record.push(published(&project, held, "HOH_SAMPLE_OKHOH_AFTER_SWAP")?);
        assert_eq!(chain::public_rows(&project, "OWN-PI/attempt-1")?, committed);
        // The replacement verified on its own is a core change: the role is bound again, at the next epoch.
        let epoch = attempt_row(&project, "OWN-PI/attempt-1")?["role_epoch"].as_i64().ok_or("epoch")?;
        let mut manifest = member.clone();
        manifest["agents"]["pi"] = pi_b;
        // Its manifest is held before any look can find it: no try meets the new file with the old record.
        hold_manifest(&project, &registry, Some(&manifest))?;
        std::fs::remove_file(&look)?;
        let swapped = settled(&world, "SWAPPED", "pi").await?;
        assert_eq!(attempt_row(&project, &swapped)?["role_epoch"], json!(epoch + 1));
        record.push(published(&project, &swapped, SAMPLE)?);

        // G6: activity of the old epoch comes late, after that rebind and while an attempt of the new epoch runs: it is
        // history with its own epoch, and nothing that is current moves. The late parts are INJECTED at the writer
        // (`record_public`): a rebind needs the old attempt ended, and its drain ends with it, so no runner makes one.
        // The ended attempt alone makes them history here; that the writer compares the binding's epoch as well is
        // hoh-core's test_011_05_a_running_attempts_part_past_its_bindings_epoch_is_not_current.
        std::fs::remove_file(world.bin().join("pi.d/release"))?;
        let now = "HOLD-ANSWER-NEXT/attempt-1";
        ready(&project, &run, &[("HOLD-ANSWER-NEXT", "qa")])?;
        until(
            &project,
            &format!(
                "SELECT count(*) FROM events WHERE kind='public.message' AND \
                 json_extract(payload_json,'$.attempt_id')='{now}' AND json_extract(payload_json,'$.complete')=1"
            ),
            "1",
            Duration::from_secs(30),
        )
        .await?;
        let row = attempt_row(&project, now)?;
        assert_eq!((&row["role_epoch"], &row["state"]), (&json!(epoch + 1), &json!("RUNNING")));
        let current = chain::public_rows(&project, now)?;
        assert!(current.iter().all(|r| r["payload"]["current"] == true), "{current:?}");
        let shown = activity(&host, &run, "qa").await?;
        assert_eq!(shown["role_epoch"], json!(epoch + 1), "{shown}");
        for (n, part) in late_parts().into_iter().enumerate() {
            let old = "OWN-PI/attempt-1";
            host.store().record_public(old, epoch, part).await?;
            let rows = chain::public_rows(&project, old)?;
            assert_eq!(rows.len(), committed.len() + n + 1, "{rows:?}");
            let late = &rows[rows.len() - 1]["payload"];
            assert_eq!((&late["current"], &late["role_epoch"]), (&json!(false), &json!(epoch)), "{late}");
        }
        assert_eq!(activity(&host, &run, "qa").await?, shown, "the current activity, field by field");
        assert_eq!(chain::public_rows(&project, now)?, current);
        std::fs::write(world.bin().join("pi.d/release"), "")?;
        over(&project, now, "SETTLED/").await?;

        // G10: every change of claude's public group left the developer's session, its capabilities, its binding and
        // its epoch as they were granted.
        assert_eq!(developer_binding_and_session(&project, &run)?, binding);
        let of_the_team = |when: &str| {
            query(
                &project,
                &format!(
                    "SELECT count(*) FROM events WHERE seq {when} {granted_at} AND kind LIKE 'team.%' AND \
                     json_extract(payload_json, '$.role') = 'developer'"
                ),
            )
        };
        assert_ne!(of_the_team("<=")?, "0", "the grant itself is such an event");
        assert_eq!(of_the_team(">")?, "0");
        for attempt in ["OWN-CLAUDE", "PUBLIC-FAIL", "PUBLIC-NOT-RUN", "PUBLIC-MISSING"] {
            let row = attempt_row(&project, &format!("{attempt}/attempt-1"))?;
            assert_eq!(
                (&row["session_id"], &row["role_epoch"]),
                (&binding["session_id"], &binding["role_epoch"]),
                "{attempt}"
            );
        }
        assert_eq!(*failed.lock().map_err(|e| e.to_string())?, Vec::<String>::new());
        keep(
            "test-011-05-admission",
            &json!({"mode": "product", "source": "synthetic", "rows": record, "binding": binding}),
        )?;
        R::Ok(())
    }
    .await;
    let _ = std::fs::write(suites.path().join("release"), "");
    let _ = std::fs::write(world.bin().join("pi.d/release"), "");
    let _ = std::fs::remove_file(&look);
    host.shutdown().await;
    world.stop_fakes()?;
    outcome
}
