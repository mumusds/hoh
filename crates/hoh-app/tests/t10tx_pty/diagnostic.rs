//! Debug-only diagnostic in an isolated real project. The host lives in
//! this test process, so its RSS charge includes the fixture and PTY reader.
//! This is deliberately separate from the release measurement.
use super::*;
use hoh_core::public_output::PublicKind;
use std::sync::atomic::{AtomicU8, Ordering};

const MIB: usize = 1024 * 1024;
const N: usize = 9600;

fn start_tick(pid: u32) -> R<u64> {
    let stat = std::fs::read(format!("/proc/{pid}/stat"))?;
    let end = stat
        .iter()
        .rposition(|&b| b == b')')
        .ok_or("missing process name")?;
    Ok(std::str::from_utf8(&stat[end + 1..])?
        .split_whitespace()
        .nth(19)
        .ok_or("missing start tick")?
        .parse()?)
}

fn rss(pid: u32, tick: u64) -> R<usize> {
    let bytes = std::fs::read(format!("/proc/{pid}/status"))?;
    let line = bytes
        .split(|&b| b == b'\n')
        .find(|l| l.starts_with(b"VmRSS:"))
        .ok_or("missing VmRSS")?;
    let kib = std::str::from_utf8(line)?
        .split_whitespace()
        .nth(1)
        .ok_or("missing RSS")?
        .parse::<usize>()?;
    assert_eq!(start_tick(pid)?, tick);
    Ok(kib * 1024)
}

fn resident(trace: &[String]) -> R<Vec<usize>> {
    let mut last = None;
    for s in trace {
        if let Some(rest) = s.strip_prefix("queue ") {
            let (q, p) = rest.split_once(" pages ").ok_or("page stats missing")?;
            let [count, bytes, max_items, _max_bytes]: [usize; 4] = serde_json::from_str(q)?;
            let pages = p
                .trim_matches(['(', ')'])
                .split(',')
                .map(|n| n.trim().parse::<usize>())
                .collect::<Result<Vec<_>, _>>()?;
            assert!(
                max_items <= 64
                    && (count <= 1 || bytes <= 256 * 1024)
                    && pages.len() == 2
                    && pages.iter().all(|&n| n <= 2),
                "{s}"
            );
        }
        if let Some(raw) = s.strip_prefix("owners ") {
            let sample: serde_json::Value = serde_json::from_str(raw)?;
            let peak: Vec<usize> = serde_json::from_value(sample["peak"].clone())?;
            let paint: [usize; 6] = serde_json::from_value(sample["paint"].clone())?;
            assert!(
                peak[0] <= 1000 && peak[1] <= 4 * MIB && peak[2] <= 8 * MIB && peak[3] <= 1000,
                "{raw}"
            );
            for i in [
                4, 6, 7, 8, 9, 15, 16, 19, 22, 23, 24, 25, 26, 27, 28, 45, 46, 50,
            ] {
                assert!(peak[i] <= 1000, "{i} in {raw}");
            }
            assert!(
                paint[0] <= 2 * paint[5] && paint[5] <= 30 && paint[3] <= 512 * 1024,
                "outside the viewport budget: {raw}"
            );
            let row: Vec<usize> = serde_json::from_value(sample["resident"].clone())?;
            assert_eq!(row.len(), peak.len());
            assert_eq!(row.len(), 66);
            assert!(
                peak[53] <= 64 && peak[55] <= 2 && peak[62] <= 60 && peak[65] <= 30,
                "{raw}"
            );
            last = Some(row);
        }
    }
    last.ok_or_else(|| "missing owners".into())
}

fn body(case: &Case<'_>, segment: bool) -> R {
    let size = if segment { 512 * 1024 } else { 16384 };
    let count = 100 * MIB / size;

    for part in 0..count {
        let mut text = "x".repeat(size);
        let tag = format!("tx-part-{part:04}-");
        text.replace_range(..tag.len(), &tag);
        if part + 1 == count {
            case.append("R", "first", 1, ProducedEventKind::PublicMessage)?;
        }
        let mut item = f13::public_part("history", PublicKind::Message, None, &text);
        item.part = part as u64;
        item.first_offset = (part * size) as u64;
        item.received_offset = item.first_offset;
        item.complete = part + 1 == count;
        case.runtime
            .block_on(case.host.store().record_public("A1", 1, item))?
            .ok_or("missing part")?;
    }
    let check = if segment {
        "json_array_length(payload_json,'$.refs')>0"
    } else {
        "length(json_extract(payload_json,'$.text'))=16384"
    };
    let n = scalar(
        case.project,
        &format!(
            "SELECT count(*) FROM events WHERE run_id='R' AND kind='public.message' AND {check}"
        ),
    )?;
    assert_eq!(n.parse::<usize>()?, count);
    assert_eq!(
        scalar(
            case.project,
            "SELECT count(DISTINCT block_id) FROM public_native_parts WHERE attempt_id='A1'"
        )?,
        "1"
    );
    Ok(())
}

