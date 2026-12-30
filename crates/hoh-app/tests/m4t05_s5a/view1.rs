//! T05-VIEW-1 (AC-012-01) in the real terminal: the scene of
//! `ioracle_pty_a_check_block_counts_its_bytes_and_observations`, where CI saw the selected check pushed off the screen,
//! with the answer for its neighbour held by the test's own forwarder until the check is selected. Nothing waits by time.

use super::*;
use std::io::{Read as _, Write as _};
use std::os::unix::net::{UnixListener, UnixStream};
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};

/// What the forwarder's threads share with the test.
#[derive(Default)]
struct Shared {
    state: Mutex<State>,
    changed: Condvar,
}

#[derive(Default)]
struct State {
    /// The digest that starts the id of the artifact whose answers wait.
    held: Option<String>,
    /// A request for it is waiting.
    waits: bool,
    stop: bool,
    open: Vec<UnixStream>,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn change(&self, change: impl FnOnce(&mut State)) {
        change(&mut self.lock());
        self.changed.notify_all();
    }

    /// Until `ready`, or an error after [`LOAD`].
    fn until(&self, what: &str, ready: impl Fn(&State) -> bool) -> R {
        let state = self.lock();
        let (_state, late) = self
            .changed
            .wait_timeout_while(state, LOAD, |state| !ready(state))
            .unwrap_or_else(PoisonError::into_inner);
        if late.timed_out() {
            return Err(format!("{what}: not in {LOAD:?}").into());
        }
        Ok(())
    }

    /// One connection: the request, then, once its artifact is not held, the host's answer until it closes.
    fn pass(&self, mut client: UnixStream, upstream: &Path) -> std::io::Result<()> {
        let (mut head, mut byte) = (Vec::new(), [0u8; 1]);
        while !head.ends_with(b"\r\n\r\n") {
            if client.read(&mut byte)? == 0 {
                return Ok(());
            }
            head.push(byte[0]);
        }
        let text = String::from_utf8_lossy(&head).into_owned();
        let length = text
            .to_lowercase()
            .split("\r\n")
            .find_map(|line| line.strip_prefix("content-length:")?.trim().parse().ok())
            .unwrap_or(0);
        let mut body = vec![0u8; length];
        client.read_exact(&mut body)?;
        let holds = |state: &State| {
            let held = state.held.as_deref();
            !state.stop
                && held.is_some_and(|id| text.starts_with(&format!("GET /v1/artifacts/{id}")))
        };
        let mut state = self.lock();
        while holds(&state) {
            state.waits = true;
            self.changed.notify_all();
            state = self
                .changed
                .wait(state)
                .unwrap_or_else(PoisonError::into_inner);
        }
        if state.stop {
            return Ok(());
        }
        let mut host = UnixStream::connect(upstream)?;
        state.open.push(client.try_clone()?);
        state.open.push(host.try_clone()?);
        drop(state);
        host.write_all(&head)?;
        host.write_all(&body)?;
        std::io::copy(&mut host, &mut client)?;
        client.shutdown(std::net::Shutdown::Both)
    }
}

