//! M4-T07 S1: the direct PTY keyboard clauses of AC-015-02. No TEST-015-02 name:
//! the mouse and four-path matrix belong to S3. Product client/host, scripted Team, not live agents.

#[allow(dead_code)]
// M4-T07 S5b: m4t07_s5h.rs alone reads blocks back; the other trees compile it without a caller
pub(crate) mod blocks;
#[allow(dead_code)]
// tui_pty runs these through direct_names; tui_matrix compiles the keyboard tree without them
pub(crate) mod click;
pub(crate) mod evidence;
pub(super) mod keybindings;
pub(crate) mod paste;
#[allow(dead_code)]
pub(crate) mod s3a;
pub(crate) mod sgr;
#[allow(dead_code)]
pub(crate) mod stream;
pub(crate) mod tmux;
pub(crate) mod transport;
// M4-T07 S4b-2 2b-1: run by tui_matrix alone, whose feature this is (tui_pty compiles the tree without it).
#[cfg(feature = "tui-acceptance")]
#[allow(dead_code)]
pub(crate) mod width;
// M4-T07 S4b-2 2b-2: the whole corpus on each path, by tui_matrix alone.
#[cfg(feature = "tui-acceptance")]
#[allow(dead_code)] // as above: tui_pty compiled with the feature runs none of it
pub(crate) mod corpus;
// M4-T07 S4b-2 2b-2 S4: tmux's own reports for the cases of `width`, by tui_matrix alone.
#[cfg(feature = "tui-acceptance")]
#[allow(dead_code)] // as above
pub(crate) mod pane_report;
// M4-T07 S4b-2 2b-2 S3: the rest of AC-015-01, same feature gate, its own module.
#[cfg(feature = "tui-acceptance")]
#[allow(dead_code)]
pub(crate) mod clauses;
#[cfg(feature = "tui-acceptance")]
#[allow(dead_code)] // as above
pub(crate) mod pictures;
#[cfg(feature = "tui-acceptance")]
#[allow(dead_code)] // as above
mod tables;

use self::evidence::{assert, assert_eq, assert_ne};
use super::pty::{self, Hoh, Pty, R};
use super::world::{self, Team, World};
use hoh_app::host::Host;
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

const WAIT: Duration = Duration::from_secs(20);
const ROWS: u16 = 30;
const COLS: u16 = 120;

fn quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', "''"))
}

/// The end of the alternate screen: what comes behind it is no longer a frame of hoh's.
const LEAVE: &[u8] = b"\x1b[?1049l";

/// A terminal of that size that got `bytes`.
fn terminal(bytes: &[u8], rows: u16, cols: u16) -> R<vt100::Parser> {
    let (rows, cols) = (rows.try_into()?, cols.try_into()?);
    let mut terminal = vt100::Parser::new(rows, cols, 0);
    terminal.process(bytes);
    Ok(terminal)
}

/// The cursor and every row of a screen as runs of cells that look alike: `[column, text, look]`, blanks of the plain
/// look left out.
fn cells(screen: &vt100::Screen) -> Value {
    let (rows, cols) = screen.size();
    let mut all = Vec::new();
    for row in 0..rows.get() {
        let mut runs: Vec<(u16, String, String)> = Vec::new();
        for col in 0..cols.get() {
            let Some(cell) = screen.cell(row, col).filter(|c| !c.is_wide_continuation()) else {
                continue;
            };
            let mut look = String::new();
            for (what, color) in [("fg", cell.fgcolor()), ("bg", cell.bgcolor())] {
                if color != vt100::Color::Default {
                    look += &format!("{what} {color:?} ");
                }
            }
            for (what, on) in [
                ("bold ", cell.bold()),
                ("italic ", cell.italic()),
                ("underline ", cell.underline()),
                ("inverse ", cell.inverse()),
            ] {
                look += if on { what } else { "" };
            }
            let text = if cell.has_contents() {
                cell.contents()
            } else {
                " "
            };
            match runs.last_mut() {
                Some((_, run, same)) if *same == look => run.push_str(text),
                _ => runs.push((col, text.to_owned(), look)),
            }
        }
        runs.retain(|(_, text, look)| !look.is_empty() || !text.trim().is_empty());
        all.push(json!(runs));
    }
    let (row, col) = screen.cursor_position();
    json!({"cursor": [row, col], "hidden": screen.hide_cursor(), "rows": all})
}

/// Owns shutdown from the moment Host::start succeeds, including setup errors and unwinding.
/// The runtime and Team outlive shutdown; World removes its isolated project last.
struct Fixture {
    host: Option<Host>,
    runtime: tokio::runtime::Runtime,
    _team: Arc<Team>,
    world: World,
    run: String,
    /// Set by [`Fixture::s3a`]: a second run in the same project, left INCOMPLETE.
    #[allow(dead_code)]
    run_b: String,
    attempt: Vec<Value>,
    commands: Vec<Value>,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        if let Some(host) = self.host.take() {
            let stopped = self.runtime.block_on(host.shutdown());
            if !stopped && !std::thread::panicking() {
                panic!("S1 host shutdown incomplete");
            }
        }
    }
}

impl Fixture {
    fn new() -> R<Self> {
        Self::with_ui("[ui]\nmouse = false\n")
    }

    fn with_ui(ui: &str) -> R<Self> {
        Self::start(ui, false)
    }

    /// TEST-016-01: Run A RUNNING, Run B INCOMPLETE, mouse off, ASCII icons.
    #[allow(dead_code)]
    fn s3a() -> R<Self> {
        Self::start("[ui]\nmouse = false\nicons = \"ascii\"\n", true)
    }

    fn start(ui: &str, second_incomplete: bool) -> R<Self> {
        transport::enforce_if_matrix();
        // Parent is TMPDIR when the shell sets it (docs/24: do not hardcode a home path).
        let dir = tempfile::Builder::new().prefix("m4t07-s3b-").tempdir()?;
        let world = World::in_directory(dir, "p")?;
        world.configure(&world::TEAM, ui)?;
        world.commit_project(&world::fixture_spec())?;
        let primary = Arc::new(std::sync::Mutex::new(None::<String>));
        let seen = primary.clone();
        let team = Team::holding(
            move |turn| {
                if turn.state != "CREATED" {
                    return Vec::new();
                }
                let mut slot = seen.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                let is_first = match slot.as_deref() {
                    None => {
                        *slot = Some(turn.run_id.clone());
                        true
                    }
                    Some(id) => id == turn.run_id,
                };
                drop(slot);
                // A2: B is started and staffed before A. The writer slot is 1, and the
                // scripted commander gets a turn only after staff, so B's CREATED turn
                // ends INCOMPLETE before A is staffed. A later turn would wait behind
                // A's developer.
                if second_incomplete && is_first {
                    return vec![world::transition("INCOMPLETE")];
                }
                let mut steps = vec![json!({"kind":"record_assumption",
                    "statement":"fixture 默认：沿用项目已批准的规格，不另作假设",
                    "basis":"assumptions.world"})];
                steps.extend(world::steps("CREATED", "SPECIFYING"));
                steps.push(json!({"kind":"create_tasks","plan":{"tasks":[{
                    "task_id":format!("{}-dev",turn.run_id),"title":"write","role":"developer",
                    "writer":true,"depends_on":[],"requirement_ids":["REQ-901"]}]}}));
                steps.push(world::transition("READY"));
                steps.push(world::transition("RUNNING"));
                steps
            },
            |_| None,
            Duration::from_secs(600),
        );
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()?;
        let host = runtime.block_on(world.team_host(team.clone(), None))?;
        evidence::secret(&host.token);
        evidence::input(format!(
            "project UI configuration {ui:?}; a scripted Team, one developer held in RUNNING"
        ));
        let mut fixture = Self {
            host: Some(host),
            runtime,
            _team: team,
            world,
            run: String::new(),
            run_b: String::new(),
            attempt: Vec::new(),
            commands: Vec::new(),
        };
        fixture.world.seed_spec()?;
        if second_incomplete {
            fixture.run_b = fixture.start_run("s3a-b-start", "S3a-B-only")?;
            // The scripted host gives the Commander a turn only after the run is staffed.
            fixture.world.staff(&fixture.run_b)?;
            fixture.world.wait(
                &format!(
                    "SELECT state FROM runs WHERE run_id={}",
                    quote(&fixture.run_b)
                ),
                "INCOMPLETE",
                WAIT,
            )?;
            fixture.run = fixture.start_run("s1-start", "S1 keyboard fixture")?;
        } else {
            let (status, body) = fixture.ask(
                "POST",
                "/v1/commands",
                Some(
                    &json!({"schema_version":"1.0","command_id":"s1-start","idempotency_key":"s1-start",
                    "expected_revision":0,"kind":"StartRun","run_id":null,
                    "payload":{"goal":"S1 keyboard fixture","mode":"BUILD","interactive":true}}),
                ),
            )?;
            assert_eq!(status, 202, "{body}");
            fixture.run = body["run_id"].as_str().ok_or("run_id")?.to_owned();
        }
        fixture.world.staff(&fixture.run)?;
        fixture.world.wait(&format!(
            "SELECT count(*) FROM attempts a JOIN tasks t ON t.task_id=a.task_id WHERE t.run_id={} AND t.role='developer' AND a.state='RUNNING'",
            quote(&fixture.run)), "1", WAIT)?;
        fixture.attempt = fixture.attempt_rows()?;
        fixture.commands = fixture.command_rows()?;
        fixture.untouched()?;
        Ok(fixture)
    }

