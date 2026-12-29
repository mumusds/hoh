//! AC-012-01 preparation. Read the wire independently of the scripted producer.
//!
//! Interrupting this component can leave its temporary project on disk. SIGKILL
//! to the whole test process group also kills the Python cleanup owner. The
//! delegated host and appender can then survive until the outer manager scope's
//! RuntimeMaxSec (at most one hour). A killed test supplies no cleanup proof.
use super::{R, sha256_hex};
use serde_json::Value;
use std::path::Path;
use std::process::Command;

const FIXTURES: &str = "../../scripts/product/m4measure/fixtures";
const PREFIX: &[u8] = br#"{"method":"item/completed","params":{"item":{"type":"commandExecution","#;
const OLD_VECTOR: &str = "72fb49da578c6ccb05663087b3c8fd9f8f3631778574c95fb58cdb0125af9ffa";

#[test]
fn test_012_01_parametric_block_producer_markers_and_frame_bounds() -> R {
    let tmp = tempfile::Builder::new().prefix("s5b3-tool-").tempdir()?;
    let out = tmp.path().join("wire");
    let generate = |extra: &[&str]| {
        Command::new("python3")
            .arg("-B")
            .arg(Path::new(FIXTURES).join("tool20.py"))
            .arg("--out")
            .arg(&out)
            .args(["--seed", "69A8DCE3"])
            .args(extra)
            .output()
    };
    assert_eq!(generate(&["--bytes", "20971521"])?.status.code(), Some(2));
    assert!(!out.exists());
    for args in [&[][..], &["--bytes", "104857600"], &["--bytes", "20971520"]] {
        let generated = generate(args)?;
        assert!(
            generated.status.success(),
            "Tool producer refused {args:?}: {}",
            String::from_utf8_lossy(&generated.stderr)
        );
        let wire = std::fs::read(&out)?;
        let long = args.last() == Some(&"104857600");
        if !long {
            assert_eq!(sha256_hex(&wire), OLD_VECTOR);
        }
        let mut reductions = 0;
        let mut turns = 0;
        for (i, line) in wire.split_inclusive(|b| *b == b'\n').enumerate() {
            let raw = line.strip_suffix(b"\n").ok_or("unterminated frame")?;
            let frame: Value = serde_json::from_slice(raw)?;
            if frame["method"] == "turn/completed" {
                turns += 1;
            }
            if i != 26 {
                assert!(raw.len() <= 1 << 20);
                continue;
            }
            assert!(raw.starts_with(PREFIX) && (1 << 20..=256 << 20).contains(&raw.len()));
            reductions += 1;
            let text = frame["params"]["item"]["aggregatedOutput"]
                .as_str()
                .ok_or("missing output")?;
            assert_eq!(text.len(), if long { 104_857_600 } else { 20_971_520 });
            assert_eq!(text.lines().count(), text.len() / 64);
            assert!(!text.ends_with('\n'));
            let positions = |marker: &str| {
                text.match_indices(marker)
                    .map(|(at, _)| at)
                    .collect::<Vec<_>>()
            };
            if long {
                assert_eq!(positions("M4T10-FIRST-b57c3fe8df2c9b36"), [0]);
                assert_eq!(positions("M4T10-MIDDLE-b57c3fe8df2c9b36"), [52_428_800]);
                let last = "M4T10-LAST-b57c3fe8df2c9b36";
                assert_eq!(positions(last), [104_857_600 - last.len()]);
            } else {
                assert_eq!(positions("HOH-T20-b57c3fe8df2c9b36"), [0, 20_971_496]);
            }
            let facts: Value = serde_json::from_slice(&generated.stdout)?;
            assert_eq!(facts["body_bytes"], text.len());
            assert_eq!(facts["body_sha256"], sha256_hex(text.as_bytes()));
        }
        assert_eq!((reductions, turns), (1, 1));
    }
    // Insignificant JSON whitespace grows the *ordinary* frame without growing a string.
    let bounds = Command::new("python3")
        .args([
            "-B",
            "-c",
            r#"
import sys
from pathlib import Path
sys.path.insert(0, sys.argv[1])
import tool20
out = Path(sys.argv[2])
lines = tool20.RECORDING.read_bytes().splitlines(keepends=True)
tool20.RECORDING = out.with_name("source")
for length in [1048576, 1048577]:
    lines[0] = lines[0].rstrip().ljust(length) + b'\n'
    tool20.RECORDING.write_bytes(b''.join(lines))
    try:
        tool20.produce(out, '69a8dce3', size=20971520)
    except ValueError as exc:
        if length != 1048577 or 'ordinary frame' not in str(exc):
            raise
    else:
        if length != 1048576:
            raise AssertionError('accepted a 1 MiB + 1 ordinary frame')
"#,
            FIXTURES,
        ])
        .arg(&out)
        .output()?;
    assert!(
        bounds.status.success(),
        "{}",
        String::from_utf8_lossy(&bounds.stderr)
    );
    Ok(())
}

