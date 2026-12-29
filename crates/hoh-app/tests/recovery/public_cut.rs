//! TEST-011-05: the host killed at the commit of a public part, before it and after it, and opened again. The host is
//! the product's (its runner, its drain and its writer), the agent a fake that sends one block, waits, and sends another.
use super::*;

/// What the fake sends: a block committed before the kill, then the one whose commit is cut (large, so that an object, a
/// segment, a native identity and an event belong to it).
const KEPT: &str = "KEPT_BEFORE_THE_CUT";

/// The cut block of `task`: each task's is its own, so that its object says which request was cut.
fn cut_body(task: &str) -> String {
    format!("{task}_AT_ITS_COMMIT 行\n").repeat(2000)
}

/// How the reconcile ends an attempt that had started and has no observed result when its host was killed
/// (docs/adr/ADR-022.md decision 17); its gap names that as the reason.
const ENDED: &str = "UNKNOWN_EFFECT";

/// Whether `body` (less than a segment) is sealed as an object of the project.
fn sealed(project: &Path, body: &str) -> R<bool> {
    use sha2::Digest as _;
    let sha256: String = sha2::Sha256::digest(body.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let object = hoh_core::objects::relative_path(&sha256);
    match std::fs::read(project.join(object)) {
        Ok(bytes) => Ok(bytes == body.as_bytes()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e.into()),
    }
}

fn agents(bin: &Path) -> R {
    use std::os::unix::fs::PermissionsExt as _;
    let help = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../tests/fixtures/protocol/claude/2.1.318/help.txt"
    );
    let d = bin.join("claude.d");
    std::fs::create_dir_all(&d)?;
    for task in ["CUT-BEFORE", "CUT-AFTER"] {
        std::fs::write(d.join(format!("cut-{task}")), cut_body(task))?;
    }
    std::fs::write(
        d.join("turn.py"),
        r#"import json,os,signal,sys,time
d,task=sys.argv[1:]
def send(f): sys.stdout.write(json.dumps(f)+'\n');sys.stdout.flush()
def text(n,body): send({'type':'assistant','uuid':n,'session_id':'cut','message':{'id':n,'content':[{'type':'text','text':body}]}})
send({'type':'system','subtype':'init','session_id':'cut','model':'fixture'})
text('kept','KEPT_BEFORE_THE_CUT')
while not os.path.exists(f'{d}/go-{task}'): time.sleep(.005)
text('cut',open(f'{d}/cut-{task}').read())
signal.pause()
"#,
    )?;
    let claude = bin.join("claude");
    std::fs::write(
        &claude,
        format!(
            "#!/bin/sh\ncase \"$1\" in --version) echo '2.1.318 (Claude Code)'; exit 0;; --help) cat '{help}'; exit 0;; \
             esac\ncase \"$HOH_ATTEMPT_ID\" in\n *CUT-BEFORE/attempt-1) t=CUT-BEFORE;; *CUT-AFTER/attempt-1) \
             t=CUT-AFTER;; '') exit 2;; *) exec sleep 60;;\nesac\nexec timeout 60 python3 '{d}/turn.py' '{d}' \"$t\"\n",
            d = d.display()
        ),
    )?;
    std::fs::set_permissions(&claude, std::fs::Permissions::from_mode(0o755))?;
    Ok(())
}

/// The public state of `attempt`: its events, its native identities and its segments, in order.
fn public(project: &Path, attempt: &str) -> R<[Vec<Value>; 3]> {
    let rows =
        |sql: &str| -> R<Vec<Value>> { Ok(serde_json::from_str(&query(&db(project), sql)?)?) };
    Ok([
        rows(&format!(
            "SELECT json_group_array(json_object('seq',seq,'kind',kind,'payload',json(payload_json))) FROM (SELECT * FROM \
             events WHERE kind LIKE 'public.%' AND json_extract(payload_json,'$.attempt_id')='{attempt}' ORDER BY seq)"
        ))?,
        rows(&format!(
            "SELECT json_group_array(json_object('item',native_item_id,'block',block_id,'seq',created_seq)) FROM (SELECT * \
             FROM public_native_parts WHERE attempt_id='{attempt}' ORDER BY created_seq)"
        ))?,
        rows(&format!(
            "SELECT json_group_array(json_object('block',block_id,'stream',stream,'at',first_offset,'artifact',artifact_id)) \
             FROM (SELECT * FROM public_segments WHERE block_id IN (SELECT block_id FROM public_native_parts WHERE \
             attempt_id='{attempt}') ORDER BY block_id,first_offset)"
        ))?,
    ])
}