    /// A request of the test's own to the host, not the client's.
    fn ask(&self, method: &str, path: &str, body: Option<&Value>) -> R<(u16, Value)> {
        let host = self.host.as_ref().ok_or("host")?;
        let (status, answer) = self
            .runtime
            .block_on(world::exchange(host, method, path, body))?;
        let kind = body.map_or(Value::Null, |body| body["kind"].clone());
        evidence::http(format!("{method} {path} {kind}"), status, &answer);
        Ok((status, answer))
    }

    /// Read-only rows, kept in the open case's record.
    fn rows(&self, query: &str) -> R<Vec<Value>> {
        let rows = self.world.rows(query)?;
        evidence::rows(query, &rows);
        Ok(rows)
    }

    /// StartRun for a new run. One retry on 409 uses the body's current_revision.
    fn start_run(&self, command_id: &str, goal: &str) -> R<String> {
        let mut revision = 0_i64;
        for _ in 0..2 {
            let (status, body) = self.ask(
                "POST",
                "/v1/commands",
                Some(&json!({
                    "schema_version": "1.0",
                    "command_id": command_id,
                    "idempotency_key": command_id,
                    "expected_revision": revision,
                    "kind": "StartRun",
                    "run_id": null,
                    "payload": {"goal": goal, "mode": "BUILD", "interactive": true}
                })),
            )?;
            if status == 202 {
                return Ok(body["run_id"].as_str().ok_or("run_id")?.to_owned());
            }
            if status == 409 {
                revision = body["current_revision"]
                    .as_i64()
                    .ok_or_else(|| format!("StartRun 409 without current_revision: {body}"))?;
                continue;
            }
            return Err(format!("StartRun {status}: {body}").into());
        }
        Err("StartRun still conflicting".into())
    }

    fn attempt_rows(&self) -> R<Vec<Value>> {
        self.rows(&format!(
            "SELECT a.attempt_id,a.state,a.pid,a.process_start_id,a.boot_id FROM attempts a JOIN tasks t ON t.task_id=a.task_id WHERE t.run_id={} AND t.role='developer' ORDER BY a.attempt_id",
            quote(&self.run)))
    }

    fn command_rows(&self) -> R<Vec<Value>> {
        self.rows("SELECT command_id,kind FROM commands ORDER BY rowid")
    }

    fn untouched(&self) -> R {
        assert_eq!(self.command_rows()?, self.commands, "unexpected command");
        assert_eq!(
            self.world.query(&format!(
                "SELECT state FROM runs WHERE run_id={}",
                quote(&self.run)
            ))?,
            "RUNNING"
        );
        assert_eq!(
            self.attempt_rows()?,
            self.attempt,
            "Attempt identity/state changed"
        );
        assert_eq!(self.attempt.len(), 1);
        let a = &self.attempt[0];
        assert!(
            hoh_agents::identity::find(
                a["pid"].as_i64(),
                a["boot_id"].as_str(),
                a["process_start_id"].as_str()
            )?
            .is_ok(),
            "original Attempt is not alive: {a}"
        );
        assert!(
            !hoh_agents::identity::ended(
                u32::try_from(a["pid"].as_i64().ok_or("Attempt pid")?)?,
                a["process_start_id"].as_str()
            )?,
            "original Attempt ended: {a}"
        );
        Ok(())
    }

    fn open(&self, label: &str) -> R<Client> {
        Client::open(&self.world, &self.run, label)
    }

    #[allow(dead_code)]
    fn open_s3a(&self, label: &str) -> R<Client> {
        Client::open_s3a(&self.world, &self.run, label)
    }

    fn sent(&self, text: &str, count: usize) -> R {
        self.world
            .wait(
                "SELECT count(*) FROM commands WHERE kind='SendInput'",
                &count.to_string(),
                WAIT,
            )
            .map_err(|e| format!("sent count: {e}"))?;
        let bodies = self.rows(
            "SELECT json_extract(payload_json,'$.text') AS text FROM input_queue ORDER BY rowid",
        )?;
        assert_eq!(bodies.len(), count, "one input per send");
        assert_eq!(bodies.last().ok_or("input body")?["text"], text);
        let rows = self.command_rows()?;
        assert_eq!(&rows[..self.commands.len()], &self.commands);
        assert_eq!(
            rows.len(),
            self.commands.len() + count,
            "extra control command"
        );
        assert!(
            rows[self.commands.len()..]
                .iter()
                .all(|v| v["kind"] == "SendInput")
        );
        Ok(())
    }
}

impl Client {
    pub(super) fn open(world: &World, run: &str, label: &str) -> R<Self> {
        Self::open_tapped(world, run, label, None)
    }

    /// `tap`: on a tmux path, the pane's output (hoh's own bytes, before tmux translates them) is
    /// appended there from before hoh starts (`pipe-pane -O`).
    pub(super) fn open_tapped(
        world: &World,
        run: &str,
        label: &str,
        tap: Option<&std::path::Path>,
    ) -> R<Self> {
        Self::open_in(world, run, label, tap, ROWS, COLS, &[])
    }

    /// `extra` is added to the application's environment (S3a passes NO_COLOR). Below 100 columns
    /// the top bar clips the run id, so the ready needle is its first eight characters.
    fn open_in(
        world: &World,
        run: &str,
        label: &str,
        tap: Option<&std::path::Path>,
        rows: u16,
        cols: u16,
        extra: &[(&str, &str)],
    ) -> R<Self> {
        let mut client = Self::launch_client(world, run, label, tap, rows, cols, extra)?;
        client.wait_ready(run, rows, cols)?;
        Ok(client)
    }

    /// Launch without waiting for a frame. S3's panic path exits inside the first draw, so a frame
    /// barrier after it would wait on a process that has already ended.
    pub(super) fn launch_client(
        world: &World,
        run: &str,
        label: &str,
        tap: Option<&std::path::Path>,
        rows: u16,
        cols: u16,
        extra: &[(&str, &str)],
    ) -> R<Self> {
        let pty = Pty::new(rows, cols)?;
        let baseline = pty.stty()?;
        let draft = world.root().join(format!("{label}.draft.json"));
        let bound = world.root().join(format!("{label}.commands.jsonl"));
        let keys = world.root().join(format!("{label}.keys.jsonl"));
        let trace = world.root().join(format!("{label}.posts.log"));
        let launched = transport::launch(
            world,
            &pty,
            run,
            transport::LaunchPaths {
                label,
                draft: &draft,
                bound: &bound,
                keys: &keys,
                trace: &trace,
                tap,
            },
            extra,
        )?;
        let child_start =
            hoh_agents::identity::start_id(launched.child.0.id())?.ok_or("outer start time")?;
        evidence::action(format!(
            "{label}: hoh opened in a terminal of {rows} rows, {cols} columns"
        ));
        Ok(Client {
            size: (rows, cols),
            kept: false,
            child: launched.child,
            child_start,
            app_pid: launched.app_pid,
            pty,
            baseline,
            draft,
            bound,
            keys,
            trace,
            start: launched.start,
            label: label.to_owned(),
            status_file: launched.status_file,
            supervision: launched.supervision,
            steps: Vec::new(),
            barriers: 0,
            reaped_first: false,
        })
    }

