//! T10-RSS (REQ-064, AC-064-02): the host gives back what serving large answers took. Pages and body segments asked for
//! by many connections at once are built and freed on many threads. With glibc's defaults each thread has a malloc arena
//! of its own, and most of what was freed there stays resident for as long as the host lives; the host therefore runs
//! with few arenas, and a burst's threads end with it (docs/adr/ADR-016.md, 2026-12-25). The product's host, in its own
//! process, over a project of its own.

// No SQLite outside hoh-core::persistence (AC-062-05; see clippy.toml), and no unsafe code (no FFI way around it).
#![forbid(clippy::disallowed_methods)]
#![forbid(unsafe_code)]
#![cfg(debug_assertions)]

use hoh_app::host::{Host, HostConfig};
use hoh_core::kinds::ProducedEventKind;
use hoh_core::persistence::selftest::{PROBE_ARG, ProbeCommand};
use hoh_core::persistence::{ArtifactRow, Commit, Intent, NewEvent};
use serde_json::{Value, json};
use std::io::{ErrorKind, Read as _, Write as _};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

type R<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

const HOH: &str = env!("CARGO_BIN_EXE_hoh");

/// What the measured session asked of the host, in small: pages of 100 events, about 170 KB each, and segments of 256 KiB.
const EVENTS: usize = 2_000;
const TEXT: usize = 1_400;
const OBJECT: usize = 8 << 20;
const SEGMENT: usize = 256 << 10;
const CLIENTS: usize = 24;
const REQUESTS: usize = 50;
/// Beside the pages and segments, each client reads the Run list and its Run for every page, as a TUI's status bar
/// does, and these many others follow the events: each comes back after its last 200 events, again and again.
const FOLLOWERS: usize = 4;
/// The most the host's start may take, and each request.
const PATIENCE: Duration = Duration::from_secs(30);

/// The most one read takes from a connection.
const PART: usize = 64 << 10;

/// The most the traffic may leave behind, in KiB (glibc 2.43): at least 1.25 times the most it left with the host's own 4
/// arenas and its short-lived threads, at most half of the least it left with glibc's defaults.
/// - glibc's defaults: 112,020, 114,232, 115,996, 116,872 and 117,692; on the same code before, 113,852 to 120,292 in 5
///   runs and 110,816 to 117,848 in 5. Half of the least of all is 55,408.
/// - the host's own: 35,644, 36,132, 36,684, 37,004, 37,068, 37,516, 37,628, 37,696, 38,372 and 38,856, with four busy
///   processes beside it 35,792 and 35,912. The most times 1.25 is 48,570.
const LEFT_BEHIND_KIB: u64 = 53_248;

/// How many more threads than before the traffic the idle host may have: far fewer than a burst's 80 to 160, more than
/// the few blocking steps an idle host has under way.
const THREADS_LEFT: u64 = 16;

/// The reference machine has 4 CPUs (docs/cr/CR-028, §5.1). glibc makes up to 8 arenas for each and tokio one worker, so
/// what is left behind depends on their number: what this thread starts from here on runs on 4 of the CPUs it may use.
fn on_four_cpus() -> R {
    use rustix::thread::{CpuSet, sched_getaffinity, sched_setaffinity};
    let (all, mut four) = (sched_getaffinity(None)?, CpuSet::new());
    let mine = (0..CpuSet::MAX_CPU).filter(|cpu| all.is_set(*cpu));
    mine.take(4).for_each(|cpu| four.set(cpu));
    Ok(sched_setaffinity(None, &four)?)
}