fn messages(rows: &[Value]) -> Vec<&Value> {
    rows.iter()
        .filter(|r| r["kind"] == "public.message")
        .map(|r| &r["payload"])
        .collect()
}

#[test]
fn test_011_05_a_public_part_cut_at_its_commit_is_whole_or_a_gap_after_the_restart() -> R {
    let dir = tempfile::tempdir()?;
    let project = dir.path().join("project");
    let bin = dir.path().join("bin");
    std::fs::create_dir_all(project.join(".hoh"))?;
    std::fs::create_dir_all(&bin)?;
    agents(&bin)?;
    std::fs::write(
        project.join(".hoh/config.toml"),
        MODEL_TEAM.replace(
            "agent = \"pi\"\nfallback = [\"claude\"]",
            "agent = \"claude\"",
        ),
    )?;
    let (code, stderr) = serve_and_stop(&project)?;
    assert_eq!(code, 0, "{stderr}");
    let spec = "INSERT OR IGNORE INTO specs(spec_id, project_id, sha256, revision) VALUES ('s1', :p, printf('%064d', 1), 1);";
    seed(&project, spec)?;
    let path = format!("{}:/usr/bin:/bin", bin.display());
    hoh_app::compat::register(
        &project,
        hoh_agents::compat::Agent::Claude,
        std::ffi::OsStr::new(&path),
    )?;
    let limit = Duration::from_secs(60);
    let armed = |task: &str| dir.path().join(format!("armed-{task}"));
    let mut run_id = String::new();
    for (task, role, point) in [
        ("CUT-BEFORE", "developer", "Public:BeforeCommit"),
        ("CUT-AFTER", "qa", "Public:Committed"),
    ] {
        let attempt = format!("{task}/attempt-1");
        let body = cut_body(task);
        let host = start_child(
            &project,
            &[
                (CHILD_PRODUCT, bin.as_os_str()),
                (CHILD_KILL, std::ffi::OsStr::new(point)),
                (CHILD_KILL_ARMED, armed(task).as_os_str()),
            ],
        )?;
        if run_id.is_empty() {
            let info: Value =
                serde_json::from_str(&std::fs::read_to_string(project.join(".hoh/host.json"))?)?;
            let start = json!({
                "schema_version": "1.0", "command_id": "c-start", "idempotency_key": "start", "expected_revision": 0,
                "kind": "StartRun", "run_id": null,
                "payload": {"goal": "Ship the parser", "mode": "AUTO", "interactive": false},
            });
            let (status, answer) = http(&info, "POST", "/v1/commands", Some(&start.to_string()))?;
            assert_eq!(status, 202, "{answer}");
            run_id = serde_json::from_str::<Value>(&answer)?["run_id"]
                .as_str()
                .ok_or("no run_id")?
                .to_owned();
            seed(
                &project,
                &format!(
                    "UPDATE runs SET state = 'RUNNING', spec_id = 's1' WHERE run_id = '{run_id}';"
                ),
            )?;
        }
        seed(
            &project,
            &format!(
                "INSERT INTO tasks(task_id, run_id, spec_id, state, revision, role, writer, created_seq, cost_estimate) \
                 VALUES ('{task}', '{run_id}', 's1', 'READY', 1, '{role}', 0, 1, 1);"
            ),
        )?;
        assert!(
            wait_for(
                &db(&project),
                &format!(
                    "SELECT count(*) FROM events WHERE kind='public.message' AND \
                     json_extract(payload_json,'$.attempt_id')='{attempt}'"
                ),
                "1",
                limit,
            )?,
            "{task}: no block was committed: {}",
            query(
                &db(&project),
                "SELECT json_group_array(kind||' '||substr(payload_json,1,300)) FROM events"
            )?
        );
        let before = public(&project, &attempt)?;
        assert_eq!(messages(&before[0])[0]["text"], KEPT, "{before:?}");
        let committed = task == "CUT-AFTER";
        assert!(!sealed(&project, &body)?, "{task}: before the cut");
        // From here the next lone public part ends the host, at its commit.
        std::fs::write(armed(task), "")?;
        std::fs::write(bin.join(format!("claude.d/go-{task}")), "")?;
        let (status, stderr) = wait(host, limit)?;
        assert_eq!(status.signal(), Some(9), "{task}: {stderr}");
        let cut = public(&project, &attempt)?;
        // The request it ended at carried the cut block: a large body's object is sealed before its rows commit, so it is
        // there without a row when the cut came first.
        assert!(sealed(&project, &body)?, "{task}: another request was cut");
        for (part, (was, is)) in ["event", "identity", "segment"]
            .iter()
            .zip(before.iter().zip(&cut))
        {
            assert_eq!(is[..was.len()], was[..], "{task}: the committed {part}s");
            assert_eq!(
                is.len() - was.len(),
                usize::from(committed),
                "{task}: the cut part's {part}: {is:?}"
            );
        }

        // The project opened again: the reconcile ends the attempt the kill left.
        let host = start_child(
            &project,
            &[
                (CHILD_PRODUCT, bin.as_os_str()),
                (CHILD_GRACE_MS, std::ffi::OsStr::new("100")),
            ],
        )?;
        assert!(
            wait_for(
                &db(&project),
                &format!(
                    "SELECT count(*) FROM events WHERE kind='public.gap' AND \
                     json_extract(payload_json,'$.attempt_id')='{attempt}'"
                ),
                "1",
                limit,
            )?,
            "{task}: no gap after the restart: {:?}",
            public(&project, &attempt)?
        );
        let pid = rustix::process::Pid::from_raw(i32::try_from(host.0.id())?).ok_or("no pid")?;
        rustix::process::kill_process(pid, rustix::process::Signal::TERM)?;
        let (status, stderr) = wait(host, Duration::from_secs(30))?;
        assert_eq!(status.code(), Some(0), "{stderr}");
        let after = public(&project, &attempt)?;
        assert_eq!(
            after[0][..cut[0].len()],
            cut[0][..],
            "{task}: what was committed stays, once"
        );
        assert_eq!(
            after[1..],
            cut[1..],
            "{task}: no identity or segment comes or goes"
        );
        // Only the gap is new: the end of the turn is unknown, never a complete success.
        let [gap] = &after[0][cut[0].len()..] else {
            return Err(format!("{task}: not one new event: {after:?}").into());
        };
        assert_eq!(gap["kind"], "public.gap", "{gap}");
        assert_eq!(
            (
                &gap["payload"]["complete"],
                &gap["payload"]["current"],
                &gap["payload"]["role"],
                &gap["payload"]["reason"],
            ),
            (&json!(false), &json!(false), &json!(role), &json!(ENDED)),
            "{gap}"
        );
        assert_eq!(
            query(
                &db(&project),
                &format!("SELECT state FROM attempts WHERE attempt_id='{attempt}'")
            )?,
            ENDED,
            "{task}"
        );
        let said = messages(&after[0]);
        assert_eq!(said.len(), 1 + usize::from(committed), "{after:?}");
        if committed {
            // The block committed just before the kill is whole.
            assert_eq!(
                (&said[1]["complete"], &said[1]["text"]),
                (&json!(true), &Value::Null),
                "{}",
                said[1]
            );
            let mut whole = Vec::new();
            for object in said[1]["refs"].as_array().into_iter().flatten() {
                whole.extend(std::fs::read(
                    project.join(object["path"].as_str().ok_or("path")?),
                )?);
            }
            assert_eq!(String::from_utf8(whole)?, body);
        }
    }
    Ok(())
}