    /// The run id is on the screen and one frame barrier has completed.
    fn wait_ready(&mut self, run: &str, rows: u16, cols: u16) -> R {
        let needle = if cols >= 100 {
            format!("run {run}")
        } else {
            format!("run {}", &run[..run.len().min(8)])
        };
        self.pty.wait_for(&needle, 0, WAIT).map_err(|error| {
            let screen = pty::snapshot(&self.pty.output(), rows, cols).unwrap_or_default();
            format!("{error}\n{screen}")
        })?;
        self.fence()
    }

    #[allow(dead_code)]
    pub(super) fn open_s3a(world: &World, run: &str, label: &str) -> R<Self> {
        Self::open_in(world, run, label, None, 32, 80, &[("NO_COLOR", "1")])
    }
}

pub(super) struct Client {
    /// The terminal's rows and columns when it was opened.
    size: (u16, u16),
    /// The open case has this client's files ([`Client::keep`]).
    kept: bool,
    child: Hoh,
    child_start: String,
    app_pid: u32,
    pty: Pty,
    baseline: String,
    draft: PathBuf,
    bound: PathBuf,
    keys: PathBuf,
    trace: PathBuf,
    start: String,
    label: String,
    status_file: Option<PathBuf>,
    supervision: Option<transport::Supervision>,
    /// What [`Client::deliver`] sent and how many frame barriers began, for a barrier's timeout (FLAKE-87).
    steps: Vec<String>,
    barriers: usize,
    /// The next key ends hoh, and its queue is looked at only once the pane has reaped hoh (FLAKE-107): the pane does
    /// that at once, and then nothing is left of the process. A direct hoh is this test's own child, which stays a zombie.
    reaped_first: bool,
}

impl Drop for Client {
    fn drop(&mut self) {
        // Also of a client that did not reach its end: the case then leaves them beside its failure.
        self.keep(None);
        self.stop_owned();
        // Drop the wrapper supervision after the application and the outer child.
        drop(self.supervision.take());
    }
}

impl Client {
    /// What is left of this client, into the open case: every byte its terminal got, the last frame it drew (cells and
    /// cursor), its last draw record (draft, focus, anchor), its POSTs, bound commands and decoded keys.
    fn keep(&mut self, exit: Option<i32>) {
        if std::mem::replace(&mut self.kept, true) || !evidence::recording("") {
            return;
        }
        let out = self.pty.output();
        let drawn = out
            .windows(LEAVE.len())
            .rposition(|w| w == LEAVE)
            .unwrap_or(out.len());
        let (rows, cols) = self.size;
        let last = terminal(&out[..drawn], rows, cols).map(|t| cells(t.screen()));
        let lines = |path: &PathBuf| -> Vec<Value> {
            let text = std::fs::read_to_string(path).unwrap_or_default();
            let line = |line: &str| serde_json::from_str(line).unwrap_or_else(|_| json!(line));
            text.lines().map(line).collect()
        };
        let record = std::fs::read(&self.draft).unwrap_or_default();
        let of = json!({
            "exit": exit, "size": [rows, cols], "last_frame": last.ok(),
            "draw_record": serde_json::from_slice::<Value>(&record).ok(),
            "posts": lines(&self.trace), "bound_commands": lines(&self.bound), "keys": lines(&self.keys),
        });
        evidence::file(&format!("{}.client.json", self.label), of.to_string());
        evidence::file(&format!("{}.pty.bin", self.label), out);
    }

    /// The outer terminal's screen now, also into the open case.
    fn looked(&self, rows: u16, cols: u16) -> R<String> {
        let out = self.pty.output();
        let screen = pty::snapshot(&out, rows, cols)?;
        if evidence::recording("") {
            let (row, col) = terminal(&out, rows, cols)?.screen().cursor_position();
            let at = json!({"cursor": [row, col], "pty_bytes": out.len()});
            evidence::screen(&self.label, &screen, at);
        }
        Ok(screen)
    }

    /// Bytes to the outer terminal with no wait for what comes of them.
    fn raw(&mut self, bytes: &[u8]) -> R {
        evidence::bytes_action(&format!("{}: bytes", self.label), bytes);
        self.pty.send(bytes)
    }

    fn same_process(&self) -> R {
        // The harness's own footing, not what a case is about: not noted.
        ::std::assert_eq!(
            hoh_agents::identity::start_id(self.app_pid)?.as_deref(),
            Some(self.start.as_str()),
            "application pid {} changed",
            self.app_pid
        );
        Ok(())
    }

    /// TERM the application when its start time still matches, then the outer child we spawned.
    fn stop_owned(&mut self) {
        let _ = hoh_agents::identity::signal_if_same(
            self.app_pid,
            &self.start,
            rustix::process::Signal::TERM,
        );
        let pid = self.child.0.id();
        let same = hoh_agents::identity::start_id(pid)
            .ok()
            .flatten()
            .as_deref()
            == Some(self.child_start.as_str());
        if !same {
            return;
        }
        let end = Instant::now() + Duration::from_secs(2);
        loop {
            match self.child.0.try_wait() {
                Ok(Some(_)) => return,
                Err(_) => return,
                Ok(None) if Instant::now() >= end => {
                    let _ = hoh_agents::identity::signal_if_same(
                        pid,
                        &self.child_start,
                        rustix::process::Signal::KILL,
                    );
                    let _ = self.child.0.wait();
                    return;
                }
                Ok(None) => std::thread::sleep(Duration::from_millis(20)),
            }
        }
    }

    fn wait_for_input(&self) -> R {
        if self.supervision.is_some() {
            pty::in_pane_wait(self.app_pid, WAIT)
        } else {
            pty::in_input_wait(self.app_pid, WAIT)
        }
    }

    /// Write `bytes` to the outer terminal and wait until the application PTY has them, then has read them.
    /// The application is stopped first: tmux restarts its own direct child, so the pid is the one the pane recorded.
    fn deliver(&mut self, bytes: &[u8]) -> R {
        self.hand_over(bytes)?;
        transport::wait_app_queue_empty(self.app_pid, WAIT)
            .map_err(|e| format!("deliver drained: {e}").into())
    }

    /// [`Client::deliver`] of a key that ends hoh: it may be gone before its queue is looked at again.
    fn leave(&mut self, bytes: &[u8]) -> R {
        self.hand_over(bytes)?;
        transport::wait_app_left(self.app_pid, &self.start, WAIT)
            .map_err(|e| format!("leave: {e}").into())
    }

    /// `bytes` are in the application PTY's queue, and the application runs again.
    fn hand_over(&mut self, bytes: &[u8]) -> R {
        self.same_process()
            .map_err(|e| format!("deliver identity: {e}"))?;
        self.wait_for_input()
            .map_err(|e| format!("deliver before stop: {e}"))?;
        evidence::bytes_action(&format!("{}: keys", self.label), bytes);
        let stopped = Stopped::new(self).map_err(|e| format!("deliver stop: {e}"))?;
        self.pty
            .send(bytes)
            .map_err(|e| format!("deliver write: {e}"))?;
        let step: String = String::from_utf8_lossy(bytes).chars().take(40).collect();
        self.steps.push(format!("{step:?}"));
        // The delivery table says how many bytes arrive: wait for exactly that many (more is an
        // error), else for a non-empty queue that stays put for 30 ms (T07S3B-R-211).
        let queued = match transport::expected_len(bytes) {
            Some(n) => transport::wait_app_queued(self.app_pid, n, WAIT)
                .map(|_| n)
                .map_err(|e| format!("deliver expected {n} bytes: {e}"))?,
            None => {
                transport::wait_app_queue_settled(self.app_pid, WAIT)
                    .map_err(|e| format!("deliver settled: {e}"))?
                    .0
            }
        };
        if queued == 0 {
            return Err("nothing queued on the application PTY".into());
        }
        drop(stopped);
        if let Some(status) = self.status_file.as_ref().filter(|_| self.reaped_first) {
            let end = Instant::now() + WAIT;
            while !status.exists() {
                if Instant::now() >= end {
                    return Err("the key did not end the application".into());
                }
                std::thread::sleep(Duration::from_millis(2));
            }
        }
        Ok(())
    }

    pub(super) fn send(&mut self, bytes: &[u8]) -> R {
        self.deliver(bytes)?;
        self.fence()
    }