/// The host's socket moved aside and a forwarder in its place.
struct Neighbour {
    shared: Arc<Shared>,
    socket: PathBuf,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Neighbour {
    fn start(root: &Path) -> R<Self> {
        let socket = root.join(".hoh/host.sock");
        let upstream = root.join(".hoh/host-view1.sock");
        std::fs::rename(&socket, &upstream)?;
        let listener = UnixListener::bind(&socket)?;
        let shared = Arc::<Shared>::default();
        let all = shared.clone();
        let thread = std::thread::spawn(move || {
            let mut threads = Vec::new();
            for client in listener.incoming() {
                if all.lock().stop {
                    break;
                }
                let Ok(client) = client else { continue };
                let (all, upstream) = (all.clone(), upstream.clone());
                threads.push(std::thread::spawn(move || {
                    let _ = all.pass(client, &upstream);
                }));
            }
            for thread in threads {
                let _ = thread.join();
            }
        });
        Ok(Self {
            shared,
            socket,
            thread: Some(thread),
        })
    }
}

impl Drop for Neighbour {
    fn drop(&mut self) {
        self.shared.change(|state| {
            state.stop = true;
            for stream in state.open.drain(..) {
                let _ = stream.shutdown(std::net::Shutdown::Both);
            }
        });
        // The forwarder looks at `stop` when a connection comes.
        let _ = UnixStream::connect(&self.socket);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// The evidence of a check the product ran, with 25 result lines of which three fail.
fn check_of_25(fixture: &Fixture) -> R<String> {
    let script = "echo 'iora out'; echo 'iora err 2' >&2; i=1; while [ $i -le 25 ]; do s=PASS; \
         case $i in 8|16|24) s=FAIL;; esac; printf '{\"schema_version\":\"1.0\",\"test_id\":\"TEST-901-%02d\",\
         \"name\":\"iora\",\"status\":\"%s\"}\\n' $i $s; i=$((i + 1)); done > \"$HOH_EVIDENCE_DIR/test-results.jsonl\"; \
         exit 1";
    let path = fixture.root().join("tests/check-plan.json");
    let mut plan: Value = serde_json::from_slice(&std::fs::read(&path)?)?;
    plan["checks"]["iora"] = f13::check(script);
    std::fs::write(&path, format!("{}\n", serde_json::to_string_pretty(&plan)?))?;
    shared(fixture.project.commit_tree("iora"))?;
    let (host, r1) = (fixture.host()?, fixture.r1()?);
    let runtime = &fixture.runtime;
    let candidate = shared(runtime.block_on(fixture.project.freeze(host, &r1)))?;
    let check = fixture.project.check(host, &candidate, "iora", "A-rev");
    let (evidence, outcome, why) = shared(runtime.block_on(check))?;
    assert_eq!(outcome, "FAIL", "{why}");
    Ok(evidence)
}

/// The block is selected and opened, and its body is read whole.
fn open_loaded(tui: &mut Tui, id: &str) -> R {
    tui.select(id)?;
    let since = tui.settled()?;
    tui.key(b"\r")?;
    tui.settle(since, Some("loaded"))
}

/// The first row of the check `id` on the screen, the marked one that names it, above its expansion.
fn first_row(screen: &str, id: &str) -> Option<(usize, String)> {
    let rows: Vec<&str> = screen.lines().map(str::trim_end).collect();
    let header = format!("  展开 test {id} ");
    let header = rows.iter().position(|row| row.starts_with(&header))?;
    let evidence = id.strip_prefix("entity:test:")?;
    let title = format!(">   测试 {evidence} · iora · FAIL");
    let first = rows[..header]
        .iter()
        .rposition(|row| row.starts_with(&title))?;
    Some((first, rows[first].to_owned()))
}

/// The neighbour of the selected check gets its 2 MiB when the check is on the screen: the check's first row stays, and
/// its lines read again by Enter move nothing above them.
#[test]
fn view1_pty_a_neighbour_that_loads_late_leaves_the_selected_check() -> R {
    let fixture = Fixture::new("mouse = false\n")?;
    let evidence = check_of_25(&fixture)?;
    let (two, seq) = fixture.message("iora-2m", &"m".repeat(2 * 1_048_576))?;
    let (three, _) = fixture.message("iora-3m", &"n".repeat(3 * 1_048_576))?;
    let event = fixture.events()?.into_iter().find(|e| e.seq == seq);
    let event = event.ok_or("the neighbour's event")?;
    let artifact = event.payload["refs"][0]["sha256"]
        .as_str()
        .ok_or("the neighbour's artifact")?
        .to_owned();
    let id = format!("entity:test:{evidence}");
    let neighbour = Neighbour::start(&fixture.root())?;
    let mut tui = fixture.open("view1-late")?;
    tui.draft_and_list()?;
    open_loaded(&mut tui, &id)?;
    open_loaded(&mut tui, &two)?;
    open_loaded(&mut tui, &three)?;
    neighbour.shared.change(|state| state.held = Some(artifact));
    tui.select(&id)?;
    neighbour
        .shared
        .until("the neighbour is read again", |state| state.waits)?;
    tui.fence()?;
    let gone = tui.screen_until("the lines that left memory", |s| s.contains("已让出内存"))?;
    let (before, title) = first_row(&gone, &id).ok_or_else(|| format!("selected:\n{gone}"))?;
    let body = "m".repeat(60);
    assert!(!gone.contains(&body), "the neighbour waits:\n{gone}");
    neighbour.shared.change(|state| state.held = None);
    let grown = tui.screen_until("the neighbour's text", |s| s.contains(&body))?;
    let (held, same) = first_row(&grown, &id)
        .ok_or_else(|| format!("the selected check left the screen:\n{grown}"))?;
    assert!(held <= before && same == title, "{gone}\n{grown}");
    assert!(grown.contains("  观测 25 条已让出内存 · Enter 重新读取"));
    tui.key(b"\r")?;
    let back = tui.screen_until("the lines read again", |s| {
        s.contains("观测 TEST-901-08 FAIL")
    })?;
    assert_eq!(first_row(&back, &id), Some((held, title)), "{back}");
    no_osc_or_dcs(&tui.pty.output());
    assert_eq!(tui.detach()?, Some(0));
    drop(neighbour);
    Ok(())
}