fn inputs(case: &Case<'_>) -> R {
    for from in (0..1002).step_by(100) {
        let events=(from..(from+100).min(1002)).map(|i| NewEvent{
            project_id:case.project_id.clone(),run_id:Some("R".into()),event_id:format!("intake-{i}"),
            kind:ProducedEventKind::InputAccepted,intent:Intent::Progress,
            payload:json!({"input_id":format!("old-{i}"),"kind":"STEER","target_role":"developer","role_epoch":7}),
        }).collect();
        case.runtime.block_on(case.host.store().commit(Commit {
            events,
            ..Default::default()
        }))?;
    }
    Ok(())
}

/// The target was outside the first page. Only its original acceptance
/// knows the role/epoch, only this later event knows the delivery boundary.
fn reactivate(case: &Case<'_>, s: &Session) -> R<i64> {
    let delta = NewEvent {
        project_id: case.project_id.clone(),
        run_id: Some("R".into()),
        event_id: "late".into(),
        kind: ProducedEventKind::InputDelivered,
        intent: Intent::Progress,
        payload: json!({"input_id":"old-1001","boundary":"turn","attempt_id":"A1"}),
    };
    let seq = case
        .runtime
        .block_on(case.host.store().commit(Commit {
            events: vec![delta],
            ..Default::default()
        }))?
        .event_seqs[0];
    case.wait(|t| {
        t.iter().any(|l| {
            l.starts_with("GET /v1/runs/R/inputs?")
                && l.contains("input_id=old-1001")
                && l.contains(&format!("watermark={seq}"))
        })
    })?;
    pty::screen_until(&s.pty, 30, 100, WAIT, |v| {
        v.lines().any(|l| {
            l.contains("old-1001")
                && l.contains("DELIVERED")
                && l.contains("role=developer epoch=7 boundary=turn")
                && !l.contains("载入中")
        })
    })?;
    Ok(seq)
}

fn type_for(s: &mut Session, seconds: u64) -> R {
    let start = Instant::now();
    for i in 1..=500 {
        s.pty.send(b"q")?;
        std::thread::sleep(Duration::from_millis(i * seconds - 30).saturating_sub(start.elapsed()));
        s.pty.send(b"\x7f")?;
        std::thread::sleep(Duration::from_millis(i * seconds).saturating_sub(start.elapsed()));
    }
    s.pty.wait_for_queued(0, WAIT)?;
    s.pty.drained(WAIT)?;
    Ok(())
}

fn other_views(case: &Case<'_>, s: &mut Session) -> R {
    let start = case.trace()?.len();
    t010_palette(&mut s.pty, 2)?;
    pty::screen_until(&s.pty, 30, 100, WAIT, |v| {
        v.contains("选择聚焦") && v.contains("developer")
    })?;
    s.pty.send(b"\r")?;
    case.wait(|t| {
        t[start..].iter().any(|l| {
            l.starts_with("GET /v1/runs/R/timeline?")
                && l.contains("attempt_id=A1")
                && l.contains("order=desc")
        })
    })?;
    pty::screen_until(&s.pty, 30, 100, WAIT, |v| v.contains("tx-focus-mark"))?;
    type_for(s, 60)?;
    t010_palette(&mut s.pty, 0)?;
    pty::screen_until(&s.pty, 30, 100, WAIT, |v| {
        v.contains("tx-last-0") && !v.contains("聚焦 developer")
    })?;
    t010_palette(&mut s.pty, 29)?;
    case.wait(|t| {
        t[start..].iter().any(|l| {
            l.starts_with("GET /v1/timeline?")
                && l.contains("level=project")
                && l.contains("order=desc")
        })
    })?;
    pty::screen_until(&s.pty, 30, 100, WAIT, |v| {
        v.contains("Timeline Project") && !v.contains("读取中")
    })?;
    s.pty.send(b"\x1b")?;
    pty::screen_until(&s.pty, 30, 100, WAIT, |v| {
        v.contains("tx-last-0") && !v.contains("Timeline Project")
    })?;
    Ok(())
}