    /// A new resize frame after the input queue drains is the observation barrier. Unlike a
    /// quiet screen or an empty queue sampled before a write, it cannot be the previous frame.
    /// SIGWINCH goes to the application itself (signal-hook), not through the wrapper.
    fn fence(&mut self) -> R {
        self.wait_for_input()
            .map_err(|e| format!("fence before: {e}"))?;
        let before = pty::published(&self.draft);
        self.barriers += 1;
        let draft = self.draft_file();
        let output = self
            .pty
            .len_probe()
            .load(std::sync::atomic::Ordering::SeqCst);
        self.same_process()
            .map_err(|e| format!("fence identity: {e}"))?;
        if !hoh_agents::identity::signal_if_same(
            self.app_pid,
            &self.start,
            rustix::process::Signal::WINCH,
        )
        .map_err(|e| format!("fence WINCH: {e}"))?
        {
            return Err("WINCH was not delivered to the application".into());
        }
        let end = Instant::now() + WAIT;
        loop {
            let after = pty::published(&self.draft);
            if after.is_some() && after != before {
                break;
            }
            if Instant::now() >= end {
                return Err(self.barrier_timeout(&draft, output).into());
            }
            std::thread::yield_now();
        }
        self.wait_for_input()
            .map_err(|e| format!("fence after: {e}"))?;
        // paint_cycle publishes the draft before the reader has taken the cursor-move
        // bytes that follow SHOW_CURSOR (FLAKE-70, FLAKE-72).
        self.pty.drained(WAIT)?;
        Ok(())
    }

    /// The draft file's mtime (since the epoch) and size.
    fn draft_file(&self) -> String {
        match std::fs::metadata(&self.draft) {
            Ok(m) => format!(
                "mtime {:?}, {} bytes",
                m.modified()
                    .ok()
                    .and_then(|at| at.duration_since(std::time::UNIX_EPOCH).ok()),
                m.len()
            ),
            Err(e) => format!("none ({e})"),
        }
    }

    /// What a frame barrier says when no frame came (FLAKE-87): its number, the last keys delivered, the draft file
    /// before the barrier (`draft`) and now, and the frames drawn before the barrier's `output` offset and since, by
    /// the SHOW_CURSOR each one ends with.
    fn barrier_timeout(&self, draft: &str, output: usize) -> String {
        let drawn = self.pty.output();
        let (before, since) = drawn.split_at(output.min(drawn.len()));
        let frames = |bytes: &[u8]| {
            bytes
                .windows(pty::SHOW_CURSOR.len())
                .filter(|window| *window == pty::SHOW_CURSOR)
                .count()
        };
        format!(
            "S1 frame barrier timeout: {}: barrier {} since the client opened, {} key steps delivered, the last [{}]; \
             draft file before: {draft}; now: {}; frames before: {}, since: {} ({} bytes)",
            self.label,
            self.barriers,
            self.steps.len(),
            self.steps[self.steps.len().saturating_sub(12)..].join(", "),
            self.draft_file(),
            frames(before),
            frames(since),
            since.len(),
        )
    }

    pub(super) fn draft(&self) -> R<String> {
        let value: Value = serde_json::from_slice(&std::fs::read(&self.draft)?)?;
        Ok(value["draft"].as_str().ok_or("draft")?.to_owned())
    }

    /// The first send and next paste are separate actions: observe the client accepting the
    /// first send, not just the host's DB commit, before typing the second body.
    fn wait_draft(&self, expected: &str) -> R {
        let end = Instant::now() + WAIT;
        loop {
            let draft = self.draft()?;
            let settled = draft == expected;
            // Record the deadline condition even if the first read already matched.
            assert!(
                settled || Instant::now() < end,
                "client did not settle its accepted draft"
            );
            if settled {
                evidence::compared("settled draft", &draft, expected, settled);
                return Ok(());
            }
            std::thread::yield_now();
        }
    }

    /// Binding is on the draw thread before its worker can POST. This closes the window where
    /// a buggy Enter has queued a SendInput but a DB-only zero-count assertion runs too early.
    fn command_log(&self) -> R<String> {
        let text = match std::fs::read_to_string(&self.bound) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(e) => return Err(e.into()),
        };
        Ok(text)
    }

    pub(super) fn bound_count(&self, expected: usize) -> R {
        let lines: Vec<Value> = self
            .command_log()?
            .lines()
            .map(serde_json::from_str)
            .collect::<Result<_, _>>()?;
        assert_eq!(
            lines.iter().filter(|v| v.get("bound").is_some()).count(),
            expected,
            "queued SendInput bindings: {lines:?}"
        );
        Ok(())
    }

    pub(super) fn no_bound_commands(&self) -> R {
        let text = self.command_log()?;
        assert!(text.is_empty(), "unexpected bound command: {text}");
        assert!(self.posts()?.is_empty(), "unexpected command POST");
        Ok(())
    }

    fn posts(&self) -> R<Vec<String>> {
        Ok(match std::fs::read_to_string(&self.trace) {
            Ok(text) => text.lines().map(str::to_owned).collect(),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(e) => return Err(e.into()),
        })
    }

    fn decoded(&self) -> R<Vec<Value>> {
        Ok(match std::fs::read_to_string(&self.keys) {
            Ok(text) => text
                .lines()
                .map(serde_json::from_str)
                .collect::<Result<_, _>>()?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(e) => return Err(e.into()),
        })
    }

    fn wait_decoded(&self, before: usize, code: &str, modifiers: u8) -> R {
        let end = Instant::now() + WAIT;
        loop {
            let keys = self.decoded()?;
            let read = keys.len() > before;
            // Told on every look, the first one too: a record's count must not hang on the machine's speed.
            assert!(
                read || Instant::now() < end,
                "decoded key observation timed out"
            );
            if read {
                assert_eq!(
                    keys[before],
                    json!({"code":code,"modifiers":modifiers}),
                    "actual decoder event"
                );
                return Ok(());
            }
            std::thread::yield_now();
        }
    }

    pub(super) fn close(&mut self) -> R {
        self.same_process()
            .map_err(|e| format!("close: application identity: {e}"))?;
        if !hoh_agents::identity::signal_if_same(
            self.app_pid,
            &self.start,
            rustix::process::Signal::TERM,
        )
        .map_err(|e| format!("close: TERM: {e}"))?
        {
            return Err("TERM was not delivered to the application".into());
        }
        self.finish_exit(143)
    }

    /// The outer child has exited. Direct: its status is hoh's. Wrapped: the pane's status file is hoh's.
    fn finish_exit(&mut self, code: i32) -> R {
        let wrapper =
            pty::exit_within(&mut self.child, WAIT).map_err(|e| format!("wrapper exit: {e}"))?;
        if let Some(path) = &self.status_file {
            let text = std::fs::read_to_string(path).unwrap_or_default();
            let got = text.trim().parse::<i32>().unwrap_or(-1);
            assert_eq!(
                got,
                code,
                "application status {text:?}, wrapper exited {:?}",
                wrapper.code()
            );
        } else {
            assert_eq!(wrapper.code(), Some(code));
        }
        self.pty
            .drained(WAIT)
            .map_err(|e| format!("outer terminal drain: {e}"))?;
        let restored = self
            .pty
            .stty()
            .map_err(|e| format!("outer stty after exit: {e}"))?;
        assert_eq!(restored, self.baseline);
        self.keep(Some(code));
        Ok(())
    }
}

pub(crate) fn s1_keyboard_multiline_and_paste() -> R {
    transport::began("multiline");
    let f = Fixture::new()?;
    let mut c = f.open("multiline")?;
    c.send("甲\n乙\n丙".as_bytes())?;
    assert_eq!(c.draft()?, "甲\n乙\n丙", "Ctrl+J must insert LF");
    c.no_bound_commands()?;
    f.untouched()?;
    c.send(b"\r")?;
    c.bound_count(1)?;
    f.sent("甲\n乙\n丙", 1)?;
    c.wait_draft("")?;
    c.send(b"\x1b[200~one\r\ntwo\nthree\rfour\x1b[201~")?;
    c.bound_count(1)?;
    assert_eq!(c.draft()?, "one\ntwo\nthree\nfour");
    f.sent("甲\n乙\n丙", 1)?;
    c.send(b"\r")?;
    c.bound_count(2)?;
    f.sent("one\ntwo\nthree\nfour", 2)?;
    c.close()?;
    transport::finished("multiline");
    Ok(())
}

