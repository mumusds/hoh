//! M4-T07 S4b-2 2b-1, B4 (T07S4B2-R-1350): a measured-width table that does not load ends every way into the TUI before
//! the terminal changes. One line on stderr, exit 78, not a byte on the terminal (it is the program's stdout too), the
//! same `stty`, and no event stream asked for. The failure comes from `HOH_DEBUG_TUI_WIDTH_FAIL`, which only a debug
//! build reads (`debug_hooks_guard` in the client's tui.rs holds the list).
use super::*;
use std::ffi::OsStr;

const SAID: &str = "hoh：终端字符列数表加载失败\n";
const EVENTS: &str = "GET /v1/events";

/// `hoh args…` on `pty` with its stderr in a file of its own.
struct Entry {
    child: Hoh,
    stderr: std::path::PathBuf,
    transport: std::path::PathBuf,
}

fn enter(world: &world::World, pty: &Pty, label: &str, args: &[&str], fail: bool) -> R<Entry> {
    let stderr = world.root().join(format!("{label}.stderr"));
    let transport = world.root().join(format!("{label}.transport"));
    let mut words = vec![
        "-c",
        "exec \"$0\" \"$@\" 2>\"$HOH_TEST_STDERR\"",
        world::HOH,
    ];
    words.extend(args);
    let mut env: Vec<(&str, &OsStr)> = vec![
        ("HOH_TEST_STDERR", stderr.as_os_str()),
        ("HOH_DEBUG_TUI_TRANSPORT", transport.as_os_str()),
    ];
    if fail {
        env.push(("HOH_DEBUG_TUI_WIDTH_FAIL", OsStr::new("1")));
    }
    let child = world.spawn_pty_with(pty, OsStr::new("/bin/sh"), &words, true, &env)?;
    Ok(Entry {
        child,
        stderr,
        transport,
    })
}

fn read(path: &Path) -> R<String> {
    match std::fs::read_to_string(path) {
        Ok(text) => Ok(text),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        Err(e) => Err(e.into()),
    }
}

#[test]
fn t07s4b2b_a_width_table_that_does_not_load_ends_every_entry_before_the_terminal_changes() -> R {
    use serde_json::json;
    let world = world::World::named("t07s4b2b-load")?;
    world.configure(&[], "")?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    let host = runtime.block_on(world.start_plain_host(None))?;
    let outcome = (|| -> R {
        let mut runs = Vec::new();
        for goal in ["older", "newer"] {
            let body = json!({"schema_version":"1.0","command_id":goal,"idempotency_key":goal,
                "expected_revision":0,"kind":"StartRun","run_id":null,
                "payload":{"goal":goal,"mode":"BUILD","interactive":true}});
            let (status, accepted) =
                runtime.block_on(world::exchange(&host, "POST", "/v1/commands", Some(&body)))?;
            assert_eq!(status, 202, "{accepted}");
            let run = accepted["run_id"].as_str().ok_or("run_id")?.to_owned();
            world.staff(&run)?;
            runs.push(run);
        }
        let (rows, cols) = (24u16, 120u16);
        // Each entry, and what its screen shows when the table loads (the control: the entry really is that one).
        let entries: [(&str, Vec<&str>, &str); 3] = [
            ("bare", vec![], "Enter 发送"),
            ("attach", vec!["attach", &runs[1]], &runs[1]),
            ("picker", vec!["attach"], "选择 Run · Enter 附着"),
        ];
        for (label, args, shown) in &entries {
            let pty = Pty::new(rows, cols)?;
            let before = pty.stty()?;
            let mut entry = enter(&world, &pty, label, args, true)?;
            let status = exit_within(&mut entry.child, WAIT);
            pty.drained(WAIT)?;
            let drawn = pty.output();
            assert!(
                drawn.is_empty(),
                "{label}: the terminal got {} bytes: {:?}",
                drawn.len(),
                String::from_utf8_lossy(&drawn[..drawn.len().min(200)])
            );
            assert_eq!(status?.code(), Some(78), "{label}");
            assert_eq!(read(&entry.stderr)?, SAID, "{label}: stderr");
            assert_eq!(pty.stty()?, before, "{label}: stty");
            let asked = read(&entry.transport)?;
            assert!(!asked.contains("/events"), "{label}: {asked}");

            let label = format!("{label}-control");
            let pty = Pty::new(rows, cols)?;
            let mut entry = enter(&world, &pty, &label, args, false)?;
            pty::screen_until(&pty, rows, cols, WAIT, |screen| screen.contains(shown))
                .map_err(|e| format!("{label}: {e}; stderr {:?}", read(&entry.stderr)))?;
            if label == "attach-control" {
                let end = std::time::Instant::now() + WAIT;
                while !read(&entry.transport)?.contains(EVENTS) {
                    assert!(std::time::Instant::now() < end, "{label}: no {EVENTS}");
                    std::thread::sleep(Duration::from_millis(20));
                }
            }
            signal(&entry.child, Signal::TERM)?;
            assert_eq!(
                exit_within(&mut entry.child, WAIT)?.code(),
                Some(143),
                "{label}"
            );
            pty.drained(WAIT)?;
            assert_eq!(pty.stty()?, before, "{label}: stty");
        }
        Ok(())
    })();
    runtime.block_on(host.shutdown());
    outcome
}