fn exercise(case: &Case<'_>, s: &mut Session, h: i64) -> R<Vec<usize>> {
    let initial = case.wait(|t| {
        t.iter().any(|s| s == "stable")
            && t.iter()
                .any(|l| l.starts_with("owners ") && l.contains(&format!("\"h\":{h}")))
    })?;
    stream(&initial, h);
    pty::screen_until(&s.pty, 30, 100, WAIT, |v| v.contains("tx-last-0"))?;
    let _ = resident(&initial)?;
    assert_eq!(
        initial.iter().filter(|s| s.starts_with("paged ")).count(),
        100
    );
    assert_eq!(
        initial
            .iter()
            .filter(|s| s.starts_with("GET /v1/runs/R/inputs?"))
            .count(),
        1
    );
    let delta = reactivate(case, s)?;
    assert_eq!(delta, h + 1);
    let active = Instant::now();
    for name in ["tx-middle-0", "tx-first-0"] {
        let v = seek(s, name, b"\x1b[5~")?;
        assert_eq!(v.matches(name).count(), 1);
    }
    seek(s, "tx-last-0", b"\x1b[6~")?;
    other_views(case, s)?;
    let mut seen = case
        .trace()?
        .into_iter()
        .filter_map(|s| s.strip_prefix("paged ")?.parse::<i64>().ok())
        .collect::<Vec<_>>();
    seen.sort_unstable();
    seen.dedup();
    for seq in h - 2104..=h {
        assert!(seen.binary_search(&seq).is_ok(), "unpaged {seq}");
    }
    println!(
        "workspace covered {}..={h}, focus A1, timeline Project, reactivated {delta}",
        h - 2104
    );
    // An oversized live Event occupies its own frame. The next marker must arrive.
    let large = NewEvent {
        project_id: case.project_id.clone(),
        run_id: Some("R".into()),
        event_id: "tx-oversize".into(),
        kind: ProducedEventKind::AdapterDiagnostic,
        intent: Intent::Progress,
        payload: json!({"summary":"x".repeat(300*1024)}),
    };
    case.runtime.block_on(case.host.store().commit(Commit {
        events: vec![large],
        ..Default::default()
    }))?;
    let top = case.append("R", "follow", 1, ProducedEventKind::PublicMessage)?;
    let followed = case.wait(|t| t.iter().any(|s| s == &format!("sse {top}")))?;
    for seq in [top - 1, top] {
        assert_eq!(
            followed
                .iter()
                .filter(|s| **s == format!("sse {seq}"))
                .count(),
            1
        );
    }
    // Keep the oversize Event in the new tail, alone in its E page.
    let stable = followed.iter().filter(|s| s.as_str() == "stable").count();
    let cursor = followed.len();
    // The registry's penultimate palette action is connection.reconnect.
    t010_palette(&mut s.pty, 28)?;
    let after = case.wait(|t| t.iter().filter(|s| s.as_str() == "stable").count() > stable)?;
    assert!(
        after[cursor..]
            .iter()
            .any(|s| s == &format!("GET /v1/events?run_id=R&after={top}"))
    );
    assert!(!after.iter().any(|s| s.ends_with("after=0")));
    pty::screen_until(&s.pty, 30, 100, WAIT, |v| v.contains("tx-follow-0"))?;
    assert!(after[cursor..].iter().any(|l| {
        l.strip_prefix("page 1 ")
            .and_then(|x| x.parse::<usize>().ok())
            .is_some_and(|n| n > 256 * 1024)
    }));
    type_for(s, 60)?;
    assert!(active.elapsed() >= Duration::from_secs(60));
    resident(&case.trace()?)
}

fn observed(case: &Case<'_>, h: i64, n: usize, segment: bool) -> R<Vec<usize>> {
    let mut s = case.open()?;
    let hp = std::process::id();
    let tp = s.child.0.id();
    let ht = start_tick(hp)?;
    let tt = start_tick(tp)?;
    let mode = AtomicU8::new(0);
    let (result, samples) = std::thread::scope(|scope| -> R<_> {
        let sampler = scope.spawn(|| {
            let begin = Instant::now();
            let mut samples = Vec::new();
            loop {
                let phase = mode.load(Ordering::Acquire);
                if phase == 2 {
                    break;
                }
                let h = rss(hp, ht).map_err(|e| e.to_string())?;
                let t = rss(tp, tt).map_err(|e| e.to_string())?;
                samples.push((begin.elapsed().as_millis(), phase, h, t));
                std::thread::sleep(Duration::from_millis(80));
            }
            Ok::<_, String>(samples)
        });
        let result =
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| exercise(case, &mut s, h)));
        if matches!(result, Ok(Ok(_))) {
            mode.store(1, Ordering::Release);
            std::thread::sleep(Duration::from_secs(10));
        }
        mode.store(2, Ordering::Release);
        Ok((result, sampler.join().map_err(|_| "RSS thread")??))
    })?;
    let trace = case.trace()?;
    for l in &trace {
        if l.starts_with("owners ")
            || l.starts_with("page ")
            || l.starts_with("sse ")
            || l == "stable"
        {
            println!("{l}");
        }
    }
    let exit = s.detach()?;
    assert_eq!(exit, Some(0));
    println!(
        "debug host={hp}/{ht} tui={tp}/{tt} N={n} segment={segment} H={h} samples(ms, idle, host, tui)={samples:?}"
    );
    let counts = result.unwrap_or_else(|p| std::panic::resume_unwind(p))?;
    assert!(samples.iter().any(|v| v.1 == 1));
    if n == 10 * N {
        for (ms, phase, host, tui) in samples {
            assert!(
                if phase == 0 {
                    host <= 256 * MIB && tui <= 256 * MIB
                } else {
                    host + tui <= 150 * MIB
                },
                "{ms}ms phase={phase} host={host} tui={tui}"
            );
        }
    }
    println!("N={n} segment={segment} resident={counts:?}");
    Ok(counts)
}