pub(crate) fn s1_keyboard_shift_enter_no_action() -> R {
    transport::began("shift-enter");
    // tmux delivers Shift+Enter as CR (Q3). The identifiable-no-action clause does not apply;
    // recording that is the requirement, and sending the sequence would submit the draft.
    if !transport::shift_enter_identifiable() {
        let arrives = transport::expected(b"[13;2u");
        evidence::input(format!(
            "Shift+Enter as ESC [ 13 ; 2 u, delivered by this path as {arrives:?}"
        ));
        evidence::action("not pressed: the clause does not apply where the key arrives as Enter");
        assert_ne!(
            transport::expected(b"\x1b[13;2u"),
            b"\x1b[13;2u",
            "the path delivers another key"
        );
        transport::record_na(transport::SHIFT_CLAUSE);
        transport::finished("shift-enter");
        return Ok(());
    }
    let f = Fixture::new()?;
    let mut c = f.open("shift-enter")?;
    c.send("甲".as_bytes())?;
    c.send(b"\x1b[13;2u")?;
    assert_eq!(c.draft()?, "甲", "Shift+Enter changes nothing");
    c.no_bound_commands()?;
    f.untouched()?;
    c.send(b"\r")?;
    c.bound_count(1)?;
    f.sent("甲", 1)?;
    c.close()?;
    transport::finished("shift-enter");
    Ok(())
}

/// STOP owns the timing window, and Drop resumes even when a queue/assertion fails.
struct Stopped {
    pid: u32,
    start: String,
}

impl Stopped {
    fn new(c: &Client) -> R<Self> {
        c.same_process()?;
        let held = Self {
            pid: c.app_pid,
            start: c.start.clone(),
        };
        ::std::assert!(hoh_agents::identity::signal_if_same(
            held.pid,
            &held.start,
            rustix::process::Signal::STOP
        )?);
        let end = Instant::now() + WAIT;
        loop {
            let stat = std::fs::read(format!("/proc/{}/stat", held.pid))?;
            if hoh_agents::identity::after_command_name(&stat)
                .and_then(|s| s.split_whitespace().next())
                == Some("T")
            {
                return Ok(held);
            }
            if Instant::now() >= end {
                return Err("STOP acknowledgement timeout".into());
            }
            std::thread::yield_now();
        }
    }
}

impl Drop for Stopped {
    fn drop(&mut self) {
        let _ = hoh_agents::identity::signal_if_same(
            self.pid,
            &self.start,
            rustix::process::Signal::CONT,
        );
    }
}

/// The lone-Esc wait (30 ms, ADR-014 decision 1): the two writes of the 10/20 ms sub-case must
/// arrive closer together than this.
const FAST_PAIR_BOUND: Duration = Duration::from_millis(30);
const MAX_FAST_PAIR_ATTEMPTS: usize = 5;

pub(super) enum EscapeOutcome {
    Conclusive,
    Inconclusive(Duration),
}

fn fast_pair_outcome(requested: Duration, gap: Duration) -> R<EscapeOutcome> {
    if gap < requested {
        return Err(
            format!("arrival gap {gap:?} is shorter than the requested {requested:?}").into(),
        );
    }
    // CR-028 section 4, T07S3B-R-203: only two arrivals less than the Esc wait apart qualify.
    if gap >= FAST_PAIR_BOUND {
        return Ok(EscapeOutcome::Inconclusive(gap));
    }
    Ok(EscapeOutcome::Conclusive)
}

/// Each call opens a fresh client. Only a missed timing precondition permits another call.
/// Errors (including an early CR or failed teardown) and assertion panics propagate immediately.
pub(super) fn retry_escape_enter(
    label: &str,
    mut attempt: impl FnMut(usize) -> R<EscapeOutcome>,
) -> R {
    let mut gaps = Vec::new();
    for number in 1..=MAX_FAST_PAIR_ATTEMPTS {
        match attempt(number)? {
            EscapeOutcome::Conclusive => return Ok(()),
            EscapeOutcome::Inconclusive(gap) => gaps.push(gap),
        }
    }
    Err(format!(
        "{label}: all {MAX_FAST_PAIR_ATTEMPTS} attempts inconclusive, arrival gaps {gaps:?} (must be under {FAST_PAIR_BOUND:?})"
    )
    .into())
}

fn until(deadline: Instant) {
    // The client is either proven stopped (fast case), or ESC was proven read (slow case).
    // This deadline never substitutes for either handshake. No scheduling sleep decides which
    // bytes the decoder sees together; CPU scheduling delay cannot turn the fast pair into Esc.
    while Instant::now() < deadline {
        std::thread::yield_now();
    }
}

impl Client {
    pub(super) fn escape_enter(
        &mut self,
        millis: u64,
        attempt: usize,
        delay_cr_until: Duration,
        check: impl FnOnce(&mut Self) -> R,
    ) -> R<EscapeOutcome> {
        let before = self.decoded()?.len();
        if millis == 0 {
            self.send(b"\x1b\r")?;
            self.wait_decoded(before, "Enter", 4)?;
        } else if millis < 30 {
            self.same_process()?;
            self.wait_for_input()?;
            let stopped = Stopped::new(self)?;
            // Time the arrivals themselves: the instant the application PTY first holds the bytes
            // the path delivers for ESC, then for ESC and CR. A settle window here would put 30 ms
            // between the writes whatever was requested (T07S3B-R-203).
            let first_n = transport::expected(b"\x1b").len();
            let second_n = first_n + transport::expected(b"\r").len();
            self.raw(b"\x1b")?;
            let first_at = transport::wait_app_queued(self.app_pid, first_n, WAIT)?;
            let requested = Duration::from_millis(millis);
            // Only the retry regression delays CR. The requested gap and its bounds stay fixed.
            until(first_at + requested.max(delay_cr_until));
            self.raw(b"\r")?;
            let second_at = transport::wait_app_queued(self.app_pid, second_n, WAIT)?;
            let gap = second_at.saturating_duration_since(first_at);
            eprintln!(
                "S3b {} fast attempt={attempt} requested={millis}ms arrival_gap={gap:?} queued={second_n}",
                self.label
            );
            drop(stopped);
            if let late @ EscapeOutcome::Inconclusive(_) = fast_pair_outcome(requested, gap)? {
                evidence::action(format!(
                    "{}: attempt {attempt} came to nothing, the arrivals were {gap:?} apart",
                    self.label
                ));
                self.close()?;
                return Ok(late);
            }
            transport::wait_app_queue_empty(self.app_pid, WAIT)?;
            self.wait_decoded(before, "Enter", 4)?;
            self.fence()?;
        } else {
            self.deliver(b"\x1b")?;
            let read = Instant::now();
            let requested = Duration::from_millis(millis);
            until(read + requested);
            assert!(
                read.elapsed() >= requested,
                "slow gap {:?} < {requested:?}",
                read.elapsed()
            );
            // Observe the real standalone Esc, independently of the guard or frame. A busy
            // scheduler cannot silently turn this slow case into an Alt+Enter case.
            self.wait_decoded(before, "Esc", 0)?;
            self.fence()?;
            eprintln!(
                "S3b {} slow requested={millis}ms elapsed since ESC read={:?}",
                self.label,
                read.elapsed()
            );
            self.send(b"\r")?;
            self.wait_decoded(before + 1, "Enter", 0)?;
        }
        check(self)?;
        self.close()?;
        Ok(EscapeOutcome::Conclusive)
    }

    pub(super) fn screen(&self) -> R<String> {
        self.looked(ROWS, COLS)
    }

    fn palette(&mut self, row: usize) -> R {
        self.send(b"\x10")?;
        assert!(self.screen()?.contains("命令面板"));
        for _ in 0..row {
            self.send(b"\x1b[B")?;
        }
        self.send(b"\r")
    }

    fn escaped(&mut self) -> R {
        // Legacy Esc: prove it was decoded separately, then observe a fresh frame.
        let before = self.decoded()?.len();
        self.deliver(b"\x1b")?;
        self.wait_decoded(before, "Esc", 0)?;
        self.fence()
    }
}

fn check_escape_guard(f: &Fixture, c: &mut Client) -> R {
    c.no_bound_commands()?;
    assert_eq!(c.draft()?, "甲", "{}: no change/no LF", c.label);
    f.untouched()?;
    c.send(b"\r\r\x1b\r\x1b\r\r")?;
    c.no_bound_commands()?;
    assert_eq!(c.draft()?, "甲", "{}: repeat guard", c.label);
    f.untouched()?;
    assert!(
        c.screen()?.contains("已返回编辑，未发送"),
        "{}",
        c.screen()?
    );
    Ok(())
}

