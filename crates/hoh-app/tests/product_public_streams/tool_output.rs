//! Slice E, TEST-011-05. Product executor, writer and HTTP routes, synthetic
//! command output in a recorded 0.174.0 turn. No live agent or UI timing.
use super::*;
use futures_util::FutureExt as _;
use hoh_app::host::log::StderrLog;
use hoh_core::specindex::digest;

const TASK: &str = "S2BP-TOOL5M";
const ATTEMPT: &str = "S2BP-TOOL5M/attempt-1";
const MARKER: &str = "HOH-5M-0123456789abcdef";
const PART: usize = 256 * 1024;

#[derive(Clone, Copy, PartialEq)]
enum Case {
    Recorded,
    Large,
    Failed,
    Withheld,
    Foreign,
}

// E1 Red (including Q9). E2 and E3 use the same turn and readback as E1.
#[tokio::test]
async fn test_011_05_a_large_tool_output_reaches_public_routes_byte_identical_through_product_runner()
-> R {
    run_case(Case::Large).await
}

#[tokio::test]
async fn test_011_05_a_large_tool_output_of_a_failed_command_marks_every_part() -> R {
    run_case(Case::Failed).await
}

#[tokio::test]
async fn test_011_05_a_withheld_line_is_persisted_with_its_exact_count_through_product_runner() -> R
{
    run_case(Case::Withheld).await
}

// E4 Guard. The driver's routing decision must precede publication.
#[tokio::test]
async fn test_011_05_a_refused_reread_keeps_todays_outcome_through_product_runner() -> R {
    run_case(Case::Foreign).await
}

// Replay the original read-file success case without replacing line 27.
#[tokio::test]
async fn test_011_05_a_recorded_turn_without_rereads_has_no_reread_debug_line() -> R {
    run_case(Case::Recorded).await
}

struct Turn {
    frames: String,
    id: String,
    clean: String,
}