/// A project with a history and one registered object; the object's artifact id.
async fn history(project: &Path) -> R<String> {
    let mut config = HostConfig::new(project);
    config.port = 0;
    config.store.wal_probe = Some(ProbeCommand {
        program: HOH.into(),
        args: vec![PROBE_ARG.into()],
        env: Vec::new(),
        answer_timeout: Duration::from_secs(10),
    });
    let host = Host::start(config).await?;
    let text = "a line of public text, as an agent writes it\n".repeat(TEXT / 45);
    for batch in (0..EVENTS).collect::<Vec<_>>().chunks(500) {
        let events = batch
            .iter()
            .map(|n| NewEvent {
                project_id: host.project_id.clone(),
                event_id: format!("history/{n}"),
                run_id: None,
                kind: ProducedEventKind::AdapterItem,
                payload: json!({"n": n, "item": {"type": "text", "text": text, "facts": [1, "two", null, {"k": n}]}}),
                intent: Intent::Progress,
            })
            .collect();
        host.store()
            .commit(Commit {
                events,
                ..Commit::default()
            })
            .await?;
    }
    let bytes = b"0123456789abcdef".repeat(OBJECT / 16);
    let sha = hoh_core::objects::put_checked(project, &bytes, 0, None)?;
    let path = hoh_core::objects::relative_path(&sha);
    let id = format!("{sha}%3A{}", path.replace('/', "%2F"));
    host.store()
        .debug_register_artifacts(vec![ArtifactRow {
            text_kind: sha.text_classification().map(Into::into),
            sha256: sha,
            path,
            bytes: bytes.len() as u64,
            mime: "text/plain".into(),
            kind: "fixture".into(),
            name: "object".into(),
        }])
        .await?;
    host.shutdown().await;
    // A Run to be read; no agent ever runs here.
    let run = "import sqlite3, sys\nc = sqlite3.connect(sys.argv[1])\n\
        c.execute(\"INSERT INTO runs(run_id,project_id,state,mode,created_at) \
        SELECT 'R',project_id,'CREATED','AUTO','2026-12-24T00:00:00Z' FROM events LIMIT 1\")\nc.commit()\n";
    let seeded = Command::new("python3")
        .args(["-c", run])
        .arg(project.join(".hoh/state.db"))
        .status()?;
    assert!(seeded.success());
    Ok(id)
}

/// The product's host of one project, stopped when this is dropped.
struct Running {
    child: Child,
    socket: std::path::PathBuf,
    token: String,
    /// The most the start may take, and each request.
    patience: Duration,
}

impl Running {
    /// `hoh __host <project>`, to be started with malloc's own defaults in its environment.
    fn product(project: &Path, home: &Path) -> Command {
        let mut host = Command::new(HOH);
        host.arg("__host")
            .arg(project)
            .env_clear()
            .env("HOME", home)
            .env("PATH", "/usr/bin:/bin")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        host
    }