/// AC-015-02: Team has editor scope. Tab into the Workspace body and identify a real, folded block.
fn focus_list(c: &mut Client) -> R<String> {
    c.send(b"\t")?;
    pty::screen_until(&c.pty, ROWS, COLS, WAIT, |screen| {
        screen.contains("焦点 list")
    })?;
    let selected = s3a::s3b::select_block(c, "entity:task:")?;
    assert_eq!(s3a::s3b::debug_record(c)?["block_layers"], json!([]));
    assert!(c.screen()?.contains("焦点 list"));
    Ok(selected)
}

pub(crate) fn s1_keyboard_escape_timing_all_scopes() -> R {
    transport::began("escape-timing");
    let mut f = Fixture::new()?;
    for scope in ["editor", "list", "team", "palette"] {
        for millis in [50, 100, 500, 0, 10, 20] {
            let label = format!("esc-{scope}-{millis}");
            retry_escape_enter(&label, |number| {
                if number > 1 {
                    // Discard the previous client's traces and any host state from the late pair.
                    f = Fixture::new()?;
                }
                let mut c = f.open(&label)?;
                c.send("甲".as_bytes())?;
                if scope == "list" {
                    focus_list(&mut c)?;
                }
                if scope == "team" {
                    c.palette(1)?;
                    assert!(c.screen()?.contains("团队 ·"));
                }
                if scope == "palette" {
                    c.send(b"\x10")?;
                }
                c.escape_enter(millis, number, Duration::ZERO, |c| {
                    if scope == "list" {
                        assert_eq!(s3a::s3b::debug_record(c)?["block_layers"], json!([]));
                        assert!(c.screen()?.contains("焦点 editor"), "{}", c.screen()?);
                    }
                    check_escape_guard(&f, c)
                })
            })?;
        }
    }
    // Plain Enter with an armed draft has only the selected block as its target.
    let mut c = f.open("list-enter")?;
    c.send("甲".as_bytes())?;
    let selected = focus_list(&mut c)?;
    c.send(b"\r")?;
    let after = s3a::s3b::debug_record(&c)?;
    assert_eq!(after["block"], selected);
    assert_eq!(after["block_layers"], json!(["expand"]));
    assert!(c.screen()?.contains("焦点 list"), "{}", c.screen()?);
    assert_eq!(c.draft()?, "甲");
    c.no_bound_commands()?;
    f.untouched()?;
    c.close()?;
    transport::finished("escape-timing");
    Ok(())
}

pub(crate) fn s1_keyboard_escape_closes_one_layer_and_list_enter_only_opens() -> R {
    transport::began("layers");
    let f = Fixture::new()?;
    let mut c = f.open("nested-layers")?;
    c.send("甲?".as_bytes())?;
    assert_eq!(c.draft()?, "甲?", "? is editor text");
    c.palette(1)?;
    assert!(c.screen()?.contains("团队 ·"));
    c.send(b"\x10")?;
    assert!(c.screen()?.contains("命令面板"));
    c.escaped()?;
    let screen = c.screen()?;
    assert!(
        !screen.contains("命令面板") && screen.contains("团队 ·"),
        "Esc pops only palette: {screen}"
    );
    c.send(b"\r")?;
    c.no_bound_commands()?;
    assert!(
        c.screen()?.contains("聚焦 commander"),
        "list Enter opens member: {}",
        c.screen()?
    );
    assert_eq!(c.draft()?, "甲?");
    f.untouched()?;
    c.close()?;
    transport::finished("layers");
    Ok(())
}

pub(crate) fn s1_keyboard_history_confirmation() -> R {
    transport::began("history");
    let f = Fixture::new()?;
    std::fs::write(
        f.world.project().join(".hoh/input-history.jsonl"),
        "{\"text\":\"旧稿乙\"}\n",
    )?;
    let mut c = f.open("history-accept")?;
    c.send("甲".as_bytes())?;
    c.escaped()?;
    c.send("\u{12}旧稿".as_bytes())?;
    assert_eq!(c.draft()?, "旧稿乙", "history preview");
    c.no_bound_commands()?;
    c.send(b"\r")?;
    c.no_bound_commands()?;
    f.untouched()?;
    assert_eq!(c.draft()?, "旧稿乙");
    c.send(b"\r")?;
    c.bound_count(1)?;
    f.sent("旧稿乙", 1)?;
    c.close()?;
    transport::finished("history");
    Ok(())
}

pub(crate) fn s1_keyboard_noops_and_history_preview_stay_disarmed() -> R {
    transport::began("noops");
    let f = Fixture::new()?;
    std::fs::write(
        f.world.project().join(".hoh/input-history.jsonl"),
        "{\"text\":\"旧稿乙\"}\n{\"text\":\"甲\"}\n",
    )?;
    for (label, keys, expected) in [
        (
            "cursor-noop",
            b"\x1b[D\x1b[C\x1b[F\x1b[3~\r".as_slice(),
            "甲",
        ),
        ("shift-disarmed", b"\x1b[13;2u\r", "甲"), // one write; tmux turns it into CR CR
        ("empty-paste", b"\x1b[200~\x1b[201~\r", "甲"),
        ("same-up-history", b"\x1b[A\r", "甲"),
        ("same-search-history", "\u{12}甲\r\r".as_bytes(), "甲"),
        (
            "preview-is-not-accept",
            "\u{12}旧稿\u{1b}[C\r".as_bytes(),
            "旧稿乙",
        ),
    ] {
        if label == "shift-disarmed" && !transport::shift_enter_identifiable() {
            transport::record_na(transport::SHIFT_CLAUSE);
            continue;
        }
        let mut c = f.open(label)?;
        c.send("甲".as_bytes())?;
        c.escaped()?;
        c.send(keys)?;
        assert_eq!(c.draft()?, expected, "{label}");
        c.no_bound_commands()?;
        f.untouched()?;
        c.close()?;
    }
    for cancel in [b"\x1b".as_slice(), b"\x07", b"\x03"] {
        let mut c = f.open(&format!("cancel-history-{}", cancel[0]))?;
        c.send("甲".as_bytes())?;
        c.send("\u{12}旧稿".as_bytes())?;
        if cancel == b"\x1b" {
            c.escaped()?;
        } else {
            c.send(cancel)?;
        }
        assert_eq!(c.draft()?, "甲", "cancel restores the draft");
        c.send(b"\r")?;
        c.no_bound_commands()?;
        f.untouched()?;
        c.close()?;
    }
    transport::finished("noops");
    Ok(())
}

pub(crate) fn s1_keyboard_confirmed_edits_rearm() -> R {
    transport::began("rearm");
    for (label, keys, expected) in [
        ("insert", "乙".as_bytes(), "甲乙"),
        ("delete", b"\x1b[H\x1b[3~", "乙"),
        ("backspace", b"\x7f", "甲"),
        ("newline-alone", b"\n", "甲乙\n"),
        ("newline", "\n丙".as_bytes(), "甲乙\n丙"),
        ("paste", "\u{1b}[200~\n丙\u{1b}[201~".as_bytes(), "甲乙\n丙"),
        ("up-history", b"\x1b[A", "旧稿乙"),
    ] {
        let f = Fixture::new()?;
        std::fs::write(
            f.world.project().join(".hoh/input-history.jsonl"),
            "{\"text\":\"旧稿乙\"}\n",
        )?;
        let mut c = f.open(label)?;
        c.send(if label == "insert" { "甲" } else { "甲乙" }.as_bytes())?;
        c.escaped()?;
        c.no_bound_commands()?;
        f.untouched()?;
        c.send(keys)?;
        assert_eq!(c.draft()?, expected, "{label} before Enter");
        c.no_bound_commands()?;
        f.untouched()?;
        c.send(b"\r")?;
        c.bound_count(1)?;
        f.sent(expected, 1)?;
        c.close()?;
    }
    transport::finished("rearm");
    Ok(())
}

pub(crate) fn fix1_palette_ctrl_p_cancel_then_enter_sends_nothing() -> R {
    transport::began("palette-cancel");
    let f = Fixture::new()?;
    let mut c = f.open("fix1-palette-cancel")?;
    c.send("甲".as_bytes())?;
    c.send(b"\x10")?;
    assert!(c.screen()?.contains("命令面板"));
    c.send(b"\x10")?;
    assert!(!c.screen()?.contains("命令面板"));
    c.send(b"\r")?;
    assert_eq!(c.draft()?, "甲");
    c.no_bound_commands()?;
    f.untouched()?;
    c.close()?;
    transport::finished("palette-cancel");
    Ok(())
}