fn turn(case: Case) -> R<Turn> {
    use std::fmt::Write as _;
    let recording = std::fs::read_to_string(format!(
        "{PROTOCOL}/codex/0.174.0/app-server-read-file-success/stdout.jsonl"
    ))?;
    let line = recording.lines().nth(26).ok_or("missing completion")?;
    let value: Value = serde_json::from_str(line)?;
    let params = &value["params"];
    let item = &params["item"];
    assert_eq!(value["method"], "item/completed");
    assert_eq!(item["type"], "commandExecution");
    let id = item["id"].as_str().ok_or("missing command id")?.to_owned();
    if case == Case::Recorded {
        return Ok(Turn {
            frames: recording,
            id,
            clean: item["aggregatedOutput"]
                .as_str()
                .ok_or("missing output")?
                .to_owned(),
        });
    }

    let mut body = String::with_capacity(5_242_920);
    let hidden = format!("{:<63}\n", format!("Authorization: Bearer {SECRET}"));
    for i in 0..81_920 {
        match i {
            0 => writeln!(body, "{MARKER:a<63}")?,
            1 => body.push_str(&hidden),
            _ => writeln!(body, "{i:063}")?,
        }
    }
    write!(body, "{MARKER:z>40}")?;
    assert_eq!(body.len(), 5_242_920);
    // An independent oracle: only the second line is redacted. The long
    // line between two full parts contributes no public bytes.
    let clean = body.replace(&hidden, "[redacted]\n");
    if case == Case::Withheld {
        body.insert_str(PART, &format!("{}\n", "w".repeat(300 * 1024)));
    }

    // Splice this one member into the original line. Serializing a Value
    // sorts object keys and loses the CR-041 prefix.
    let before = format!(r#""aggregatedOutput":{}"#, item["aggregatedOutput"]);
    assert_eq!(line.matches(&before).count(), 1);
    let mut changed = line.replace(&before, &format!(r#""aggregatedOutput":{}"#, json!(body)));
    match case {
        Case::Failed => changed = changed.replace(r#""exitCode":0"#, r#""exitCode":2"#),
        Case::Foreign => {
            changed = changed.replace(
                &format!(r#""turnId":{}"#, params["turnId"]),
                r#""turnId":"another-turn""#,
            )
        }
        _ => {}
    }
    Ok(Turn {
        frames: recording.replacen(line, &changed, 1),
        id,
        clean,
    })
}

async fn run_case(case: Case) -> R {
    // fd 2 is process-wide. Isolate the production redirect from all other
    // libtest workers and drain it before examining the log.
    const CHILD: &str = "HOH_TOOL_OUTPUT_TEST_CHILD";
    if std::env::var_os(CHILD).is_none() {
        let current = std::thread::current();
        let name = current.name().ok_or("missing libtest name")?;
        let result = Command::new(std::env::current_exe()?)
            .args(["--exact", name, "--nocapture"])
            .env(CHILD, "1")
            .output()?;
        let out = String::from_utf8(result.stdout)?;
        print!("{out}");
        assert!(
            result.status.success() && out.contains("1 passed; 0 failed"),
            "isolated product test failed: {}",
            String::from_utf8_lossy(&result.stderr)
        );
        return Ok(());
    }

    let world = world_174(&[TASK])?;
    let turn = turn(case)?;
    raw_turn_174(&world, TASK, turn.frames.as_bytes())?;
    let project = world.project();
    let path = world.dir.path().join("host.log");
    let log = StderrLog::start(&path, 1 << 20, 2)?;
    let (tx, stats) = std::sync::mpsc::channel();
    let registry = world.registry();
    let mut config = world.config_with(Default::default(), registry.clone(), None, None);
    let execution = &config.config.execution;
    let executor = hoh_app::host::product::ProductExecutor::new(
        registry,
        project.clone(),
        env!("CARGO_BIN_EXE_hoh").into(),
        (
            Duration::from_secs(execution.cancel_native_grace_seconds.into()),
            Duration::from_secs(execution.cancel_term_grace_seconds.into()),
        ),
    )
    .with_global_root(Some(world.global_root()))
    .with_reread_stats(tx);
    config.runner.as_mut().ok_or("no runner")?.executor = std::sync::Arc::new(executor);
    let host = start_when_free(config).await?;
    // The panic hook also writes to fd 2. Keep the payload across shutdown
    // so libtest sees failures from the turn and the HTTP reads.
    let result = std::panic::AssertUnwindSafe(async {
        let run = started(&host, &project, "tool-output").await?;
        ready(&project, &run, &[(TASK, &role(TASK))])?;
        until(
            &project,
            &format!("SELECT state FROM attempts WHERE attempt_id='{ATTEMPT}'"),
            "SETTLED",
            Duration::from_secs(90),
        )
        .await?;
        let ends = events(&host, &run, "public.tool_completed").await?;
        let starts = events(&host, &run, "public.tool_started").await?;
        let gaps = events(&host, &run, "public.gap").await?;
        let diagnostics = events(&host, &run, "public.diagnostic").await?;
        let mut bodies = Vec::new();
        for part in &ends {
            bodies.push(read_body(&host, part).await?);
        }
        R::Ok((ends, starts, gaps, diagnostics, bodies))
    })
    .catch_unwind()
    .await;
    host.shutdown().await;
    world.stop_fakes()?;
    log.finish()?;
    let (ends, starts, gaps, diagnostics, bodies) = result.unwrap_or_else(|payload| {
        let reason = payload
            .downcast_ref::<String>()
            .map(String::as_str)
            .or_else(|| payload.downcast_ref::<&str>().copied())
            .unwrap_or("non-string panic");
        panic!("tool output turn failed: {reason}");
    })?;
    check_raw(&world, &turn, case)?;
    assert_eq!(starts.len(), 1, "tool start");
    assert_eq!(starts[0]["stream"], "input");
    assert_eq!(
        starts[0]["native_item_id"],
        format!("item/started/{}", turn.id)
    );
    let block = starts[0]["block_id"].as_str().ok_or("tool block")?;
    let block_gaps: Vec<_> = gaps.iter().filter(|g| g["block_id"] == block).collect();
    let reduced = gaps.iter().any(|p| p["reason"] == "native_frame_reduced");
    let log = std::fs::read_to_string(path)?;
    if case == Case::Recorded {
        assert!(!reduced);
        assert_eq!(ends.len(), 1);
        assert_eq!(ends[0]["complete"], true);
        assert!(bodies[0] == turn.clean, "recorded tool output differs");
        assert_eq!(debug_lines(&log).count(), 0, "unexpected reread debug line");
        return Ok(());
    }
    if case == Case::Foreign {
        assert!(
            block_gaps
                .iter()
                .any(|p| p["reason"] == "unreviewed_native_shape")
        );
        assert!(
            diagnostics
                .iter()
                .any(|p| p["activity"] == "unreviewed_native_shape")
        );
        assert!(reduced);
        assert!(ends.iter().all(|p| p["complete"] == false));
        // First dispatch of TASK (hoh-core/src/persistence/rounds.rs:307-327,
        // ids.rs:28-31). All counters start at zero (hoh-agents/src/process.rs:1210).
        // The one foreign completion (codex/app_server.rs:1030-1032) adds one
        // refusal under not_this_turn and skips grant and timeout (process.rs:1121-1139,
        // 307-310). One start fits (public_stream.rs:239-242, process.rs:1449-1450).
        // Without a grant (process.rs:1323-1326, public_stream.rs:1125) there
        // is no job to increment jobs or peak (process.rs:1159,1198).
        let counters = debug_counters(&log)?;
        assert_eq!(
            counters,
            json!({"attempt_id":ATTEMPT,"granted":0,"refused":1,"by_reason":{"not_this_turn":1},
                "timeouts":0,"starts_refused":0,"jobs":0,"peak":0}),
            "foreign turn reread counters"
        );
        println!("DEBUG tool_reread {counters}");
        return Ok(());
    }

    let withheld = case == Case::Withheld;
    assert_eq!(ends.len(), 21, "ToolEnd body parts");
    assert!(!reduced, "accepted completion has a reduction gap");
    if withheld {
        assert_eq!(block_gaps.len(), 1);
        let gap = block_gaps[0];
        assert_eq!(gap["reason"], "native_tool_output_line_withheld");
        assert_eq!(gap["first_offset"], PART - 64 + "[redacted]\n".len());
        assert_eq!(gap["withheld_bytes"], 307_201);
        assert!(gap.get("dropped_bytes").is_none());
        assert_eq!(gap["complete"], false);
        assert_eq!(gap["part"], 2);
    } else {
        assert!(block_gaps.is_empty(), "unexpected tool gap");
    }

    let item = format!("item/completed/{}", turn.id);
    let rows: Vec<(usize, u64, String)> = serde_json::from_str(&query(
        &project,
        &format!(
            "SELECT json_group_array(json_array(part,received_offset,block_id)) FROM \
         (SELECT part,received_offset,block_id FROM public_native_parts \
         WHERE attempt_id='{ATTEMPT}' AND native_item_id='{item}' ORDER BY part)"
        ),
    )?)?;
    assert_eq!(rows.len(), 21 + usize::from(withheld));
    for (i, (k, offset, id)) in rows.iter().enumerate() {
        assert_eq!(*k, i + 1);
        assert_eq!(*offset, 26);
        assert_eq!(id, block);
    }
    let mut actual = String::new();
    for (i, (payload, body)) in ends.iter().zip(&bodies).enumerate() {
        let last = i == 20;
        assert_eq!(payload["part"], i + 1 + usize::from(withheld && i > 0));
        assert_eq!(payload["block_id"], block);
        assert_eq!(payload["native_item_id"], item);
        assert_eq!(payload["stream"], "output");
        assert_eq!(payload["received_offset"], 26);
        assert_eq!(payload["first_offset"], actual.len());
        assert_eq!(payload["complete"], last && !withheld);
        assert_eq!(
            payload["activity"] == "tool_error",
            case == Case::Failed,
            "part {}",
            i + 1
        );
        assert_eq!(payload["text"].is_string(), last, "only the tail is inline");
        assert_eq!(payload["refs"].is_array(), !last);
        assert_eq!(
            body.len(),
            match i {
                0 => PART - 64 + "[redacted]\n".len(),
                20 => 40,
                _ => PART,
            }
        );
        assert!(!body.contains(SECRET), "secret in public body");
        assert_eq!(payload["sha256"], digest(body.as_bytes()));
        actual.push_str(body);
    }
    assert_eq!(digest(actual.as_bytes()), digest(turn.clean.as_bytes()));
    assert!(actual == turn.clean, "reassembled output differs");
    let peak = check_debug(&log)?;
    let (attempt, elapsed, reported_peak) = stats.try_recv()?;
    assert_eq!(attempt, ATTEMPT);
    assert_eq!(reported_peak, peak);
    assert!(stats.try_recv().is_err());
    assert!(!elapsed.is_zero());
    println!("5 MiB reread job wall time: {} us", elapsed.as_micros());
    Ok(())
}

fn check_raw(world: &World, turn: &Turn, case: Case) -> R {
    let project = world.project();
    let dir = query(
        &project,
        &format!("SELECT raw_log_path FROM attempts WHERE attempt_id='{ATTEMPT}'"),
    )?;
    let raw = Path::new(&dir).join("app-server.stdout.jsonl");
    // There can be other turns (e.g. Commander) in this project.
    let dir = world.bin().join("codex.d");
    let mut sent = Vec::new();
    for entry in std::fs::read_dir(&dir)? {
        let entry = entry?;
        let name = entry.file_name();
        if let Some(pid) = name.to_str().and_then(|s| s.strip_prefix("marker."))
            && std::fs::read_to_string(entry.path())?
                .trim()
                .ends_with(&format!("/{ATTEMPT}"))
        {
            sent.push(dir.join(format!("log.{pid}/sent.jsonl")));
        }
    }
    assert_eq!(sent.len(), 1);
    let sent_sha = file_sha256(&sent[0])?;
    assert_eq!(file_sha256(&raw)?, sent_sha);
    let kept = hoh_core::objects::get(&project, &sent_sha)?;
    assert_eq!(digest(&kept), sent_sha);
    assert!(
        kept.split(|b| *b == b'\n').nth(26) == turn.frames.lines().nth(26).map(str::as_bytes),
        "line 27 changed on the wire"
    );
    assert_eq!(
        query(
            &project,
            &format!(
                "SELECT count(*) FROM events WHERE event_id GLOB '{ATTEMPT}/frame-reduced-[0-9]*' \
         AND kind='adapter.diagnostic' AND json_extract(payload_json,'$.reason')='known item strings truncated'"
            )
        )?,
        if case == Case::Recorded { "0" } else { "1" }
    );
    Ok(())
}

async fn events(host: &Host, run: &str, kind: &str) -> R<Vec<Value>> {
    // Force pagination. The cursor binds the first page's watermark.
    let base = format!("/v1/runs/{run}/events?kinds={kind}&limit=5");
    let mut path = base.clone();
    let mut result = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        if Instant::now() >= deadline {
            return Err("event page deadline".into());
        }
        let (status, page) = exchange(host, "GET", &path, None).await?;
        if status == 503 && page["details"]["reason"] == "index_rebuilding" {
            tokio::time::sleep(Duration::from_millis(20)).await;
            continue;
        }
        if status != 200 {
            return Err(format!("{kind}: HTTP {status}").into());
        }
        for event in page["items"].as_array().ok_or("missing items")? {
            assert_eq!(event["kind"], kind);
            if event["payload"]["attempt_id"] == ATTEMPT {
                result.push(event["payload"].clone());
            }
        }
        let Some(cursor) = page["next_cursor"].as_str() else {
            break;
        };
        let next = format!("{base}&cursor={cursor}");
        assert!(path != next, "cursor repeated");
        path = next;
    }
    Ok(result)
}

async fn read_body(host: &Host, part: &Value) -> R<String> {
    if let Some(text) = part["text"].as_str() {
        return Ok(text.to_owned());
    }
    let mut body = String::new();
    for reference in part["refs"].as_array().ok_or("missing refs")? {
        let id = reference["artifact_id"]
            .as_str()
            .ok_or("missing artifact id")?
            .replace('%', "%25")
            .replace('/', "%2F")
            .replace(':', "%3A");
        let (status, bytes) =
            exchange_text(host, "GET", &format!("/v1/artifacts/{id}"), None).await?;
        assert_eq!(status, 200);
        assert_eq!(reference["bytes"], bytes.len());
        assert_eq!(
            reference["sha256"],
            digest(bytes.as_bytes()),
            "wrong artifact bytes"
        );
        body.push_str(&bytes);
    }
    Ok(body)
}

fn debug_lines(log: &str) -> impl Iterator<Item = &str> {
    log.lines()
        .filter_map(|s| s.strip_prefix("DEBUG tool_reread "))
}

fn debug_counters(log: &str) -> R<Value> {
    let lines: Vec<_> = debug_lines(log).collect();
    assert_eq!(
        lines.len(),
        1,
        "expected one host debug line for this stdout stream"
    );
    let line = lines[0];
    assert!(line.len() <= 2048);
    Ok(serde_json::from_str(line)?)
}

fn check_debug(log: &str) -> R<usize> {
    let counters = debug_counters(log)?;
    let peak = counters["peak"].as_u64().ok_or("missing peak")?;
    // Pass 2 peak in hoh-agents/src/public_stream/reread.rs:128-131,366-368:
    // 65,536 (frame.rs:31, reread.rs:67) + 262,144 (PART, reread.rs:9,342)
    // + 4,096 × 48 (PLAN_CAP × padded Entry, reread.rs:10,27-36,343)
    // + 411,949 (floor(PART / 7) × 11 + 10, reread.rs:219-220,275) = 936,237 B.
    assert!((PART as u64..=936_237).contains(&peak));
    assert_eq!(
        counters,
        json!({"attempt_id":ATTEMPT,"granted":1,"refused":0,"by_reason":{},
        "timeouts":0,"starts_refused":0,"jobs":1,"peak":peak})
    );
    println!("DEBUG tool_reread {counters}");
    Ok(usize::try_from(peak)?)
}