    /// The host of `project` that `command` starts, once its index serves queries.
    fn start(mut command: Command, project: &Path) -> R<Running> {
        // Its own from here on: whatever fails below, the drop stops it.
        let mut host = Running {
            child: command.spawn()?,
            socket: project.join(".hoh/host.sock"),
            token: String::new(),
            patience: PATIENCE,
        };
        let end = Instant::now() + host.patience;
        host.token = loop {
            let said = std::fs::read(project.join(".hoh/host.json")).unwrap_or_default();
            if let Ok(said) = serde_json::from_slice::<Value>(&said)
                && said["pid"] == host.child.id()
            {
                break said["token"].as_str().ok_or("no token")?.to_owned();
            }
            if let Some(status) = host.child.try_wait()? {
                return Err(format!("the host ended: {status}").into());
            }
            if Instant::now() > end {
                return Err(format!("the host was not ready in {PATIENCE:?}").into());
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        while host.get("/v1/project/events?limit=1", None)?.0 != 200 {
            if Instant::now() > end {
                return Err(format!("the host's index was not ready in {PATIENCE:?}").into());
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        Ok(host)
    }

    /// One request on a connection of its own, as the TUI makes them: the status and the body's bytes.
    fn get(&self, target: &str, range: Option<(usize, usize)>) -> R<(u16, Vec<u8>)> {
        let range = range.map_or(String::new(), |(a, b)| format!("Range: bytes={a}-{b}\r\n"));
        let mut answer = self.exchange(target, &range, |_| false)?;
        let head = answer
            .windows(4)
            .position(|w| w == b"\r\n\r\n")
            .ok_or("no head")?;
        let status = std::str::from_utf8(&answer[..head])?
            .split(' ')
            .nth(1)
            .ok_or("no status")?
            .parse()?;
        Ok((status, answer.split_off(head + 4)))
    }

    /// The events after `after` as a reader of the stream takes them, up to the last there is: how many bytes.
    fn follow(&self, after: usize) -> R<usize> {
        const LAST: &[u8] = b": upto ";
        let read = self.exchange(&format!("/v1/events?after={after}"), "", |answer| {
            let tail = &answer[answer.len().saturating_sub(PART + LAST.len())..];
            tail.windows(LAST.len()).any(|w| w == LAST)
        })?;
        assert!(read.len() > 200 * TEXT, "{} bytes of events", read.len());
        Ok(read.len())
    }

    /// The host's answer to a GET of `target`, to its end or until `enough` of it is there, in `patience` at most.
    fn exchange(&self, target: &str, headers: &str, enough: impl Fn(&[u8]) -> bool) -> R<Vec<u8>> {
        let end = Instant::now() + self.patience;
        let left = || match end.saturating_duration_since(Instant::now()) {
            Duration::ZERO => Err(format!("{target}: no answer in {:?}", self.patience)),
            left => Ok(Some(left)),
        };
        // A read or write that ran into its limit is made again, and `left` ends it.
        let done = |io: std::io::Result<usize>| match io {
            Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::Interrupted) => {
                Ok(None)
            }
            other => other.map(Some),
        };
        let mut stream = UnixStream::connect(&self.socket)?;
        let request = format!(
            "GET {target} HTTP/1.1\r\nHost: hoh\r\nX-HoH-Token: {}\r\n{headers}Connection: close\r\n\r\n",
            self.token
        );
        let mut unsent = request.as_bytes();
        while !unsent.is_empty() {
            stream.set_write_timeout(left()?)?;
            if let Some(sent) = done(stream.write(unsent))? {
                unsent = &unsent[sent..];
            }
        }
        let (mut answer, mut part) = (Vec::new(), vec![0; PART]);
        loop {
            stream.set_read_timeout(left()?)?;
            let Some(read) = done(stream.read(&mut part))? else {
                continue;
            };
            answer.extend_from_slice(&part[..read]);
            if read == 0 || enough(&answer) {
                return Ok(answer);
            }
        }
    }

    /// The host's own anonymous resident memory in KiB, and its threads, while no client is there: the least of 3 s.
    fn idle(&self) -> R<(u64, u64)> {
        let (mut kib, mut threads) = (u64::MAX, u64::MAX);
        for _ in 0..15 {
            std::thread::sleep(Duration::from_millis(200));
            let status = std::fs::read_to_string(format!("/proc/{}/status", self.child.id()))?;
            let field = |name| -> R<u64> {
                let mut lines = status.lines();
                let value = lines.find_map(|l| l.strip_prefix(name)?.split_whitespace().next());
                Ok(value.ok_or(name)?.parse()?)
            };
            kib = kib.min(field("RssAnon:")?);
            threads = threads.min(field("Threads:")?);
        }
        Ok((kib, threads))
    }
}

impl Drop for Running {
    /// SIGTERM, then SIGKILL after 15 s; only this test's own child, by its handle, while it was not waited for.
    fn drop(&mut self) {
        if !matches!(self.child.try_wait(), Ok(None)) {
            return;
        }
        if let Some(pid) = i32::try_from(self.child.id())
            .ok()
            .and_then(rustix::process::Pid::from_raw)
        {
            let _ = rustix::process::kill_process(pid, rustix::process::Signal::TERM);
        }
        let end = Instant::now() + Duration::from_secs(15);
        while matches!(self.child.try_wait(), Ok(None)) {
            if Instant::now() > end {
                let _ = self.child.kill();
                let _ = self.child.wait();
                return;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

#[test]
fn test_064_02_rss_a_host_gives_back_what_large_answers_took() -> R {
    let dir = tempfile::Builder::new().prefix("hoh").tempdir()?;
    let (project, home) = (dir.path().join("p"), dir.path().join("home"));
    std::fs::create_dir(&project)?;
    std::fs::create_dir(&home)?;
    let object = tokio::runtime::Runtime::new()?.block_on(history(&project))?;
    on_four_cpus()?;
    let host = Running::start(Running::product(&project, &home), &project)?;
    let (before, few) = host.idle()?;
    let served = std::thread::scope(|scope| -> R<usize> {
        let followers = (0..FOLLOWERS).map(|_| {
            let host = &host;
            scope.spawn(move || -> R<usize> {
                let mut served = 0;
                for _ in 0..REQUESTS {
                    served += host.follow(EVENTS - 200)?;
                }
                Ok(served)
            })
        });
        let clients = (0..CLIENTS).map(|client| {
            let (host, object) = (&host, &object);
            scope.spawn(move || -> R<usize> {
                let mut served = 0;
                for n in 0..REQUESTS {
                    let at = (client * REQUESTS + n) * 37 % (EVENTS - 100) + 101;
                    let page = format!("/v1/project/events?limit=100&order=desc&before_seq={at}");
                    let (status, body) = host.get(&page, None)?;
                    assert_eq!(status, 200, "{page}");
                    assert!(body.len() > 100_000, "{page}: {} bytes", body.len());
                    let from = (client * REQUESTS + n) % (OBJECT / SEGMENT) * SEGMENT;
                    let (status, segment) = host.get(
                        &format!("/v1/artifacts/{object}"),
                        Some((from, from + SEGMENT - 1)),
                    )?;
                    assert_eq!((status, segment.len()), (206, SEGMENT));
                    served += body.len() + segment.len();
                    for route in ["/v1/runs/R", "/v1/runs?limit=100"] {
                        let (status, body) = host.get(route, None)?;
                        assert_eq!(status, 200, "{route}");
                        served += body.len();
                    }
                }
                Ok(served)
            })
        });
        let mut clients = clients.collect::<Vec<_>>();
        clients.extend(followers);
        let mut served = 0;
        for client in clients {
            served += client.join().map_err(|_| "a client panicked")??;
        }
        Ok(served)
    })?;
    let (after, threads) = host.idle()?;
    let left = after.saturating_sub(before);
    println!("RssAnon {before} -> {after} KiB, {left} KiB left by {served} bytes served");
    println!("threads {few} -> {threads}");
    assert!(
        threads <= few + THREADS_LEFT,
        "{few} threads before the answers, {threads} once the host is idle again"
    );
    assert!(
        left <= LEFT_BEHIND_KIB,
        "{served} bytes of answers left {left} KiB behind in the host, over {LEFT_BEHIND_KIB}"
    );
    Ok(())
}

/// T10RSS-R-103: a host that announces itself without a token is an error, and its process is stopped with it.
#[test]
fn t10rss_r103_a_child_is_stopped_when_its_start_fails() -> R {
    let dir = tempfile::Builder::new().prefix("hoh").tempdir()?;
    std::fs::create_dir(dir.path().join(".hoh"))?;
    let mut fake = Command::new("/bin/sh");
    fake.current_dir(dir.path()).args([
        "-c",
        "printf '{\"pid\":%d}' $$ > .hoh/new && mv .hoh/new .hoh/host.json && exec sleep 20",
    ]);
    assert!(Running::start(fake, dir.path()).is_err());
    let said: Value = serde_json::from_slice(&std::fs::read(dir.path().join(".hoh/host.json"))?)?;
    let left = Path::new("/proc").join(said["pid"].to_string());
    assert!(!left.exists(), "{} was left running", left.display());
    Ok(())
}

/// T10RSS-R-103: a host that takes a connection and never answers does not hold the request past its time.
#[test]
fn t10rss_r103_a_request_that_is_never_answered_ends() -> R {
    let dir = tempfile::Builder::new().prefix("hoh").tempdir()?;
    let socket = dir.path().join("host.sock");
    let silent = std::os::unix::net::UnixListener::bind(&socket)?;
    let host = Running {
        child: Command::new("/bin/sleep").arg("20").spawn()?,
        socket,
        token: String::new(),
        patience: Duration::from_millis(200),
    };
    let (said, answer) = std::sync::mpsc::channel();
    std::thread::scope(|scope| {
        scope.spawn(|| said.send(host.get("/healthz", None).is_err()));
        let ended = answer.recv_timeout(Duration::from_secs(10));
        // What still waits for an answer ends with the connection.
        drop(silent);
        assert_eq!(ended, Ok(true), "the request was still waiting");
    });
    Ok(())
}