pub(crate) fn fix1_detach_ctrl_c_cancel_then_enter_sends_nothing() -> R {
    transport::began("detach-cancel");
    let f = Fixture::new()?;
    std::fs::write(
        f.world.project().join(".hoh/input-history.jsonl"),
        "{\"text\":\"旧稿乙\"}\n",
    )?;
    let mut c = f.open("fix1-detach-cancel")?;
    c.send(b"\x03")?;
    assert!(c.screen()?.contains("取消任务"));
    c.send(b"\x03")?;
    assert!(!c.screen()?.contains("取消任务"));
    c.send(b"\r")?;
    assert_eq!(c.draft()?, "");
    c.no_bound_commands()?;
    f.untouched()?;
    // A preview is not a confirmed edit. This also distinguishes disarming from merely
    // refusing an empty draft after the menu closes.
    c.send("\u{12}旧稿\u{1b}[C".as_bytes())?;
    assert_eq!(c.draft()?, "旧稿乙");
    c.send(b"\r")?;
    c.no_bound_commands()?;
    f.untouched()?;
    c.close()?;
    transport::finished("detach-cancel");
    Ok(())
}

pub(crate) fn s1_keyboard_ctrl_c_clear_and_choices() -> R {
    transport::began("ctrl-c");
    for (choice, kind) in [(0, None), (1, Some("PauseRun")), (2, Some("CancelRun"))] {
        let f = Fixture::new()?;
        let mut c = f.open(&format!("ctrl-c-{choice}"))?;
        c.send("甲".as_bytes())?;
        c.send(b"\x03")?;
        assert_eq!(c.draft()?, "");
        c.no_bound_commands()?;
        assert!(
            !c.screen()?.contains("取消任务"),
            "nonempty Ctrl+C only clears"
        );
        f.untouched()?;
        c.send(b"\x03")?;
        let screen = c.screen()?;
        for label in ["脱离", "暂停", "取消任务"] {
            assert!(screen.contains(label), "{screen}");
        }
        f.untouched()?;
        c.escaped()?;
        assert!(!c.screen()?.contains("取消任务"));
        f.untouched()?;
        c.send(b"\x03")?;
        for _ in 0..choice {
            c.send(b"\x1b[B")?;
        }
        c.no_bound_commands()?;
        // Detach exits; no frame barrier can follow it.
        c.reaped_first = choice == 0;
        if choice == 0 {
            c.leave(b"\r")?;
        } else {
            c.deliver(b"\r")?;
        }
        let end = Instant::now() + WAIT;
        loop {
            let done = c.child.0.try_wait()?.is_some() || !c.command_log()?.is_empty();
            assert!(
                done || Instant::now() < end,
                "menu produced neither exit nor control"
            );
            if done {
                break;
            }
            std::thread::yield_now();
        }
        if let Some(kind) = kind {
            let queued: Vec<Value> = c
                .command_log()?
                .lines()
                .map(serde_json::from_str)
                .collect::<Result<_, _>>()?;
            assert_eq!(
                queued
                    .iter()
                    .filter_map(|v| v.get("queued_control"))
                    .collect::<Vec<_>>(),
                vec![&json!(kind)],
                "exactly the selected control queued"
            );
            let end = Instant::now() + WAIT;
            loop {
                let reached = f.command_rows()?.len() != f.commands.len();
                assert!(
                    reached || Instant::now() < end,
                    "queued control never reached host"
                );
                if reached {
                    break;
                }
                std::thread::yield_now();
            }
            c.pty.wait_for(&format!("{kind} 已受理"), 0, WAIT)?;
            c.fence()?;
            assert_eq!(
                c.posts()?,
                [kind],
                "exactly the selected control POST, including refusals"
            );
            let rows = f.command_rows()?;
            assert_eq!(
                rows.len(),
                f.commands.len() + 1,
                "{kind} with no other command"
            );
            assert_eq!(&rows[..f.commands.len()], &f.commands);
            assert_eq!(rows.last().ok_or("control")?["kind"], kind);
            assert!(c.child.0.try_wait()?.is_none());
            c.close()?;
        } else {
            c.no_bound_commands()?;
            c.finish_exit(0)?;
            f.untouched()?;
        }
    }
    transport::finished("ctrl-c");
    Ok(())
}

pub(crate) fn s1_keyboard_list_enter_with_armed_draft() -> R {
    transport::began("armed-list");
    let f = Fixture::new()?;
    let mut c = f.open("armed-list")?;
    c.send("甲?".as_bytes())?;
    c.palette(1)?;
    c.send(b"\r")?;
    c.no_bound_commands()?;
    assert_eq!(c.draft()?, "甲?");
    assert!(c.screen()?.contains("聚焦 commander"));
    f.untouched()?;
    c.close()?;
    transport::finished("armed-list");
    Ok(())
}

pub(crate) fn s1_keyboard_rejected_paste_does_not_arm() -> R {
    transport::began("rejected-paste");
    let f = Fixture::new()?;
    let mut c = f.open("rejected-paste")?;
    c.send("甲".as_bytes())?;
    c.escaped()?;
    // A 1 MiB write cannot fit in a stopped terminal's queue. Stream the complete paste,
    // and observe its refusal before the explicit Enter; no sleep is a completion barrier.
    let bytes = format!(
        "\x1b[200~{}\x1b[201~",
        "x".repeat(hoh_client::input_model::multiline::BODY_LIMIT)
    );
    let before = c.pty.output().len();
    c.raw(bytes.as_bytes())?;
    c.pty.wait_for("UI_INPUT_TOO_LARGE", before, WAIT)?;
    c.fence()?;
    assert_eq!(c.draft()?, "甲");
    c.send(b"\r")?;
    c.no_bound_commands()?;
    f.untouched()?;
    c.close()?;
    transport::finished("rejected-paste");
    Ok(())
}

pub(crate) fn s1_keyboard_rejected_history_does_not_accept_an_earlier_preview() -> R {
    transport::began("rejected-history");
    let f = Fixture::new()?;
    let oversized = format!(
        "旧拒{}",
        "x".repeat(hoh_client::input_model::multiline::BODY_LIMIT)
    );
    std::fs::write(
        f.world.project().join(".hoh/input-history.jsonl"),
        format!(
            "{}\n{}\n",
            json!({"text":oversized}),
            json!({"text":"旧稿乙"})
        ),
    )?;
    for (label, change) in [
        ("history-key-refusal", "拒".as_bytes()),
        (
            "history-paste-refusal",
            "\u{1b}[200~拒\u{1b}[201~".as_bytes(),
        ),
    ] {
        let mut c = f.open(label)?;
        c.send("甲".as_bytes())?;
        c.escaped()?;
        c.send("\u{12}旧".as_bytes())?;
        assert_eq!(c.draft()?, "旧稿乙");
        c.send(change)?;
        assert!(c.screen()?.contains("UI_INPUT_TOO_LARGE"));
        assert_eq!(
            c.draft()?,
            "旧稿乙",
            "refusal preserves the previous preview"
        );
        c.send(b"\r")?;
        c.no_bound_commands()?;
        c.send(b"\r")?;
        c.no_bound_commands()?;
        f.untouched()?;
        c.close()?;
    }
    transport::finished("rejected-history");
    Ok(())
}

pub(crate) fn s1_keyboard_bounded_paste_discards_tail_then_resumes_keys() -> R {
    transport::began("bounded-paste");
    let f = Fixture::new()?;
    let mut c = f.open("bounded-paste")?;
    c.send("甲".as_bytes())?;
    c.escaped()?;
    let bytes = format!("\x1b[200~{}\r/resume\r\x03\x1b[201~", "x".repeat(2 << 20));
    let before = c.pty.output().len();
    c.raw(bytes.as_bytes())?;
    c.pty.wait_for("UI_INPUT_TOO_LARGE", before, WAIT)?;
    c.fence()?;
    let held: Vec<u64> = c
        .decoded()?
        .iter()
        .filter_map(|v| v["paste_held"].as_u64())
        .collect();
    assert!(
        !held.is_empty(),
        "observe the real decoder retaining an unfinished paste"
    );
    let Some(peak) = held.iter().copied().max() else {
        return Err("paste hold was empty".into());
    };
    assert!(
        peak <= hoh_client::input_model::paste::HELD_LIMIT as u64,
        "unfinished paste exceeded the S0 retained-byte bound: {peak}"
    );
    assert_eq!(c.draft()?, "甲", "refused paste is dropped whole");
    c.send(b"\r")?;
    c.no_bound_commands()?;
    f.untouched()?;
    c.send("乙\r".as_bytes())?;
    c.bound_count(1)?;
    f.sent("甲乙", 1)?;
    c.close()?;
    transport::finished("bounded-paste");
    Ok(())
}