fn run_size(n: usize, segment: bool) -> R<Vec<usize>> {
    println!("preparing concentrated Run: n={n}, segment={segment}");
    let root = tempfile::Builder::new()
        .prefix("t10c-diagnostic-")
        .tempdir()?;
    let project = root.path().join("p");
    std::fs::create_dir_all(&project)?;
    std::fs::create_dir_all(root.path().join("home"))?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    let host = runtime.block_on(hoh_app::host::Host::start(in_process(&project)))?;
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| -> R<Vec<usize>> {
        sqlite(
            &project.join(".hoh/state.db"),
            "import sqlite3,sys; c=sqlite3.connect(sys.argv[1]); p=c.execute('SELECT project_id FROM projects').fetchone()[0]; c.executescript(sys.stdin.read().replace(':p',repr(p))); c.commit()",
            &format!(
                "{ATTACH_WORLD} UPDATE tasks SET state='LEASED' WHERE task_id='T1'; INSERT INTO runs(run_id,project_id,state,mode,revision,created_at) VALUES ('PAD',:p,'RUNNING','AUTO',1,'2026-11-07T00:00:00Z');"
            ),
        )?;
        let case = Case {
            project: &project,
            root: root.path(),
            runtime: &runtime,
            host: &host,
            project_id: scalar(&project, "SELECT project_id FROM projects")?,
        };
        // Keep the displayed seqs at the same number of digits in both cases.
        case.append("PAD", "other", 2600, ProducedEventKind::PublicMessage)?;
        runtime.block_on(
            host.store()
                .create_attempt(f13::new_attempt("A1", "T1", Some("sd"))),
        )?;
        inputs(&case)?;
        let counted =
            scalar(&project, "SELECT count(*) FROM events WHERE run_id='R'")?.parse::<usize>()?;
        case.append(
            "R",
            "padding",
            n.checked_sub(counted + 2105 + if segment { 199 } else { 6399 })
                .ok_or("unexpected count")?,
            ProducedEventKind::PublicMessage,
        )?;
        body(&case, segment)?;
        for (tag, count) in [("left", 1050), ("middle", 1), ("right", 1050)] {
            case.append("R", tag, count, ProducedEventKind::PublicMessage)?;
        }
        runtime
            .block_on(host.store().record_public(
                "A1",
                1,
                f13::public_part("focus-mark", PublicKind::Message, None, "tx-focus-mark"),
            ))?
            .ok_or("focus marker")?;
        let h = case.append("R", "last", 1, ProducedEventKind::PublicMessage)?;
        assert_eq!(
            scalar(&project, "SELECT count(*) FROM events WHERE run_id='R'")?,
            n.to_string()
        );
        let counts = observed(&case, h, n, segment)?;
        assert_eq!(scalar(&project, "SELECT count(*) FROM commands")?, "0");
        assert_eq!(scalar(&project, "SELECT count(*) FROM tasks")?, "1");
        assert_eq!(scalar(&project, "SELECT count(*) FROM attempts")?, "1");
        Ok(counts)
    }));
    runtime.block_on(host.shutdown());
    result.unwrap_or_else(|p| std::panic::resume_unwind(p))
}

/// The multi-minute debug diagnostic runs by exact name in its own slot.
/// Its time and memory observations are not release evidence.
#[test]
#[ignore = "debug long-attach diagnostic, run separately with --ignored --exact"]
fn t10tx_large_attach_debug_rss_plateaus_with_complete_history() -> R {
    let start = Instant::now();
    for segment in [false, true] {
        let base = run_size(N, segment)?;
        let larger = run_size(10 * N, segment)?;
        assert_eq!(
            base, larger,
            "resident owners at fixed working set, segment={segment}"
        );
    }
    assert!(start.elapsed() < Duration::from_secs(3000));
    Ok(())
}