// toolstream draft 4 §6. Hash the specified rows independently of both the
// App Server recording and the expected record (which must agree with the wire).
fn tool_digest(marker: &str) -> String {
    use sha2::{Digest as _, Sha256};
    let alphabet = "abcdefghijklmnopqrstuvwxyz".repeat(3);
    let mut hash = Sha256::new();
    hash.update(format!("{marker}{}\n", &alphabet[..39]));
    for i in 1..327_680 {
        let start = i % 26;
        hash.update(format!("{i:010} "));
        if i == 327_679 {
            hash.update(&alphabet[start..start + 29]);
            hash.update(marker);
        } else {
            hash.update(&alphabet[start..start + 52]);
            hash.update(b"\n");
        }
    }
    hash.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

// As in m4_setup.rs, the fixture CTO invokes this binary solely for spec-index.
// A clean cargo test has no prebuilt m4_measure example.
#[test]
fn test_012_01_seventh_role_and_eight_product_blocks() -> R {
    if std::env::var_os("HOH_T05_SPEC_INDEX").is_some() {
        let sources = ["docs/spec/m4.md", "docs/spec/spec.md"]
            .into_iter()
            .map(|path| {
                Ok(hoh_core::specindex::Source {
                    path: path.to_owned(),
                    bytes: std::fs::read(path)?,
                })
            })
            .collect::<R<Vec<_>>>()?;
        let index = hoh_core::specindex::generate_index(&sources)?;
        std::fs::write(hoh_core::specindex::PATH, index.bytes())?;
        return Ok(());
    }

    let out = tempfile::Builder::new().prefix("s5b3-blocks-").tempdir()?;
    let run = Command::new("python3")
        .args(["-B", "-c", r#"
from pathlib import Path
import json, shlex, sys, uuid
sys.path.insert(0, '../../scripts/product/m4measure')
import owned, private, setup, t05_setup

exe, test, out = map(Path, sys.argv[1:])
index = out / 'index'
index.write_text('#!/bin/sh\n[ "$1" = spec-index ] || exit 2\n'
                 'HOH_T05_SPEC_INDEX=1 exec ' + shlex.quote(str(test)) +
                 ' --exact t05::test_012_01_seventh_role_and_eight_product_blocks\n')
index.chmod(0o755)
registrations = []
p = private.Private(out, uuid.uuid4().hex[:16], register=registrations.append)
try:
    p.start()
    p.start_slice()
    with owned.Owned('t05-blocks') as ledger:
        # No identity readback in this component. An accidental select must
        # fail instead of being sent to the spec-index launcher.
        chain = t05_setup.Blocks(p, exe, index, helper=out / 'readback-helper', ledger=ledger, debug_decision=True)
        chain.host_duty = ledger.register('host', 't05-blocks', stop=chain.stop_host, ended=chain.host_ended)
        try:
            run = chain.build(out / 'expected')
            assert chain.runs == [chain.runs[0], run] and chain.runs[0] != run
            assert chain.snapshot(chain.runs[0])['state'] == 'CANCELLED'
            roles = {m['role']: m['agent'] for m in chain.get(f'/v1/runs/{run}/team')['items']}
            tasks = [t for t in chain.tasks(run) if t['role'] == 't05reader']
            facts = dict(run_id=run, roles=roles, readers=len(tasks),
                         read_only=len(tasks) == 1 and tasks[0]['writer'] is False,
                         candidates=[e['payload']['candidate_id'] for e in chain.matching('candidate.frozen', run)])
            replies = chain.fixture_rows('t05-result.jsonl')
            if len(replies) == 1 and len(tasks) == 1:
                reply = replies[0]
                assert reply['run_id'] == run and reply['task_id'] == tasks[0]['task_id']
                assert reply['role'] == 't05reader' and reply['status'] == 'COMPLETED'
                facts['result'] = reply['attempt_id']
                facts['states'] = [e['payload']['to'] for e in chain.matching('attempt.moved', run)
                                   if e['payload']['attempt_id'] == reply['attempt_id']]
            facts['exec_id'] = p.exec_id
            facts['seed'] = chain.record['tool_input']['seed']
            # Use the captured events, independently of the record's choice of source.
            target = run + '-target'
            events = [e for e in chain.events if e['run_id'] == run and e['seq'] <= chain.watermark]
            versions = [e for e in events if e['kind'].startswith('task.') and e['payload'].get('task_id') == target]
            latest = max(versions, key=lambda e: e['seq'])
            task = chain.records['task']
            failures = []
            if (task['seq'], task['event_id']) != (latest['seq'], latest['event_id']):
                failures.append(f"task identity {task['seq']} != {latest['seq']}")
            if not any(e['kind'] == 'handoff.delivered' and e['payload'].get('role') == 'cto'
                       and e['payload']['role_epoch'] == chain.records['handoff']['role_epoch']
                       and e['seq'] > chain.records['handoff']['seq'] for e in events):
                failures.append('watermark before CTO delivery')
            # Replay one damaged public fact at a time, leaving the originals and files untouched.
            from unittest.mock import patch
            def rejected(label, method, rows, verify, subject=chain):
                with patch.object(subject, method, rows), patch.object(subject, '_record'):
                    try:
                        verify()
                    except setup.StepFailed as exc:
                        assert exc.step == label, 'unexpected failure step'
                    else:
                        failures.append('accepted corrupt ' + label)
            def corrupt(kind, select, damage):
                original = chain.matching
                def read(name, run_id=None):
                    rows = original(name, run_id)
                    if name == kind:
                        rows = json.loads(json.dumps(rows))
                        row, = [e['payload'] for e in rows if select(e['payload'])]
                        damage(row)
                    return rows
                return read
            def recheck_tool():
                chain._tool(chain.agent / 'tool.jsonl', facts['result'])
            def reader(row):
                return row.get('attempt_id') == facts['result']
            rejected('TaskResult', 'matching', corrupt('attempt.outputs', reader,
                     lambda row: row.update(lines=[])), recheck_tool)
            rejected('reader lease', 'matching', corrupt('schedule.round', reader,
                     lambda row: row['lease'].update(kind='writer')), recheck_tool)
            tasks = chain.tasks(run)
            rejected('task.payload', 'tasks', lambda _: [dict(t, role='qa') if t['task_id'] == target else t
                                                 for t in tasks], chain._structured)
            rejected('decision.payload', 'matching', corrupt('decision.applied', lambda p: p['kind'] == 'create_tasks',
                     lambda row: row['payload']['plan']['tasks'][1].update(title='WRONG')), chain._structured)
            rejected('decision.payload', 'matching', corrupt('decision.applied', lambda p: p['kind'] == 'create_tasks',
                     lambda row: row.update(decided_at='1970-01-01T00:00:00Z')), chain._structured)
            rejected('handoff.payload', 'matching', corrupt('handoff.prepared', lambda p: p['role'] == 'cto',
                     lambda row: row.update(candidate_id='CAND-wrong', spec_revision=99)), chain._structured)
            # FLAKE-108: leave room around H in a private replay of the captured public events.
            from copy import copy, deepcopy
            replay = copy(chain)
            replay.watermark *= 2
            replay.events = [dict(e, seq=2 * e['seq']) for e in events]
            handoff, = replay.matching('handoff.prepared', run)
            handoff['payload'] = deepcopy(handoff['payload'])
            state = handoff['payload']['state']
            attempt = run + '/replay/attempt-1'
            state['unacked_message_ids'] = sorted([*state['unacked_message_ids'], attempt + '/dispatch'])
            without_pair = replay.events
            pair = [dict(run_id=run, seq=handoff['seq'] + delta, kind=kind, payload=dict(attempt_id=attempt))
                    for delta, kind in [(-1, 'supervisor.allocated'), (1, 'runner.received')]]
            replay.events = sorted(without_pair + pair, key=lambda e: e['seq'])
            with patch.object(replay, '_record'):
                try:
                    replay._structured()
                except setup.StepFailed as exc:
                    assert exc.step == 'handoff.payload', 'unexpected failure step'
                    failures.append('rejected pending dispatch at handoff.payload')
            rejected('handoff.payload', 'events', without_pair, replay._structured, replay)
            state['unacked_message_ids'] = []
            rejected('handoff.payload', 'events', replay.events, replay._structured, replay)
            assert not failures, failures
            print(json.dumps(facts))
        except setup.StepFailed as error:
            print('failed setup step', error.step, getattr(error, 'public_detail', ''), file=sys.stderr)
            raise SystemExit(1) from None
        except private.SetupError as error:
            print('setup failure', error.reason, file=sys.stderr)
            raise SystemExit(1) from None
        finally:
            errors = chain.cancel_runs()
            chain.close()
            assert not errors, 'cancellation failed'
    assert owned.all_ended(ledger.rows())
finally:
    assert not p.close()['problems'], 'private manager cleanup failed'
"#])
        .arg(env!("CARGO_BIN_EXE_hoh"))
        .arg(std::env::current_exe()?)
        .arg(out.path())
        .output()?;
    assert!(
        run.status.success(),
        "{}",
        String::from_utf8_lossy(&run.stderr)
    );
    let facts: Value = serde_json::from_slice(&run.stdout)?;
    println!("t05-blocks product+synthetic {facts}");
    let dir = out.path().join("expected");
    let kinds = [
        "message", "task", "tool", "diff", "test", "evidence", "decision", "handoff",
    ];
    let missing = kinds
        .iter()
        .filter(|kind| !dir.join(format!("{kind}.json")).is_file())
        .collect::<Vec<_>>();
    assert!(
        missing.is_empty(),
        "missing independently checked block records: {missing:?}"
    );
    let roles = facts["roles"].as_object().ok_or("team")?;
    assert_eq!(roles.len(), 7);
    assert_eq!(roles.values().filter(|a| *a == "claude").count(), 6);
    assert_eq!(roles["t05reader"], "codex");
    assert_eq!(facts["readers"], 1);
    assert_eq!(facts["read_only"], true);
    assert!(facts["result"].is_string());
    assert_eq!(
        facts["states"].as_array().ok_or("states")?.last(),
        Some(&Value::from("SETTLED"))
    );
    assert!(
        facts["states"]
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s == "RUNNING")
    );
    assert_eq!(facts["candidates"].as_array().ok_or("candidates")?.len(), 1);
    let seed = sha256_hex(facts["exec_id"].as_str().ok_or("exec_id")?.as_bytes());
    assert_eq!(facts["seed"], seed);
    let x = format!("HOH-T20-{}", &sha256_hex(seed.as_bytes())[..16]);
    let mut ids = std::collections::BTreeSet::new();
    for kind in kinds {
        let record: Value =
            serde_json::from_slice(&std::fs::read(dir.join(format!("{kind}.json")))?)?;
        let body = std::fs::read(dir.join(format!("{kind}.txt")))?;
        assert_eq!(record["kind"], kind);
        assert_eq!(record["run_id"], facts["run_id"]);
        assert_eq!(record["candidate_id"], facts["candidates"][0]);
        assert!(ids.insert(record["block_id"].as_str().ok_or("block id")?.to_owned()));
        assert!(record["seq"].as_u64().is_some_and(|n| n > 0));
        assert_eq!(record["sha256"], sha256_hex(&body));
        assert_eq!(record["bytes"], body.len());
        let marker = record["X"].as_str().ok_or("marker")?;
        assert_eq!(marker.len(), 24);
        assert_eq!(marker, x);
        if matches!(kind, "message" | "test") {
            let lines = (0..200)
                .map(|n| format!("{kind} · {n:04} public text\n"))
                .collect::<String>();
            assert!(
                body == format!("{x}\n{lines}{x}").as_bytes(),
                "{kind} bytes"
            );
        }
        let text = std::str::from_utf8(&body)?;
        let hits = text
            .match_indices(marker)
            .map(|(pos, _)| pos)
            .collect::<Vec<_>>();
        assert_eq!(hits.len(), 2, "{kind}");
        assert_eq!(record["x1"], hits[0]);
        assert_eq!(record["x2"], hits[1]);
        if matches!(kind, "message" | "test" | "tool") {
            assert_eq!(hits, [0, body.len() - marker.len()]);
        }
        // Where the two X stand in the payload that carries the kind's text, by the kind's own format (R5): the first and
        // the last thing of it. JSON and a patch have an envelope around them, so no X is at byte 0 there.
        match kind {
            "diff" => {
                let added: Vec<&str> = text
                    .lines()
                    .filter(|line| line.starts_with('+') && !line.starts_with("+++"))
                    .map(|line| &line[1..])
                    .collect();
                assert!(added.len() > 2, "{text}");
                assert_eq!(
                    (added.first(), added.last()),
                    (Some(&x.as_str()), Some(&x.as_str())),
                    "diff: the first and the last added line"
                );
            }
            "evidence" => {
                let execution: Value = serde_json::from_str(text)?;
                let command: Vec<&str> = execution["command"]
                    .as_array()
                    .ok_or("command")?
                    .iter()
                    .filter_map(Value::as_str)
                    .collect();
                assert_eq!(command[..2], ["python3", "tests/work.py"]);
                let arguments = &command[2..];
                assert!(arguments.len() > 2, "{command:?}");
                assert_eq!(
                    (arguments.first(), arguments.last()),
                    (Some(&x.as_str()), Some(&x.as_str())),
                    "evidence: the first and the last argument of the check"
                );
            }
            "decision" => {
                let decision: Value = serde_json::from_str(text)?;
                let tasks = decision["payload"]["plan"]["tasks"]
                    .as_array()
                    .ok_or("plan tasks")?;
                assert!(tasks.len() > 1, "{decision}");
                let run = facts["run_id"].as_str().ok_or("run id")?;
                let first = format!("{run}-{x}");
                assert_eq!(
                    tasks[0]["task_id"], first,
                    "decision: the plan's first Task"
                );
                assert_eq!(
                    tasks[tasks.len() - 1]["depends_on"],
                    serde_json::json!([first, format!("{run}-work")]),
                    "decision: the whole list of the plan's last Task, X first"
                );
            }
            "handoff" => {
                let handoff: Value = serde_json::from_str(text)?;
                assert_eq!(
                    (&handoff["from"]["model"], &handoff["to"]["model"]),
                    (
                        &Value::from(format!("{x}-before")),
                        &Value::from(format!("after-{x}"))
                    ),
                    "handoff: X begins the model it is from and ends the model it is to"
                );
            }
            // A Task row has no free text: its keys are sorted and the ids it depends on are the only place for X, under
            // the two names the row gives them. Both lists are compared whole, X first in each, and where each X stands.
            "task" => {
                let task: Value = serde_json::from_str(text)?;
                let run = facts["run_id"].as_str().ok_or("run id")?;
                let on = format!("{run}-{x}");
                let both = serde_json::json!([on, format!("{run}-work")]);
                for (key, hit) in ["dependencies", "depends_on"].into_iter().zip(&hits) {
                    assert_eq!(task[key], both, "task: {key}");
                    let at = text
                        .find(&format!("\"{key}\": ["))
                        .ok_or_else(|| format!("no {key}: {text}"))?;
                    let end = at + text[at..].find(&on).ok_or("the id in the list")? + on.len();
                    assert_eq!(*hit, end - x.len(), "task: where X stands in {key}");
                }
            }
            _ => assert!(matches!(kind, "message" | "test" | "tool"), "{kind}"),
        }
        if kind == "tool" {
            assert_eq!(body.len(), 20_971_520);
            assert_eq!(record["sha256"], tool_digest(&x), "Tool digest from seed");
            assert_eq!(record["attempt_id"], facts["result"]);
        }
        println!("{kind} {} {:?} {}", body.len(), hits, record["sha256"]);
    }
    Ok(())
}

#[test]
fn test_012_01_eight_kinds_product_pty_retained_bounds_and_draft() -> R {
    super::m4t05_s5b::matrix::product()
}

#[test]
fn test_012_01_t05_driver_captures_replays_and_restores_socket() -> R {
    let exe = super::m4t05_s5b::matrix::example()?;
    // A closed option: accepted once and diagnosed as a duplicate the second time.
    let duplicate = Command::new(&exe)
        .args([
            "tui",
            "--scenario",
            "t05-blocks",
            "--scenario",
            "t05-blocks",
        ])
        .output()?;
    assert_eq!(duplicate.status.code(), Some(2));
    assert_eq!(
        String::from_utf8(duplicate.stderr)?.trim(),
        "m4_measure: usage error: --scenario is given twice"
    );

    let root = tempfile::Builder::new().prefix("s5b3-driver-").tempdir()?;
    let output = Command::new("python3")
        .args(["-B", "-c"])
        .arg(format!(
            "{}{}",
            super::m4measure_bound::BOUND,
            include_str!("../m4t05_s5b/driver_chain.py")
        ))
        .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."))
        .arg(root.path())
        .arg(env!("CARGO_BIN_EXE_hoh"))
        .arg(std::env::current_exe()?)
        .arg(exe)
        .arg(if cfg!(debug_assertions) {
            "debug"
        } else {
            "release"
        })
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .spawn()?
        .wait_with_output()?;
    print!("{}", String::from_utf8_lossy(&output.stdout));
    let status = output.status;
    assert!(
        status.success(),
        "T05 driver component failed {status}\n{}",
        refusals(root.path())
    );
    // A successful driver always reports its cases. Inheriting libtest's fd 1
    // leaks those lines into the integration log and leaves this buffer empty.
    assert!(
        !output.stdout.is_empty(),
        "T05 driver diagnostics were not captured"
    );
    Ok(())
}

/// Why each case's run was refused (FLAKE-96, S5B4-DRIVER-UNDER-LOAD: the chain says only that the metamorphic check
/// found a difference): the driver's refused write-out (`driver-invalid.json`) and each half of `replay.json`, closed
/// diagnostics only (reasons; the driver's metamorphic facts: its seed, frames and differences; the proxy's differences),
/// never a capture, a journal or stderr.
fn refusals(root: &Path) -> String {
    let mut said = Vec::new();
    for case in ["timeout", "cancel", "required", "normal"] {
        let read = |name: &str| {
            std::fs::read(root.join(case).join(name))
                .ok()
                .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
                .unwrap_or(Value::Null)
        };
        let (invalid, replay) = (read("driver-invalid.json"), read("replay.json"));
        said.push(format!(
            "{case}: driver-invalid.json reasons {} diagnostics {}; replay.json driver reasons {} metamorphic {}; \
             proxy reasons {} differences {}",
            invalid["reasons"],
            invalid["diagnostics"],
            replay["driver"]["verdict"]["reasons"],
            replay["driver"]["metamorphic"],
            replay["verdict"]["reasons"],
            replay["metamorphic"]["differences"]
        ));
    }
    said.join("\n")
}

fn release_diagnostic(mode: &str) -> R {
    if cfg!(debug_assertions) {
        return Err("requires the release profile".into());
    }
    let root = tempfile::Builder::new().prefix("s5b3s3c-").tempdir()?;
    let status = Command::new("python3")
        .args(["-B", "tests/m4t05_s5b/release_chain.py"])
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .arg(root.path())
        .arg(env!("CARGO_BIN_EXE_hoh"))
        .arg(super::m4t05_s5b::matrix::example()?)
        .arg(mode)
        .stdin(std::process::Stdio::null())
        .status()?;
    assert!(status.success(), "T05 {mode} diagnostic failed {status}");
    Ok(())
}

#[test]
#[ignore = "Q12: complete release component, including 800 openings and the 20 MiB search"]
fn t05_release_record_only() -> R {
    release_diagnostic("release")
}

#[test]
#[ignore = "Q13: three release pairs of the entire T05 scenario, once in a dedicated slot"]
fn t05_b7_the_capture_is_within_its_perturbation_bounds() -> R {
    release_diagnostic("ababab")
}