/// The whole keyboard set, in the order the matrix requires. The active path's delivery table must
/// already be installed. Each case records itself only when it reaches its end (T07S3B-R-206).
#[allow(dead_code)] // the matrix binary calls this; the direct binary calls each function itself
pub(crate) fn run_keyboard_set() -> R {
    s1_keyboard_multiline_and_paste()?;
    s1_keyboard_shift_enter_no_action()?;
    s1_keyboard_escape_timing_all_scopes()?;
    s1_keyboard_escape_closes_one_layer_and_list_enter_only_opens()?;
    s1_keyboard_history_confirmation()?;
    s1_keyboard_noops_and_history_preview_stay_disarmed()?;
    s1_keyboard_confirmed_edits_rearm()?;
    fix1_palette_ctrl_p_cancel_then_enter_sends_nothing()?;
    fix1_detach_ctrl_c_cancel_then_enter_sends_nothing()?;
    s1_keyboard_ctrl_c_clear_and_choices()?;
    s1_keyboard_list_enter_with_armed_draft()?;
    s1_keyboard_rejected_paste_does_not_arm()?;
    s1_keyboard_rejected_history_does_not_accept_an_earlier_preview()?;
    s1_keyboard_bounded_paste_discards_tail_then_resumes_keys()?;
    transport::assert_cases()?;
    transport::assert_shift_enter_policy(transport::active_kind())
}

// FLAKE-42, AC-015-02: exercise the same decision as the PTY cases without a scheduler.
mod fast_pair_tests {
    use super::evidence::{self, assert, assert_eq};
    use super::*;
    use EscapeOutcome::{Conclusive, Inconclusive};

    fn measured(millis: u64) -> R<EscapeOutcome> {
        fast_pair_outcome(Duration::from_millis(10), Duration::from_millis(millis))
    }

    #[test]
    fn late_then_valid_requires_two_attempts() -> R {
        let mut attempts = Vec::new();
        retry_escape_enter("late", |number| {
            attempts.push(number);
            measured([36, 12][number - 1])
        })?;
        assert_eq!(attempts, [1, 2]);
        Ok(())
    }

    #[test]
    fn five_inconclusive_list_all_gaps_and_never_try_six() {
        let mut attempts = Vec::new();
        let error = retry_escape_enter("exhausted", |number| {
            attempts.push(number);
            measured(29 + number as u64)
        })
        .unwrap_err();
        assert_eq!(attempts, [1, 2, 3, 4, 5]);
        let message = error.to_string();
        assert!(message.contains("exhausted"), "{message}");
        assert!(
            message.contains("[30ms, 31ms, 32ms, 33ms, 34ms]"),
            "{message}"
        );
    }

    #[test]
    fn fifth_attempt_can_still_be_conclusive() -> R {
        let mut attempts = Vec::new();
        retry_escape_enter("last chance", |number| {
            attempts.push(number);
            measured(if number == 5 { 29 } else { 30 })
        })?;
        assert_eq!(attempts, [1, 2, 3, 4, 5]);
        Ok(())
    }

    #[test]
    fn conclusive_product_failure_stops_immediately() {
        // Both on attempt one and after a late pair, a product error must be terminal.
        for failed_at in [1, 2] {
            let mut attempts = 0;
            let error = retry_escape_enter("product", |number| {
                attempts += 1;
                match measured(if number < failed_at { 36 } else { 10 })? {
                    late @ Inconclusive(_) => Ok(late),
                    Conclusive => Err("wrong decoder event".into()),
                }
            })
            .unwrap_err();
            assert_eq!(attempts, failed_at);
            assert_eq!(error.to_string(), "wrong decoder event");
        }
    }

    #[test]
    fn shorter_than_requested_stops_immediately() {
        for failed_at in [1, 2] {
            let mut attempts = 0;
            let error = retry_escape_enter("short", |number| {
                attempts += 1;
                measured(if number < failed_at { 36 } else { 9 })
            })
            .unwrap_err();
            assert_eq!(attempts, failed_at);
            assert!(
                error
                    .to_string()
                    .contains("9ms is shorter than the requested 10ms"),
                "{error}"
            );
        }
    }
}

#[allow(dead_code)] // Registered by direct_names only, outside the four-path matrix.
pub(crate) fn fast_pair_retries_late_cr_on_fresh_client() -> R {
    let f = Fixture::new()?;
    let mut clients = Vec::new();
    let mut checked = Vec::new();
    retry_escape_enter("delayed-cr", |number| {
        let mut c = f.open(&format!("delayed-cr-{number}"))?;
        clients.push((c.app_pid, c.start.clone()));
        c.send("甲".as_bytes())?;
        let delay = if number == 1 {
            Duration::from_millis(40)
        } else {
            Duration::ZERO
        };
        c.escape_enter(10, number, delay, |c| {
            checked.push(number);
            check_escape_guard(&f, c)
        })
    })?;
    assert_eq!(clients.len(), 2);
    assert_ne!(clients[0], clients[1]);
    assert_eq!(checked, [2]);
    Ok(())
}

/// FLAKE-70 / FLAKE-72: `Client::fence` returns on the draft mtime, which `paint_cycle` updates after
/// `terminal.draw`. Ratatui writes the cell diff and SHOW_CURSOR, then the cursor-move bytes. A reader
/// paused after SHOW_CURSOR still holds those bytes when the draft mtime changes, so `shown` / `screen_at`
/// can read the previous frame ("读取中", a repeated palette row). The oracle is the bytes after the marker,
/// not a label: the label is painted before SHOW_CURSOR and would pass on the stale split.
fn assert_fence_drained_past_show_cursor(client: &mut Client, bytes: &[u8]) -> R {
    let from = client.pty.output().len();
    let pause = client
        .pty
        .pause_after_every(pty::SHOW_CURSOR, Duration::from_millis(600));
    client.send(bytes)?;
    let output = client.pty.output();
    let region = output.get(from..).unwrap_or_default();
    let marker = pty::find(region, pty::SHOW_CURSOR, 0);
    let past = marker.is_some_and(|at| at + pty::SHOW_CURSOR.len() < region.len());
    assert!(
        pause.hits() >= 1 && past,
        "fence returned before the PTY reader drained the bytes after SHOW_CURSOR: hits={} region_len={} marker={marker:?}",
        pause.hits(),
        region.len(),
    );
    Ok(())
}

/// TEST-016-01: the frame barrier used by the timeline ("读取中") must include the reader's tail.
#[test]
fn flake70_test_016_01_fence_returns_before_the_pty_reader_drains() -> R {
    let case = evidence::case(
        "TEST-016-01",
        "keyboard",
        "flake70_test_016_01_fence_returns_before_the_pty_reader_drains",
        "product",
    );
    let fixture = Fixture::s3a()?;
    let mut client = fixture.open_s3a("flake70-fence")?;
    assert_fence_drained_past_show_cursor(&mut client, "甲".as_bytes())?;
    client.close()?;
    Ok(case.done()?)
}

/// TEST-016-01: the palette path (`Ctrl+P`, then Down) uses the same fence. A stale frame makes
/// `palette_resume` treat one row's label as the end of the palette ("切换焦点" twice).
#[test]
fn flake72_test_016_01_palette_fence_returns_before_the_pty_reader_drains() -> R {
    let case = evidence::case(
        "TEST-016-01",
        "keyboard",
        "flake72_test_016_01_palette_fence_returns_before_the_pty_reader_drains",
        "product",
    );
    let fixture = Fixture::s3a()?;
    let mut client = fixture.open_s3a("flake72-palette")?;
    assert_fence_drained_past_show_cursor(&mut client, b"\x10")?;
    assert_fence_drained_past_show_cursor(&mut client, b"\x1b[B")?;
    client.close()?;
    Ok(case.done()?)
}
