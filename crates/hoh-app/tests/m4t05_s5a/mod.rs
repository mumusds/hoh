//! M4-T05 S5a: AC-012-03 (TEST-012-03) in the real terminal, and the slice's PTY click self-test.
//!
//! Each test runs the product client (`hoh attach <run>`) in a 32x120 PTY against a host of its own, started in the
//! test on a git project whose Run, candidates and evidence come from the product's own producers (the shared S2 F13
//! fixture: freeze, check, `record_public`); no live agent and no model call. Keys and SGR reports are the only
//! input. The oracle is the screen, the client's debug draft record (`HOH_DEBUG_TUI_DRAFT`, debug builds: the
//! editor's text and cursor, the content block anchor and layers, the Workspace's own anchor), the host's committed
//! facts and the files under `.hoh/exports`.
//!
//! The S4 201 proof is [`Tui::kept`]: before and after every block action (open, each error, retry, return, each
//! copy and each refusal) the draft `甲乙`, its cursor between the two, the Workspace's own anchor and the block anchor
//! are compared, before any error text is looked at.

use super::*;
use hoh_app::host::{Host, HostConfig};
use hoh_core::persistence::FaultHooks;
use serde_json::{Value, json};
use sha2::Digest as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

/// IAUD-004/011's independent oracles reuse this fixture.
mod ioracle;
/// M4-T05 S5b-1's eight-kind PTY case reuses this fixture.
mod s5b1_kinds;
/// T05-VIEW-1's PTY case: the answer for a neighbour comes after the selection.
mod view1;

const ROWS: u16 = 32;
const COLS: u16 = 120;
/// A block's read goes through the host's evidence and artifact routes on threads of the client: allow for a loaded
/// test machine.
const LOAD: Duration = Duration::from_secs(30);
const DOWN: &[u8] = b"\x1b[B";
const UP: &[u8] = b"\x1b[A";
const LEFT: &[u8] = b"\x1b[D";
const ESC: &[u8] = b"\x1b";

fn shared<T>(result: f13::R<T>) -> R<T> {
    result.map_err(|error| error as Box<dyn std::error::Error>)
}

fn sha256(bytes: &[u8]) -> String {
    sha2::Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// The first job of `UiBackfill` after [`Gate::arm`] waits until [`Gate::release`] (ui_queries' index barrier): the
/// UI index stays rebuilding while the test looks at a route.
#[derive(Debug, Default)]
struct Gate {
    armed: std::sync::atomic::AtomicBool,
    released: std::sync::Mutex<bool>,
    cvar: std::sync::Condvar,
}

impl Gate {
    fn arm(&self) {
        *self
            .released
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = false;
        self.armed.store(true, std::sync::atomic::Ordering::SeqCst);
    }

    fn release(&self) {
        *self
            .released
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = true;
        self.armed.store(false, std::sync::atomic::Ordering::SeqCst);
        self.cvar.notify_all();
    }
}

impl FaultHooks for Gate {
    fn before_job(&self, job: &'static str) {
        if job != "UiBackfill"
            || self
                .armed
                .compare_exchange(
                    true,
                    false,
                    std::sync::atomic::Ordering::SeqCst,
                    std::sync::atomic::Ordering::SeqCst,
                )
                .is_err()
        {
            return;
        }
        let released = self
            .released
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _ = self
            .cvar
            .wait_timeout_while(released, Duration::from_secs(120), |done| !*done);
    }
}

/// Releases the gate when a step ends, an assertion included.
struct Released(Arc<Gate>);

impl Drop for Released {
    fn drop(&mut self) {
        self.0.release();
    }
}

/// The Run the client attaches to and the candidate and evidence its check produced.
struct Seeded {
    r1: String,
    candidate: String,
    evidence: String,
}

/// R1 started after the project's specification was approved (so it asks no question), with the F13 producers'
/// facts: A1's public message and tool result, candidate C1 frozen from the checkout, and C1's `unit` evidence by the
/// reviewer attempt. The host has no runner: no agent is ever started.
async fn seed(
    host: &Host,
    project: &f13::Project,
    index: &hoh_core::specindex::Index,
) -> f13::R<Seeded> {
    use hoh_core::public_output::PublicKind;
    let store = host.store();
    let r0 = f13::start_run(host, "s5a-r0").await?;
    f13::approve(host, &r0, "s5a-approve", &index.sha256()).await?;
    let r1 = f13::start_run(host, "s5a-r1").await?;
    store
        .upsert_session(f13::session("S1", "claude", "developer"))
        .await?;
    f13::seed_tasks(host, &r1, &[("T1", "developer"), ("T-rev", "reviewer")]).await?;
    store
        .create_attempt(f13::new_attempt("A1", "T1", Some("S1")))
        .await?;
    store
        .create_attempt(f13::new_attempt("A-rev", "T-rev", None))
        .await?;
    for (item, kind, name, text) in [
        ("m3", PublicKind::Message, None, "msg-3"),
        ("t4", PublicKind::ToolEnd, Some("tool-4"), "tool-4"),
    ] {
        store
            .record_public("A1", 1, f13::public_part(item, kind, name, text))
            .await?
            .ok_or("record_public wrote no event")?;
    }
    let candidate = project.freeze(host, &r1).await?;
    let (evidence, outcome, why) = project.check(host, &candidate, "unit", "A-rev").await?;
    assert_eq!(outcome, "PASS", "{why}");
    Ok(Seeded {
        r1,
        candidate,
        evidence,
    })
}

/// A git project with its host and [`Seeded`]'s facts, the client's isolated home and `.hoh/config.toml`.
struct Fixture {
    project: f13::Project,
    home: PathBuf,
    runtime: tokio::runtime::Runtime,
    host: Option<Host>,
    gate: Arc<Gate>,
    seeded: Option<Seeded>,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.gate.release();
        if let Some(host) = self.host.take() {
            let stopped = self.runtime.block_on(host.shutdown());
            if !stopped && !std::thread::panicking() {
                panic!("S5a host shutdown incomplete");
            }
        }
    }
}

impl Fixture {
    fn new(ui: &str) -> R<Self> {
        let project = shared(f13::Project::new())?;
        let index = shared(project.commit(
            &f13::requirement("901", &[("result 1", "unit")]),
            &json!({"unit": f13::check_passing("TEST-901-01")}),
            "pub fn f13() {}\n",
        ))?;
        let home = project.root().join("home");
        std::fs::create_dir_all(&home)?;
        // The test's own home is ignored along with the fixture state, before candidate freezing.
        std::fs::write(project.root().join(".gitignore"), ".hoh/\nhome/\n")?;
        shared(project.commit_tree("isolated test home"))?;
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()?;
        let gate = Arc::new(Gate::default());
        let host = runtime.block_on(Host::start(host_config(&project.root(), &gate)))?;
        let mut fixture = Fixture {
            project,
            home,
            runtime,
            host: Some(host),
            gate,
            seeded: None,
        };
        let seeded = shared(fixture.runtime.block_on(seed(
            fixture.host()?,
            &fixture.project,
            &index,
        )))?;
        fixture.seeded = Some(seeded);
        fixture.configure(ui)?;
        Ok(fixture)
    }

    fn host(&self) -> R<&Host> {
        Ok(self.host.as_ref().ok_or("host")?)
    }

    /// The 独立认证403变体 (lead ruling Q2): the host stopped and started again for the same project, on the same socket
    /// path, with another token. A client keeps the HostInfo it read before.
    fn restart(&mut self) -> R {
        let host = self.host.take().ok_or("host")?;
        if !self.runtime.block_on(host.shutdown()) {
            return Err("the first host's stop was incomplete".into());
        }
        let end = Instant::now() + WAIT;
        let host = loop {
            match self
                .runtime
                .block_on(Host::start(host_config(&self.root(), &self.gate)))
            {
                Err(e) if e.exit_code == 69 && Instant::now() < end => {
                    std::thread::sleep(Duration::from_millis(20));
                }
                other => break other?,
            }
        };
        self.host = Some(host);
        Ok(())
    }

    fn root(&self) -> PathBuf {
        self.project.root()
    }

    fn seeded(&self) -> R<&Seeded> {
        Ok(self.seeded.as_ref().ok_or("seeded")?)
    }

    fn r1(&self) -> R<String> {
        Ok(self.seeded()?.r1.clone())
    }

    fn configure(&self, ui: &str) -> R {
        std::fs::write(
            self.root().join(".hoh/config.toml"),
            format!("config_version = \"1.0\"\n[ui]\n{ui}"),
        )?;
        Ok(())
    }

    /// R1's committed events, in seq order.
    fn events(&self) -> R<Vec<hoh_core::persistence::EventRow>> {
        let r1 = self.r1()?;
        Ok(self
            .host()?
            .store()
            .reader()?
            .events_after(0, 10_000)?
            .into_iter()
            .filter(|e| e.run_id.as_deref() == Some(r1.as_str()))
            .collect())
    }

    /// The block id the client gives the last R1 event of `kind` (`hoh_client::block_kinds`, the one classification).
    fn block_of(&self, kind: &str) -> R<(String, i64)> {
        let event = self
            .events()?
            .into_iter()
            .rev()
            .find(|e| e.kind == kind)
            .ok_or_else(|| format!("no {kind} event"))?;
        let class = hoh_client::block_kinds::classify(kind, &event.payload)
            .ok_or_else(|| format!("{kind} is not a block"))?;
        Ok((
            hoh_client::block_kinds::block_identity(
                &event.project_id,
                event.seq,
                class,
                &event.payload,
            ),
            event.seq,
        ))
    }

    /// A public message of A1 with `text` (over 16 KiB it is sealed into one artifact segment); its block id and seq.
    fn message(&self, item: &str, text: &str) -> R<(String, i64)> {
        self.part(item, 0, 0, text, true)
    }

    /// Part `part` of A1's public message `item` at byte `offset` of its block; a later part is a newer version of the
    /// same block. Its block id and seq.
    fn part(
        &self,
        item: &str,
        part: u64,
        offset: u64,
        text: &str,
        complete: bool,
    ) -> R<(String, i64)> {
        let host = self.host()?;
        let mut part_ = f13::public_part(
            item,
            hoh_core::public_output::PublicKind::Message,
            None,
            text,
        );
        part_.part = part;
        part_.received_offset = offset;
        part_.first_offset = offset;
        part_.complete = complete;
        let part = part_;
        let seq = self
            .runtime
            .block_on(host.store().record_public("A1", 1, part))?
            .ok_or("record_public wrote no event")?;
        let event = self
            .events()?
            .into_iter()
            .find(|e| e.seq == seq)
            .ok_or("the message event")?;
        let id = event.payload["block_id"]
            .as_str()
            .ok_or("block_id")?
            .to_owned();
        Ok((id, seq))
    }

    /// R1's evidence items as the host lists them (`GET /v1/runs/{run}/evidence`).
    fn evidence(&self) -> R<Vec<Value>> {
        let path = format!("/v1/runs/{}/evidence?limit=100", self.r1()?);
        let reply = shared(self.runtime.block_on(f13::get(self.host()?, &path)))?;
        assert_eq!(
            reply.status,
            200,
            "{}",
            String::from_utf8_lossy(&reply.body)
        );
        Ok(shared(reply.json())?["items"]
            .as_array()
            .ok_or("items")?
            .clone())
    }

    /// The object file of artifact `sha`.
    fn object(&self, sha: &str) -> PathBuf {
        self.root().join(hoh_core::objects::relative_path(sha))
    }

    /// A second candidate of R1 from a changed source, and its check's evidence by the same reviewer attempt: the
    /// same check and the same evidence file name as C1's.
    fn second_candidate(&self) -> R<(String, String)> {
        std::fs::write(
            self.root().join("src/lib.rs"),
            "pub fn f13() { let _c2 = 2; }\n",
        )?;
        shared(self.project.commit_tree("C2 source"))?;
        let host = self.host()?;
        let candidate = shared(
            self.runtime
                .block_on(self.project.freeze(host, &self.r1()?)),
        )?;
        let (evidence, outcome, why) = shared(
            self.runtime
                .block_on(self.project.check(host, &candidate, "unit", "A-rev")),
        )?;
        assert_eq!(outcome, "PASS", "{why}");
        Ok((candidate, evidence))
    }

    /// The UI index rebuilding with no serving generation (ui_queries' route test): the evidence route answers 503
    /// DB_BUSY `index_rebuilding` until the returned guard is dropped and the backfill finished ([`Fixture::rebuilt`]).
    fn rebuilding(&self) -> R<Released> {
        let host = self.host()?;
        let store = host.store();
        let watermark = store.reader()?.max_seq()?;
        self.gate.arm();
        let released = Released(self.gate.clone());
        let building = self.runtime.block_on(store.debug_rebuild_ui_index(false))?;
        assert!(!building.index_ready, "{building:?}");
        let serving = store.reader()?.ui_serving_index_status(watermark)?;
        assert!(serving.index_ready);
        sql(
            &self.root().join(".hoh/state.db"),
            &format!(
                "UPDATE ui_index_generations SET active=0 WHERE generation={};",
                serving.generation
            ),
        )?;
        let path = format!("/v1/runs/{}/evidence?limit=100", self.r1()?);
        let reply = shared(self.runtime.block_on(f13::get(host, &path)))?;
        assert_eq!(
            reply.status,
            503,
            "{}",
            String::from_utf8_lossy(&reply.body)
        );
        assert_eq!(
            shared(reply.json())?["details"]["reason"],
            "index_rebuilding"
        );
        Ok(released)
    }

    fn rebuilt(&self, released: Released) -> R {
        drop(released);
        let store = self.host()?.store();
        let end = Instant::now() + LOAD;
        while !self.runtime.block_on(store.ui_backfill())?.index_ready {
            if Instant::now() > end {
                return Err("the UI index did not finish rebuilding".into());
            }
        }
        Ok(())
    }

    fn open(&self, label: &str) -> R<Tui> {
        let pty = Pty::new(ROWS, COLS)?;
        let baseline = pty.stty()?;
        let record = self.home.join(format!("{label}.draft.json"));
        let record_env = record.to_str().ok_or("record path")?.to_owned();
        // Its marks only: no hold point has a file there.
        let holds = self.home.join(format!("{label}.holds"));
        std::fs::create_dir(&holds)?;
        let holds_env = holds.to_str().ok_or("holds path")?.to_owned();
        let r1 = self.r1()?;
        let hoh = spawn_in(
            &pty,
            &self.root(),
            &self.home,
            &["attach", &r1],
            &[
                ("HOH_DEBUG_TUI_DRAFT", &record_env),
                ("HOH_DEBUG_HOLD_DIR", &holds_env),
            ],
        )?;
        let tui = Tui {
            hoh: Some(hoh),
            pty,
            baseline,
            record,
            fences: Vec::new(),
        };
        tui.screen_until("the Workspace connected", |s| s.contains("host 已连接"))?;
        let end = Instant::now() + WAIT;
        while !tui.record.exists() {
            if Instant::now() > end {
                return Err("no debug draft record".into());
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        Ok(tui)
    }

    fn exports(&self) -> R<Vec<PathBuf>> {
        let dir = self.root().join(".hoh/exports");
        if !dir.exists() {
            return Ok(Vec::new());
        }
        let mut files: Vec<PathBuf> = std::fs::read_dir(dir)?
            .map(|e| e.map(|e| e.path()))
            .collect::<Result<_, _>>()?;
        files.sort();
        Ok(files)
    }
}

/// The fixture's host configuration: an OS-chosen port, the WAL probe, the test's fault gate.
fn host_config(root: &Path, gate: &Arc<Gate>) -> HostConfig {
    let mut config = HostConfig::new(root);
    config.port = 0;
    config.store.wal_probe = Some(f13::probe());
    config.store.faults = gate.clone();
    config
}

/// `sql` applied to the project's database by Python's sqlite3, as ui_queries seeds a topology (no SQLite outside
/// hoh-core::persistence in Rust).
fn sql(db: &Path, sql: &str) -> R {
    let status = std::process::Command::new("python3")
        .arg("-c")
        .arg(
            "import sqlite3, sys\n\
             conn = sqlite3.connect(sys.argv[1], timeout=10.0)\n\
             conn.executescript(sys.argv[2])\n\
             conn.commit()\n\
             conn.close()\n",
        )
        .arg(db)
        .arg(sql)
        .status()?;
    if !status.success() {
        return Err(format!("sqlite3 script failed: {status}").into());
    }
    Ok(())
}

/// What no block action may change (S4 201): the draft, its cursor, the Workspace's own anchor; and, where the
/// action is not a selection, the block anchor.
#[derive(Debug, Clone, PartialEq)]
struct Kept {
    draft: String,
    cursor: u64,
    legacy: String,
    block: String,
    offset: u64,
}

impl Kept {
    fn of(record: &Value) -> R<Kept> {
        Ok(Kept {
            draft: record["draft"].as_str().ok_or("draft")?.to_owned(),
            cursor: record["cursor"]
                .as_u64()
                .ok_or("the debug record has no cursor (M4-T05 S5a ruling Q10)")?,
            legacy: record["legacy_anchor"]
                .as_str()
                .ok_or("the debug record has no legacy_anchor (ruling Q10)")?
                .to_owned(),
            block: record["block"]
                .as_str()
                .ok_or("the debug record has no block anchor (ruling Q10)")?
                .to_owned(),
            offset: record["block_offset"]
                .as_u64()
                .ok_or("the debug record has no block offset (ruling Q10)")?,
        })
    }

    /// The editor part only: a selection moves the block anchor by design.
    fn editor(&self) -> (String, u64, String) {
        (self.draft.clone(), self.cursor, self.legacy.clone())
    }
}

/// The client in its PTY. `hoh` is stopped before its PTY is closed.
struct Tui {
    hoh: Option<pty::Hoh>,
    pty: Pty,
    baseline: String,
    record: PathBuf,
    /// How much had been written to the terminal at the end of each [`Tui::fence`].
    fences: Vec<usize>,
}

impl Tui {
    fn hoh(&self) -> R<&pty::Hoh> {
        Ok(self.hoh.as_ref().ok_or("hoh")?)
    }

    fn record(&self) -> R<Value> {
        let end = Instant::now() + WAIT;
        loop {
            match std::fs::read(&self.record)
                .map_err(|e| e.to_string())
                .and_then(|b| serde_json::from_slice::<Value>(&b).map_err(|e| e.to_string()))
            {
                Ok(value) => return Ok(value),
                Err(error) if Instant::now() > end => {
                    return Err(format!("debug record: {error}").into());
                }
                Err(_) => std::thread::sleep(Duration::from_millis(10)),
            }
        }
    }

    fn kept(&self) -> R<Kept> {
        Kept::of(&self.record()?)
    }

    fn layers(&self) -> R<Vec<String>> {
        Ok(self.record()?["block_layers"]
            .as_array()
            .ok_or("the debug record has no block_layers (ruling Q10)")?
            .iter()
            .filter_map(|v| v.as_str().map(str::to_owned))
            .collect())
    }

    fn screen(&self) -> R<String> {
        pty::snapshot(&self.pty.output(), ROWS, COLS)
    }

    fn screen_until(&self, what: &str, until: impl Fn(&str) -> bool) -> R<String> {
        pty::screen_until(&self.pty, ROWS, COLS, LOAD, |s| until(s)).map_err(|error| {
            let now = self.screen().unwrap_or_default();
            format!("{what}: {error}\nnow:\n{now}").into()
        })
    }

    /// A new frame after everything typed was read: SIGWINCH redraws and the record is written again after the draw.
    fn fence(&mut self) -> R {
        pty::in_poll(self.hoh()?, WAIT)?;
        let before = pty::published(&self.record);
        pty::signal(self.hoh()?, Signal::WINCH)?;
        let end = Instant::now() + WAIT;
        loop {
            let after = pty::published(&self.record);
            if after.is_some() && after != before {
                break;
            }
            if Instant::now() > end {
                return Err("S5a frame barrier timeout".into());
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        pty::in_poll(self.hoh()?, WAIT)?;
        // Same gap as the keyboard fence: the record is published before the reader drains
        // the bytes after SHOW_CURSOR (FLAKE-70).
        self.pty.drained(WAIT)?;
        self.fences.push(self.pty.output().len());
        Ok(())
    }

    /// Type `bytes`, wait until `hoh` read them, then the next frame.
    fn key(&mut self, bytes: &[u8]) -> R {
        let hoh = self.hoh.take().ok_or("hoh")?;
        let sent = self.pty.send_and_wait_until_read(&hoh, bytes, WAIT);
        self.hoh = Some(hoh);
        sent?;
        self.fence()
    }

    /// Esc on its own: the decoder takes it as Esc once no byte follows it; the next frame after that.
    fn esc(&mut self, layers_after: usize) -> R {
        self.pty.send(ESC)?;
        let end = Instant::now() + LOAD;
        while self.layers()?.len() != layers_after {
            if Instant::now() > end {
                return Err(format!(
                    "Esc did not leave {layers_after} block layers: {:?}",
                    self.layers()?
                )
                .into());
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        self.fence()
    }

    /// How many block reads, resolutions and copies have finished (the debug record's `block_settled`).
    fn settled(&self) -> R<u64> {
        Ok(self.record()?["block_settled"]
            .as_u64()
            .ok_or("the debug record has no block_settled (DC-T05S5A-FIX1 rule 8)")?)
    }

    /// Completion evidence that does not read the screen (DC-T05S5A-FIX1 rule 8): a read, resolution or copy finished
    /// after `since`, and the selected block's load is `state` when one is named (`failed`, `loaded`).
    fn settle(&mut self, since: u64, state: Option<&str>) -> R {
        let end = Instant::now() + LOAD;
        loop {
            let record = self.record()?;
            let count = record["block_settled"]
                .as_u64()
                .ok_or("the debug record has no block_settled (DC-T05S5A-FIX1 rule 8)")?;
            let load = record["block_load"]
                .as_str()
                .ok_or("the debug record has no block_load (DC-T05S5A-FIX1 rule 8)")?;
            if count > since && state.is_none_or(|state| state == load) {
                return self.fence();
            }
            if Instant::now() > end {
                return Err(format!("no block settled {state:?} after {since}: {record}").into());
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// `want` equals the record of the next frame (the S4 201 comparison). It runs before any error text is read.
    fn same(&mut self, want: &Kept, what: &str) -> R {
        self.fence()?;
        assert_eq!(&self.kept()?, want, "{what}: draft, cursor and anchors");
        Ok(())
    }

    /// Up/Down until `id` is the selected block. The editor is never touched (only the block anchor moves).
    fn select(&mut self, id: &str) -> R {
        let editor = self.kept()?.editor();
        for direction in [DOWN, UP] {
            for _ in 0..200 {
                let now = self.kept()?.block;
                if now == id {
                    assert_eq!(
                        self.kept()?.editor(),
                        editor,
                        "a selection keeps the editor"
                    );
                    return Ok(());
                }
                self.key(direction)?;
                if self.kept()?.block == now && !now.is_empty() {
                    break;
                }
            }
        }
        Err(format!("block {id} not reached by Up/Down: {}", self.screen()?).into())
    }

    /// The draft `甲乙` with its cursor between the two, then the list focus.
    fn draft_and_list(&mut self) -> R<Kept> {
        self.pty.send("甲乙".as_bytes())?;
        self.screen_until("the draft", |s| s.contains("甲乙"))?;
        self.key(LEFT)?;
        let kept = self.kept()?;
        assert_eq!((kept.draft.as_str(), kept.cursor), ("甲乙", 3), "{kept:?}");
        self.key(b"\t")?;
        assert_eq!(
            self.kept()?.editor(),
            kept.editor(),
            "the list focus keeps the editor"
        );
        Ok(kept)
    }

    /// Detach: Ctrl+C clears the draft (the first one, decision 35), the next opens the menu, Enter on "脱离"; the
    /// exit code once `hoh` ended, with the terminal attributes as before.
    fn detach(mut self) -> R<Option<i32>> {
        self.pty.send(b"\x03")?;
        let end = Instant::now() + WAIT;
        while !self.record()?["draft"].as_str().is_some_and(str::is_empty) {
            if Instant::now() > end {
                return Err("the first Ctrl+C did not clear the draft".into());
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        self.fence()?;
        let from = self.pty.output().len();
        self.pty.send(b"\x03")?;
        self.pty.wait_for("脱离", from, WAIT)?;
        self.pty.send(b"\r")?;
        let mut hoh = self.hoh.take().ok_or("hoh")?;
        let status = exit_within(&mut hoh, WAIT)?;
        self.pty.drained(WAIT)?;
        assert_eq!(self.pty.stty()?, self.baseline, "terminal attributes");
        Ok(status.code())
    }
}

/// Whether `line` is an event row (`#<seq> <kind>`, or an assistant's `助手 <role> · #<seq> ...`).
fn event_row(line: &str) -> bool {
    let t = line.trim_start().trim_start_matches("> ");
    let numbered = |s: &str| {
        s.strip_prefix('#')
            .is_some_and(|rest| rest.starts_with(|c: char| c.is_ascii_digit()))
    };
    numbered(t) || (t.starts_with("助手 ") && t.contains(" · #"))
}

/// The rows of a block's expansion on `screen`: after its header, up to the next event row or test row (at most one
/// pane).
fn expansion<'a>(screen: &'a str, header: &str) -> Vec<&'a str> {
    let mut lines = screen.lines().skip_while(|l| !l.contains(header));
    if lines.next().is_none() {
        return Vec::new();
    }
    lines
        .take_while(|l| !event_row(l) && !test_row(l))
        .take(20)
        .collect()
}

/// Whether `line` is a check's test block row under its evidence row (`测试 <evidence> · <check> · <outcome>`, M4-T05
/// S5b-1, DC-T05-KINDS r4): another block's row, never part of the evidence block's expansion.
fn test_row(line: &str) -> bool {
    line.trim_start()
        .trim_start_matches("> ")
        .starts_with("测试 ")
}

/// No OSC (`ESC ]`, C1 0x9D) or DCS (`ESC P`, C1 0x90) anywhere in what the client wrote.
fn no_osc_or_dcs(output: &[u8]) {
    for (at, pair) in output.windows(2).enumerate() {
        assert!(
            pair != b"\x1b]" && pair != b"\x1bP",
            "an OSC or DCS introducer at byte {at}"
        );
    }
    let text = String::from_utf8_lossy(output);
    assert!(
        !text.contains('\u{9d}') && !text.contains('\u{90}'),
        "a C1 OSC or DCS introducer in the output"
    );
}

/// An error view in the block's own rows: its lines for the error, each whole; never `PASS` or an empty body.
fn error_view(rows: &[&str], code: &str) {
    for line in ["  status error", &format!("  error {code}")] {
        one_line(rows, line);
    }
    one_line(rows, "  actions retry return");
    let text = rows.join("\n");
    let detail = |row: &&&str| row.starts_with("  detail ") && row.trim_end().len() > 9;
    assert_eq!(rows.iter().filter(detail).count(), 1, "{text}");
    assert!(!text.contains("PASS"), "{text}");
    assert!(!text.contains("（正文为空）"), "{text}");
}

/// `rows` are `lines` and nothing else, each whole, in this order; rows without text after them are not a line.
fn these_lines(rows: &[&str], lines: &[String]) {
    if let Err(why) = are_lines(rows, lines) {
        panic!("{why}");
    }
}

/// Whether `rows` are [`these_lines`], or why not.
fn are_lines(rows: &[&str], lines: &[String]) -> Result<(), String> {
    let mut at = 0;
    for line in lines {
        let taken = pty::wrapped(&rows[at..], line, usize::from(COLS))
            .ok_or_else(|| format!("row {at} does not begin {line:?}:\n{}", rows.join("\n")))?;
        at += taken;
    }
    if rows[at..].iter().all(|row| row.trim().is_empty()) {
        return Ok(());
    }
    Err(format!(
        "more than its lines, from row {at}:\n{}",
        rows.join("\n")
    ))
}

/// The error view on every one of `frames` (each with the byte it ended before). Each of `spans` is from the byte by when
/// the client had taken a failed answer in to the byte before the next key, with the title the block has then: on every
/// frame of it the block is open under that title, and its rows are the title, `lines` and nothing else. Between two
/// spans the key's own work is under way: the block has that view still, or already, or it is read again (`reading`,
/// whole too). Before the first one it is not open, is read, or has that view. How many error views of each title.
fn error_on_frames(
    frames: &[(usize, String)],
    spans: &[(usize, usize, usize)],
    titles: [&str; 2],
    (lines, reading): (&[String], &[String]),
) -> R<[usize; 2]> {
    let last = spans.last().ok_or("no span")?.1;
    let mut judged = [0, 0];
    for (at, (drawn, frame)) in frames.iter().enumerate() {
        if *drawn > last {
            break;
        }
        let first = *drawn < spans[0].0;
        let rows = titles.map(|title| block_rows(frame, title));
        let open = match rows.each_ref().map(|rows| rows.is_empty()) {
            [true, true] if first => continue,
            [false, true] => 0,
            [true, false] => 1,
            _ => return Err(format!("frame {at}: the block is not open once:\n{frame}").into()),
        };
        let is = |lines: &[String]| {
            let mut own = vec![titles[open].to_owned()];
            own.extend(lines.iter().cloned());
            are_lines(&rows[open], &own).map_err(|why| format!("frame {at}: {why}"))
        };
        let within = spans
            .iter()
            .find(|(from, to, _)| from <= drawn && drawn <= to);
        match within {
            Some((_, _, title)) if *title != open => {
                return Err(format!("frame {at}: not under its title:\n{frame}").into());
            }
            Some(_) => is(lines)?,
            None => {
                let reads =
                    |row: &&str| row.trim_start().starts_with("读取中") || row.contains("解析中");
                if first && rows[open].iter().any(reads) || is(reading).is_ok() {
                    continue;
                }
                is(lines)?;
            }
        }
        judged[open] += 1;
    }
    Ok(judged)
}

/// The judge of every error view as it stood at 02d22bb92 (there a loop in [`unreadable_check`]), called beside
/// [`error_on_frames`]: a frame has to pass both (T04GA-R-350). It panics at the first frame that says `status error` and is
/// not that view whole; how many error views of each title.
fn error_on_frames_02d22bb92(
    frames: Vec<(usize, String)>,
    [expanded, full]: [String; 2],
    wrong: &[String],
) -> [usize; 2] {
    let mut judged = [0, 0];
    for (_, frame) in frames {
        for (title, judged) in [&expanded, &full].into_iter().zip(&mut judged) {
            let shown = block_rows(&frame, title);
            if shown.iter().any(|row| row.contains("status error")) {
                *judged += 1;
                let mut lines = vec![title.clone()];
                lines.extend(wrong.iter().cloned());
                these_lines(&shown, &lines);
            }
        }
    }
    judged
}

/// Both judges of the error view, the one of 02d22bb92 beside the present one: what either refuses is refused
/// (T04GA-R-350).
fn error_on_every_frame(
    frames: &[(usize, String)],
    spans: &[(usize, usize, usize)],
    titles: [&String; 2],
    (lines, reading): (&[String], &[String]),
) -> R<[usize; 2]> {
    let before = error_on_frames_02d22bb92(frames.to_vec(), titles.map(String::clone), lines);
    if before[0] <= 1 || before[1] == 0 {
        return Err(format!("{before:?} error views").into());
    }
    error_on_frames(frames, spans, titles.map(String::as_str), (lines, reading))
}

/// [`error_on_frames`]: a frame of the interval that hides the error's own line, or says an outcome, is judged as every
/// other (T04GA-R-254).
#[test]
fn an_error_view_is_whole_on_every_frame_until_the_retry() -> R {
    const TITLES: [&str; 2] = ["  展开 test T · Space 折叠", "全屏 test T · Esc 返回"];
    let lines = ["  evidence E", "  status error", "  error 404 GONE"].map(str::to_owned);
    let read = ["  evidence E，PASS", "  读取中 0/7 字节"].map(str::to_owned);
    let view = |title: usize, lines: &[String]| {
        format!(
            "HoH\n{}\n{}\n BUILD │ H43 │ other\n> draft",
            TITLES[title],
            lines.join("\n")
        )
    };
    let whole = |title| view(title, &lines);
    // Read, failed at 3, in full screen (and read again) from 7, failed again at 9, expanded again from 10.
    let frames_of = |changed: usize, other: &str| -> Vec<(usize, String)> {
        let mut all = vec![
            "HoH\n BUILD │ H43 │ other\n> draft".to_owned(),
            view(0, &["  读取中…".to_owned()]),
            whole(0),
            whole(0),
            whole(0),
            whole(0),
            whole(0),
            view(1, &read),
            whole(1),
            whole(1),
            whole(0),
            // Asked for again: this one is past the last interval.
            view(0, &read),
        ];
        all[changed] = other.to_owned();
        all.into_iter().enumerate().collect()
    };
    let spans = [(3, 6, 0), (9, 9, 1), (10, 10, 0)];
    let judged = |changed: usize, other: &str| {
        error_on_frames(&frames_of(changed, other), &spans, TITLES, (&lines, &read))
    };
    assert_eq!(judged(4, &whole(0))?, [6, 2]);
    assert_eq!(judged(7, &whole(1))?, [6, 3]);
    for wrong in [
        whole(0).replace("status error", "status error PASS"),
        // The reviewer's: the 404 stays and the state is a success.
        whole(0).replace("status error", "status PASS"),
        whole(0).replace("  status error\n", ""),
        whole(0).replace("  evidence E", "  evidence E，PASS"),
        whole(0).replace("展开", "收起"),
        view(0, &["  读取中…".to_owned()]),
        view(0, &read),
        whole(1),
    ] {
        assert!(judged(4, &wrong).is_err(), "passed:\n{wrong}");
    }
    for wrong in [
        // While it is read again: neither that view nor the error's.
        view(1, &read[..1]),
        view(1, &read).replace("PASS", "FAIL"),
        whole(1).replace("status error", "status PASS"),
        "HoH\n BUILD │ H43 │ other\n> draft".to_owned(),
    ] {
        assert!(judged(7, &wrong).is_err(), "passed:\n{wrong}");
    }
    assert!(
        judged(9, &view(1, &read)).is_err(),
        "read again after its answer"
    );
    // Beside the judge of 02d22bb92, which panics: the first error frame, before its answer is known to be taken in, that
    // still says it reads (T04GA-R-350).
    let both = |other: &str| {
        let frames = frames_of(1, other);
        let titles = TITLES.map(str::to_owned);
        std::panic::catch_unwind(|| {
            error_on_every_frame(&frames, &spans, titles.each_ref(), (&lines, &read))
                .map_err(|why| why.to_string())
        })
        .unwrap_or_else(|_| Err("refused by the judge of 02d22bb92".to_owned()))
    };
    assert_eq!(both(&whole(0))?, [7, 2]);
    for more in ["  读取中…", "  detail 解析中失败"] {
        let wrong = whole(0).replace("  error 404 GONE", &format!("  error 404 GONE\n{more}"));
        assert!(both(&wrong).is_err(), "passed:\n{wrong}");
    }
    Ok(())
}

/// Restores an object file's bytes and mode when a step ends.
struct Object {
    path: PathBuf,
    bytes: Vec<u8>,
    mode: u32,
}

impl Object {
    fn of(path: PathBuf) -> R<Object> {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = std::fs::metadata(&path)?.permissions().mode();
        let bytes = std::fs::read(&path)?;
        Ok(Object { path, bytes, mode })
    }

    fn remove(&self) -> R {
        std::fs::remove_file(&self.path)?;
        Ok(())
    }

    fn put(&self, bytes: &[u8]) -> R {
        use std::os::unix::fs::PermissionsExt as _;
        let _ = std::fs::remove_file(&self.path);
        std::fs::write(&self.path, bytes)?;
        std::fs::set_permissions(&self.path, std::fs::Permissions::from_mode(self.mode))?;
        Ok(())
    }

    fn chmod(&self, mode: u32) -> R {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&self.path, std::fs::Permissions::from_mode(mode))?;
        Ok(())
    }
}

impl Drop for Object {
    fn drop(&mut self) {
        let _ = self.put(&self.bytes.clone());
    }
}

/// AC-012-03: a public block whose sealed object is missing (404), holds other bytes (409) or cannot be read (503,
/// permission), and an evidence block read while the real host's UI index rebuilds (503 DB_BUSY from its evidence
/// route), are each shown in the block itself with the code, the reason and `retry return`; a retry while the fault
/// holds fails again, after it is removed it loads; Esc returns one layer; a block whose read failed keeps its error
/// rows when another block is selected (LOW7-R-107). The draft, its cursor and both anchors never change (S4 201).
#[test]
fn test_012_03_error_views_open_retry_return() -> R {
    let fixture = Fixture::new("mouse = false\n")?;
    let (other, _) = fixture.block_of("public.message")?;
    let (evidence, _) = fixture.block_of("evidence.recorded")?;
    let text = big_text();
    let (failing, _) = fixture.part("big", 0, 0, &text, false)?;
    let event = fixture
        .events()?
        .into_iter()
        .rev()
        .find(|e| e.kind == "public.message")
        .ok_or("the message")?;
    let sha = event.payload["refs"][0]["sha256"]
        .as_str()
        .ok_or("the sealed segment")?
        .to_owned();
    let object = Object::of(fixture.object(&sha))?;
    let before = fixture.host()?.commands_posted();
    let mut tui = fixture.open("errors")?;
    tui.draft_and_list()?;
    tui.select(&failing)?;
    let header = format!("展开 message {failing}");
    // The block read once and its anchor moved to a non-zero offset (S4 201), then a newer version of it (its next
    // part): the body is read again on the next open, and that read meets the faults below.
    tui.key(b"\r")?;
    tui.screen_until("the body", |s| s.contains("第00000行"))?;
    tui.key(b"\x1b[6~")?;
    tui.screen_until("the next page", |s| !s.contains("第00000行"))?;
    let kept = tui.kept()?;
    assert_eq!(kept.block, failing);
    assert!(kept.offset > 0, "{kept:?}");
    let (again, part_seq) = fixture.part("big", 1, text.len() as u64, "第二段 tail\n", true)?;
    assert_eq!(again, failing, "one block, a newer version");
    tui.screen_until("the newer version", |s| {
        row_of(s, part_seq, "public.message").is_some()
    })?;
    tui.same(&kept, "after the newer version")?;

    // 404: the object file is gone. The read's end is waited for in the debug record and the Kept proof comes before
    // any error text is read (DC-T05S5A-FIX1 rule 8).
    object.remove()?;
    let since = tui.settled()?;
    tui.key(b"\r")?;
    tui.settle(since, Some("failed"))?;
    tui.same(&kept, "after the 404")?;
    tui.screen_until("404 in the block", |s| {
        s.contains("error 404 ARTIFACT_NOT_FOUND")
    })?;
    assert_eq!(tui.layers()?, ["expand"]);
    error_view(
        &expansion(&tui.screen()?, &header),
        "404 ARTIFACT_NOT_FOUND",
    );
    // A retry while it is still gone fails again, in place.
    let since = tui.settled()?;
    tui.key(b"\r")?;
    tui.settle(since, Some("failed"))?;
    tui.same(&kept, "after the second 404")?;
    tui.screen_until("404 again", |s| s.contains("error 404 ARTIFACT_NOT_FOUND"))?;

    // 409: other bytes under the digest's name.
    object.put(b"not the sealed bytes\n")?;
    let since = tui.settled()?;
    tui.key(b"\r")?;
    tui.settle(since, Some("failed"))?;
    tui.same(&kept, "after the 409")?;
    tui.screen_until("409 in the block", |s| {
        s.contains("error 409 ARTIFACT_INVALID")
    })?;
    error_view(&expansion(&tui.screen()?, &header), "409 ARTIFACT_INVALID");

    // 503: the right bytes, unreadable.
    object.put(&object.bytes)?;
    object.chmod(0)?;
    let since = tui.settled()?;
    tui.key(b"\r")?;
    tui.settle(since, Some("failed"))?;
    tui.same(&kept, "after the 503")?;
    tui.screen_until("503 in the block", |s| {
        s.contains("error 503 ARTIFACT_UNREADABLE")
    })?;
    let unreadable = tui.screen()?;
    error_view(&expansion(&unreadable, &header), "503 ARTIFACT_UNREADABLE");
    one_line(
        &expansion(&unreadable, &header),
        "  detail HTTP 503 ARTIFACT_UNREADABLE (permission)",
    );
    // LOW7-R-107: selecting another block leaves this one's error rows on screen. Selecting it again starts its
    // anchor at grapheme 0 (S1 `select_id`, a selection of another block), so only the editor and the block
    // identity are compared; the error steps above ran at the non-zero offset.
    tui.select(&other)?;
    error_view(
        &expansion(&tui.screen()?, &header),
        "503 ARTIFACT_UNREADABLE",
    );
    tui.select(&failing)?;
    let back = tui.kept()?;
    assert_eq!(
        (back.editor(), back.block.as_str()),
        (kept.editor(), failing.as_str()),
        "back on the failed block"
    );
    let kept = back;

    // The fault removed: the retry loads the body, and the error rows are gone.
    object.chmod(object.mode)?;
    let since = tui.settled()?;
    tui.key(b"\r")?;
    tui.settle(since, Some("loaded"))?;
    tui.same(&kept, "after the load")?;
    let loaded = tui.screen_until("the body after the retry", |s| {
        expansion(s, &header)
            .iter()
            .any(|l| l.contains("第00000行"))
    })?;
    assert!(
        !expansion(&loaded, &header)
            .join("\n")
            .contains("status error"),
        "{loaded}"
    );
    // Esc returns exactly one layer: the expansion; the list keeps the focus and the block its selection.
    tui.esc(0)?;
    tui.same(&kept, "after Esc")?;

    // 503 DB_BUSY from the real host's evidence route while its UI index rebuilds (ruling Q13).
    let rebuilding = fixture.rebuilding()?;
    tui.select(&evidence)?;
    let busy_kept = tui.kept()?;
    let since = tui.settled()?;
    tui.key(b"\r")?;
    tui.settle(since, Some("failed"))?;
    tui.same(&busy_kept, "after the DB_BUSY")?;
    tui.screen_until("503 DB_BUSY in the block", |s| {
        s.contains("error 503 DB_BUSY")
    })?;
    let busy_header = format!("展开 evidence {evidence}");
    let busy = tui.screen()?;
    error_view(&expansion(&busy, &busy_header), "503 DB_BUSY");
    assert!(
        expansion(&busy, &busy_header)
            .join("\n")
            .contains("index_rebuilding"),
        "the reason is shown:\n{busy}"
    );
    let since = tui.settled()?;
    tui.key(b"\r")?;
    tui.settle(since, Some("failed"))?;
    tui.same(&busy_kept, "after the second DB_BUSY")?;
    tui.screen_until("DB_BUSY again", |s| s.contains("error 503 DB_BUSY"))?;
    fixture.rebuilt(rebuilding)?;
    // The very next Enter loads it, with nothing left of the DB_BUSY.
    let since = tui.settled()?;
    tui.key(b"\r")?;
    tui.settle(since, Some("loaded"))?;
    tui.same(&busy_kept, "after the rebuild")?;
    let seeded = fixture.seeded()?;
    let items = fixture.evidence()?;
    let record = record_object(&items, &seeded.evidence)?;
    evidence_loaded(&mut tui, &busy_kept, record, seeded)?;
    no_osc_or_dcs(&tui.pty.output());
    assert_eq!(tui.detach()?, Some(0));

    // The evidence's own file (its execution.json) gone, then with other bytes: 404 and 409 in the evidence block, on a
    // retry in place, and on opening it again after Esc. A client of its own: the one above holds the record's bytes.
    let mut tui = fixture.open("errors-evidence")?;
    tui.draft_and_list()?;
    tui.select(&evidence)?;
    let kept = tui.kept()?;
    let file = Object::of(fixture.object(record["sha256"].as_str().ok_or("record sha256")?))?;
    for (code, bytes) in [
        ("404 ARTIFACT_NOT_FOUND", None),
        (
            "409 ARTIFACT_INVALID",
            Some(b"not the evidence\n".as_slice()),
        ),
    ] {
        match bytes {
            None => file.remove()?,
            Some(bytes) => file.put(bytes)?,
        }
        for reopened in [false, true] {
            if reopened {
                tui.esc(0)?;
                tui.same(&kept, "after Esc from the evidence's error")?;
            }
            let since = tui.settled()?;
            tui.key(b"\r")?;
            tui.settle(since, Some("failed"))?;
            tui.same(&kept, &format!("after the evidence's {code}"))?;
            let shown = tui.screen_until("the evidence's error in the block", |s| {
                s.contains(&format!("error {code}"))
            })?;
            assert_eq!(tui.layers()?, ["expand"]);
            let own = expansion(&shown, &busy_header);
            error_view(&own, code);
            // Kind and check stand alone on their row, which ends there.
            one_line(&own, "  kind check，check unit");
        }
    }
    file.put(&file.bytes)?;
    let since = tui.settled()?;
    tui.key(b"\r")?;
    tui.settle(since, Some("loaded"))?;
    tui.same(&kept, "after the evidence's file is back")?;
    evidence_loaded(&mut tui, &kept, record, seeded)?;
    tui.esc(0)?;

    // A check's test block, its stdout.log gone: the same rule for its lines that say an outcome. The second check is
    // INVALID for the ids it recorded, which it names as they are, with their blanks.
    // (`unit` prints nothing, and an empty file is not read: checks that print some bytes.)
    unreadable_check(
        &fixture,
        &mut tui,
        "prints",
        &[("TEST-901-01", "PASS")],
        "PASS",
    )?;
    unreadable_check(
        &fixture,
        &mut tui,
        "ids",
        &[("TEST-901-01 条目", "PASS"), ("TEST-901-02 second", "PASS")],
        "INVALID",
    )?;

    assert_eq!(
        fixture.host()?.commands_posted(),
        before,
        "block reads never post"
    );
    no_osc_or_dcs(&tui.pty.output());
    assert_eq!(tui.detach()?, Some(0));
    Ok(())
}

/// The check `id` run with `observed` recorded, and its test block with its stdout gone: the whole block, title included,
/// expanded and in full screen, is the check's own lines without an outcome and the error's. With the file back the next
/// Enter shows them with every outcome that was recorded.
fn unreadable_check(
    fixture: &Fixture,
    tui: &mut Tui,
    id: &str,
    observed: &[(&str, &str)],
    outcome: &str,
) -> R {
    let records: Vec<String> = observed
        .iter()
        .map(|(test, status)| {
            let record =
                json!({"schema_version": "1.0", "test_id": test, "name": id, "status": status});
            format!("'{record}'")
        })
        .collect();
    let checked = ioracle::run_check(
        fixture,
        id,
        &format!(
            "echo {id}; printf '%s\\n' {} > \"$HOH_EVIDENCE_DIR/test-results.jsonl\"",
            records.join(" ")
        ),
        outcome,
    )?;
    let block = format!("entity:test:{checked}");
    let check = fixture
        .events()?
        .into_iter()
        .find(|e| e.kind == "evidence.recorded" && e.payload["evidence_id"] == checked)
        .ok_or("the check's event")?;
    let candidate = check.payload["candidate_id"].as_str().ok_or("candidate")?;
    let stdout = format!("{id}\n");
    let output = Object::of(fixture.object(&sha256(stdout.as_bytes())))?;
    tui.screen_until("the check's row", |s| {
        row_of(s, check.seq, "evidence.recorded").is_some()
    })?;
    // Its lines with and without what they say as an outcome.
    let own = |outcomes: bool| -> R<Vec<String>> {
        let said = |line: String, joint: &str, outcome: &str| {
            if outcomes {
                format!("{line}{joint}{outcome}")
            } else {
                line
            }
        };
        let mut lines = vec![
            format!("  正文 stdout.log（{} 字节）", stdout.len()),
            said(
                format!("  evidence {checked}，candidate {candidate}，check {id}"),
                "，",
                outcome,
            ),
        ];
        for file in check.payload["artifacts"].as_array().ok_or("artifacts")? {
            let field = |name: &str| file[name].as_str().unwrap_or_default().to_owned();
            lines.push(format!(
                "  引用 {} {} {} 字节 sha256 {}",
                field("name"),
                field("kind"),
                file["bytes"],
                field("sha256")
            ));
        }
        for (test, status) in observed {
            lines.push(said(format!("  观测 {test}"), " ", status));
        }
        Ok(lines)
    };
    output.remove()?;
    tui.select(&block)?;
    let kept = tui.kept()?;
    let since = tui.settled()?;
    let from = tui.pty.output().len();
    tui.key(b"\r")?;
    tui.settle(since, Some("failed"))?;
    let mut spans = vec![(tui.pty.output().len(), 0, 0)];
    tui.same(&kept, "after the test's 404")?;
    let expanded = format!("  展开 test {block} · Space 折叠 · Esc 返回");
    let full = format!("全屏 test {block} · Esc 返回");
    let mut wrong = own(false)?;
    wrong.extend(
        [
            &format!("  block {block}"),
            "  status error",
            "  error 404 ARTIFACT_NOT_FOUND",
            "  detail HTTP 404 ARTIFACT_NOT_FOUND (missing_file)",
            "  actions retry return",
        ]
        .map(str::to_owned),
    );
    for title in [&expanded, &full] {
        if title == &full {
            // In full screen the body is asked for again, and is still gone.
            spans[0].1 = tui.pty.output().len();
            let since = tui.settled()?;
            tui.key(b"f")?;
            tui.settle(since, Some("failed"))?;
            spans.push((tui.pty.output().len(), 0, 1));
        }
        let shown = tui.screen_until("the test's error", |s| {
            block_rows(s, title)
                .iter()
                .any(|l| l.contains("error 404 ARTIFACT_NOT_FOUND"))
        })?;
        let mut lines = vec![title.clone()];
        lines.extend(wrong.iter().cloned());
        these_lines(&block_rows(&shown, title), &lines);
    }
    // And so is it on every frame until the body is asked for again, not on these two alone.
    spans[1].1 = tui.pty.output().len();
    tui.esc(1)?;
    let back = tui.pty.output().len();
    tui.fence()?;
    let output_now = tui.pty.output();
    spans.push((back, output_now.len(), 0));
    let mut reading = own(true)?;
    reading.push(format!("  读取中 0/{} 字节", stdout.len()));
    let judged = error_on_every_frame(
        &pty::frames_at(&output_now, from, ROWS, COLS)?,
        &spans,
        [&expanded, &full],
        (&wrong, &reading),
    )?;
    assert!(judged[0] > 1 && judged[1] > 0, "{judged:?} error views");
    output.put(&output.bytes)?;
    let since = tui.settled()?;
    tui.key(b"\r")?;
    tui.settle(since, Some("loaded"))?;
    tui.same(&kept, "after the test's file is back")?;
    let shown = tui.screen_until("the test's body in the block", |s| {
        let rows = block_rows(s, &expanded);
        !rows.is_empty() && rows.iter().all(|l| !l.contains("status error"))
    })?;
    let mut lines = vec![expanded.clone()];
    lines.extend(own(true)?);
    lines.push(format!("  {id}"));
    these_lines(&block_rows(&shown, &expanded), &lines);
    tui.esc(0)
}

/// The rows of the block titled `title` on `screen`, its title's row first, up to the next block's row, the status line
/// or the input row.
fn block_rows<'a>(screen: &'a str, title: &str) -> Vec<&'a str> {
    let header = title.split(" · ").next().unwrap_or(title);
    screen
        .lines()
        .skip_while(|row| !row.starts_with(header))
        .enumerate()
        .take_while(|(at, row)| {
            *at == 0
                || !event_row(row)
                    && !test_row(row)
                    && !row.starts_with("> ")
                    && snapshot_watermark(row).is_none()
        })
        .map(|(_, row)| row)
        .collect()
}

/// `want` is one of a block's own lines, whole, once: from a row's first cell over the rows it was wrapped into, with
/// its blanks as they are ([`pty::wrapped`]), and nothing follows it on its last one.
fn one_line(rows: &[&str], want: &str) {
    let found = (0..rows.len())
        .filter(|&from| pty::wrapped(&rows[from..], want, usize::from(COLS)).is_some())
        .count();
    assert_eq!(found, 1, "one line is {want:?}:\n{}", rows.join("\n"));
}

/// The evidence read: its identity, its outcome as it was recorded and its record, in the expansion and in full screen,
/// and nothing of an error.
fn evidence_loaded(tui: &mut Tui, kept: &Kept, record: &Value, seeded: &Seeded) -> R {
    let screen = tui.screen()?;
    let rows = record_rows(tui, kept, record, &seeded.evidence)?;
    let full: Vec<&str> = rows.lines().collect();
    one_line(&full, &format!("  candidate {}", seeded.candidate));
    one_line(
        &full,
        &format!("  evidence {}  state current (current)", seeded.evidence),
    );
    assert!(!rows.contains("status error"), "{rows}");
    // The expansion's own header can be above the list's viewport ([`record_rows`]): the list's rows as they are.
    for own in [screen.lines().collect::<Vec<_>>(), rows.lines().collect()] {
        one_line(&own, "  kind check，check unit，PASS");
        // Nothing is left of the refusals before it.
        for code in ["DB_BUSY", "ARTIFACT_NOT_FOUND", "ARTIFACT_INVALID"] {
            assert!(
                own.iter().all(|row| !row.contains(code)),
                "{code} is still said: {own:#?}"
            );
        }
    }
    Ok(())
}

fn record_object<'a>(items: &'a [Value], evidence: &str) -> R<&'a Value> {
    let item = items
        .iter()
        .find(|i| i["evidence_id"] == evidence)
        .ok_or("evidence item")?;
    Ok(&item["artifact"])
}

/// The 12 body rows can push the start of the identity above the 32x120 list viewport. Check the
/// bound record in the list, then read its entire identity and JSON together in the same block.
fn record_rows(tui: &mut Tui, kept: &Kept, record: &Value, evidence: &str) -> R<String> {
    const JSON: &str = r#""schema_version": "1.1""#;
    let record_id = format!(r#""record_id": "{evidence}""#);
    let id = record["artifact_id"].as_str().ok_or("artifact id")?;
    let sha = record["sha256"].as_str().ok_or("record sha256")?;
    let bytes = record["bytes"].as_u64().ok_or("record bytes")?;
    let list = tui.screen()?;
    assert!(list.contains(&format!("sha256 {sha}")), "missing {sha}");
    assert!(
        list.contains(JSON) && list.contains(&record_id),
        "expected execution.json for {evidence}, download view: {}",
        list.contains("action download")
    );
    assert!(!list.contains("status error"));
    tui.key(b"f")?;
    tui.same(kept, "in the full-screen evidence record")?;
    let header = format!("全屏 evidence {}", kept.block);
    let shown = tui.screen_until("the full-screen evidence record", |s| s.contains(&header))?;
    let rows = expansion(&shown, &header).join("\n");
    // The full artifact id wraps over multiple rows in a 120-column terminal.
    let full: Vec<&str> = rows.lines().collect();
    for line in [
        format!("  artifact {id}"),
        format!("  sha256 {sha}"),
        format!("  bytes {bytes}"),
    ] {
        one_line(&full, &line);
    }
    assert!(rows.contains(JSON), "{rows}");
    assert!(rows.contains(&record_id), "{rows}");
    assert!(!rows.contains("action download"), "{rows}");
    tui.esc(1)?;
    tui.same(kept, "after returning to the evidence expansion")?;
    Ok(rows)
}

/// Bind a binary record object through the fixture's Store, including the real evidence event
/// and metadata. The MIME deliberately disagrees. No acceptance rows are produced by this fixture.
#[test]
fn test_012_02_evidence_bound_binary_object_shows_metadata_and_zero_marker_bytes() -> R {
    use hoh_core::persistence::{ArtifactRow, Recording, RecordingSource, TextKind};
    use hoh_core::verification::{Outcome, Record, Status};

    const B: &[u8] = b"B\0\xff\x1b]52;c;TWnr1234\x07";
    const SHA: &str = "9de8f34f0a904a22c7fad212445c25d4e88d51f8b883c7c63400664e8b7ad658";
    let fixture = Fixture::new("mouse = false\n")?;
    let items = fixture.evidence()?;
    let original = record_object(&items, &fixture.seeded()?.evidence)?;
    let path = fixture.object(original["sha256"].as_str().ok_or("original record")?);
    let mut record: Record = serde_json::from_slice(&std::fs::read(path)?)?;
    record.record_id = "binary-B".into();
    record.check_id = "binary-fixture".into();
    record.exit_code = 1;
    let sha256 = hoh_core::objects::put(&fixture.root(), B)?;
    assert_eq!(sha256.to_string(), SHA);
    fixture
        .runtime
        .block_on(fixture.host()?.store().record_evidence(Recording {
            record,
            record_object: ArtifactRow {
                path: hoh_core::objects::relative_path(SHA),
                sha256,
                bytes: 19,
                mime: "text/plain".into(),
                kind: "execution".into(),
                name: "execution.json".into(),
                text_kind: Some(TextKind::Binary),
            },
            objects: vec![],
            outcome: Outcome {
                status: Status::Fail,
                reason: None,
            },
            reasons: vec![],
            tree_before: Value::Null,
            tree_after: Value::Null,
            clock: Value::Null,
            observations: vec![],
            rows: vec![],
            integrity: vec![],
            source: RecordingSource::Run,
        }))?;
    let (block, _) = fixture.block_of("evidence.recorded")?;
    let proxy = Proxy::forward(&fixture.root(), "", String::new())?;
    let mut tui = fixture.open("binary")?;
    tui.draft_and_list()?;
    tui.select(&block)?;
    let since = tui.settled()?;
    tui.key(b"\r")?;
    tui.settle(since, None)?;
    let header = format!("展开 evidence {block}");
    let screen = tui.screen_until("the binary evidence view", |s| {
        expansion(s, &header)
            .iter()
            .any(|line| line.contains("action download") || line.contains("status error"))
    })?;
    let rows = expansion(&screen, &header).join("\n");
    let output = tui.pty.output();
    no_osc_or_dcs(&output);
    for marker in [b"\x1b]52;c;TWnr1234\x07".as_slice(), b"TWnr1234"] {
        assert_eq!(
            output
                .windows(marker.len())
                .filter(|w| *w == marker)
                .count(),
            0
        );
    }
    assert_eq!(tui.detach()?, Some(0));
    let log = proxy.log();
    assert!(
        log.iter()
            .any(|r| matches!(r, Seen::Request {line, ..} if line.contains("/evidence?")))
    );
    assert!(
        !log.iter()
            .any(|r| matches!(r, Seen::Request {line, ..} if line.contains("/v1/artifacts/"))),
        "binary evidence requested object bytes: {log:?}\n{rows}"
    );
    assert!(
        rows.split_whitespace()
            .collect::<String>()
            .contains(&format!("artifact{SHA}:.hoh/objects/sha256/9d/{SHA}")),
        "{rows}"
    );
    for line in [
        "evidence binary-B",
        &format!("sha256 {SHA}"),
        "bytes 19",
        "media text/plain",
        "action download",
    ] {
        assert!(rows.contains(line), "missing {line}:\n{rows}");
    }
    assert!(!rows.contains("status error"), "{rows}");
    Ok(())
}

/// AC-012-03: C1's evidence and C2's name the same files; opening C1's block shows C1's candidate and evidence
/// identity, historical, and C1's own object (its sha256 and record text); C2's block shows C2, current, and C2's
/// object.
#[test]
fn test_012_03_c1_is_never_replaced_by_c2() -> R {
    let fixture = Fixture::new("mouse = false\n")?;
    let c1 = fixture.seeded()?.candidate.clone();
    let e1 = fixture.seeded()?.evidence.clone();
    let (c1_block, _) = fixture.block_of("evidence.recorded")?;
    let (c2, e2) = fixture.second_candidate()?;
    let (c2_block, _) = fixture.block_of("evidence.recorded")?;
    assert_ne!(c1_block, c2_block);
    let items = fixture.evidence()?;
    let object1 = record_object(&items, &e1)?;
    let object2 = record_object(&items, &e2)?;
    let a1 = object1["sha256"].as_str().ok_or("C1 sha256")?.to_owned();
    let a2 = object2["sha256"].as_str().ok_or("C2 sha256")?.to_owned();
    assert_ne!(a1, a2);
    // The two evidence events name the same files (one check, the same record layout); only the objects differ.
    let names = |evidence: &str| -> R<Vec<String>> {
        let event = fixture
            .events()?
            .into_iter()
            .find(|e| e.kind == "evidence.recorded" && e.payload["evidence_id"] == evidence)
            .ok_or("evidence event")?;
        let mut names: Vec<String> = event.payload["artifacts"]
            .as_array()
            .ok_or("artifacts")?
            .iter()
            .filter_map(|a| a["name"].as_str().map(str::to_owned))
            .collect();
        names.sort();
        Ok(names)
    };
    let n1 = names(&e1)?;
    assert!(!n1.is_empty());
    assert_eq!(n1, names(&e2)?, "the same evidence file names");
    let mut tui = fixture.open("c1c2")?;
    tui.draft_and_list()?;
    tui.select(&c1_block)?;
    let kept = tui.kept()?;
    let since = tui.settled()?;
    tui.key(b"\r")?;
    tui.settle(since, Some("loaded"))?;
    tui.same(&kept, "after opening C1")?;
    let rows = record_rows(&mut tui, &kept, object1, &e1)?;
    assert!(rows.contains(&format!("candidate {c1}")), "{rows}");
    assert!(rows.contains(&format!("evidence {e1}")), "{rows}");
    assert!(rows.contains("state historical"), "{rows}");
    assert!(
        rows.contains(&format!("sha256 {a1}")),
        "C1's own object:\n{rows}"
    );
    assert!(
        !rows.contains(&c2) && !rows.contains(&e2) && !rows.contains(&a2),
        "{rows}"
    );
    // C2's own block is C2, current.
    tui.esc(0)?;
    tui.select(&c2_block)?;
    let kept2 = tui.kept()?;
    let since = tui.settled()?;
    tui.key(b"\r")?;
    tui.settle(since, Some("loaded"))?;
    tui.same(&kept2, "after opening C2")?;
    let rows2 = record_rows(&mut tui, &kept2, object2, &e2)?;
    assert!(rows2.contains(&format!("candidate {c2}")), "{rows2}");
    assert!(rows2.contains(&format!("evidence {e2}")), "{rows2}");
    assert!(rows2.contains("state current"), "{rows2}");
    assert!(rows2.contains(&format!("sha256 {a2}")), "{rows2}");
    assert_eq!(tui.kept()?.editor(), kept.editor());
    no_osc_or_dcs(&tui.pty.output());
    assert_eq!(tui.detach()?, Some(0));
    Ok(())
}

/// The 65 KiB public text (one sealed segment) for the copy test: Chinese and ASCII lines, 65 * 1024 bytes exactly.
fn big_text() -> String {
    const BYTES: usize = 65 * 1024;
    let mut text = String::new();
    for n in 0.. {
        let line = format!("第{n:05}行 public text 公开正文 line {n}\n");
        // The last line takes what is left, in ASCII after its own words.
        if text.len() + 2 * line.len() > BYTES {
            let left = BYTES - text.len() - line.len();
            text.push_str(line.trim_end());
            text.push_str(&"=".repeat(left));
            text.push('\n');
            break;
        }
        text.push_str(&line);
    }
    assert_eq!(text.len(), BYTES);
    text
}

/// AC-012-03: `y` copies a 65 KiB public message to `.hoh/exports` whole (its bytes and sha256 are the public text's,
/// the receipt is shown); with `.hoh/exports` unwritable the copy fails with no success line and no file; with the
/// ignore rule removed it is refused and `git status` shows nothing new. Draft and anchors never change; no OSC or
/// DCS byte is written.
#[test]
fn test_012_03_copy_65kib_unwritable_dir_and_removed_ignore_rule() -> R {
    use std::os::unix::fs::PermissionsExt as _;
    let fixture = Fixture::new("mouse = false\n")?;
    let text = big_text();
    let (block, _) = fixture.message("big", &text)?;
    let event = fixture
        .events()?
        .into_iter()
        .rev()
        .find(|e| e.kind == "public.message")
        .ok_or("the message")?;
    assert!(
        event.payload["refs"]
            .as_array()
            .is_some_and(|r| r.len() == 1),
        "a 65 KiB message is one sealed segment: {}",
        event.payload
    );
    let mut tui = fixture.open("copy")?;
    tui.draft_and_list()?;
    tui.select(&block)?;
    tui.key(b"\r")?;
    tui.screen_until("the body", |s| s.contains("第00000行"))?;
    // The anchor at a non-zero offset: a copy or a refusal must not move it.
    tui.key(b"\x1b[6~")?;
    tui.screen_until("the next page", |s| !s.contains("第00000行"))?;
    let kept = tui.kept()?;
    assert!(kept.offset > 0, "{kept:?}");

    tui.key(b"y")?;
    let copied = tui.screen_until("the receipt", |s| s.contains("copied to file"))?;
    tui.same(&kept, "after the copy")?;
    let want = sha256(text.as_bytes());
    assert!(copied.contains(&format!("sha256 {want}")), "{copied}");
    assert!(
        copied.contains(&format!("bytes {}", text.len())),
        "{copied}"
    );
    let files = fixture.exports()?;
    assert_eq!(files.len(), 1, "{files:?}");
    let bytes = std::fs::read(&files[0])?;
    assert_eq!(bytes.len(), 66_560, "65 KiB, whole and exactly");
    assert_eq!(sha256(&bytes), want, "the copy is the public plain text");

    // `.hoh/exports` unwritable: no success line, no file.
    let exports = fixture.root().join(".hoh/exports");
    let mode = std::fs::metadata(&exports)?.permissions().mode();
    std::fs::set_permissions(&exports, std::fs::Permissions::from_mode(0o500))?;
    let since = tui.settled()?;
    let settled = (|| -> R {
        tui.key(b"y")?;
        tui.settle(since, None)
    })();
    std::fs::set_permissions(&exports, std::fs::Permissions::from_mode(mode))?;
    settled?;
    tui.same(&kept, "after the unwritable refusal")?;
    let refused = tui.screen_until("the unwritable refusal", |s| s.contains("export failed"))?;
    assert!(!refused.contains("copied to file"), "{refused}");
    assert!(refused.contains("status error"), "{refused}");
    assert_eq!(fixture.exports()?, files, "no new file");

    // The ignore rule removed (the project's `.hoh/` rule, and `.hoh/.gitignore` re-including exports, as S4's
    // library test does): refused, and git sees nothing new under .hoh/exports.
    let gitignore = fixture.root().join(".gitignore");
    let inner = fixture.root().join(".hoh/.gitignore");
    let rules = (std::fs::read(&gitignore)?, std::fs::read(&inner).ok());
    std::fs::write(&gitignore, "home/\n")?;
    std::fs::write(&inner, "*\n!exports\n!exports/**\n")?;
    let status = || -> R<Vec<String>> {
        Ok(fixture
            .project
            .git(&["status", "--porcelain", "-uall"])
            .map_err(|e| e.to_string())?
            .lines()
            .filter(|l| l.contains(".hoh/exports"))
            .map(str::to_owned)
            .collect())
    };
    let before = status()?;
    let since = tui.settled()?;
    let settled = (|| -> R {
        tui.key(b"y")?;
        tui.settle(since, None)
    })();
    let after = status();
    std::fs::write(&gitignore, rules.0)?;
    match rules.1 {
        Some(bytes) => std::fs::write(&inner, bytes)?,
        None => std::fs::remove_file(&inner)?,
    }
    settled?;
    tui.same(&kept, "after the ignore refusal")?;
    let ignored = tui.screen_until("the ignore refusal", |s| {
        s.contains("export failed") && s.contains("ignore")
    })?;
    assert!(!ignored.contains("copied to file"), "{ignored}");
    assert_eq!(after?, before, "git status shows nothing new");
    assert_eq!(fixture.exports()?, files, "no new file");

    no_osc_or_dcs(&tui.pty.output());
    assert_eq!(tui.detach()?, Some(0));
    Ok(())
}

/// DC-T05S5A-MEM G2 (GUARD, MEM-4): `y` on an inline public message (one event, no segment) exports its public text,
/// read again from the host at copy time: the file's bytes and sha256 are the message's; the draft and the anchors stay;
/// no OSC or DCS byte is written.
#[test]
fn s5a_fix2_copy_of_an_inline_message_matches_its_public_text() -> R {
    let fixture = Fixture::new("mouse = false\n")?;
    let text = "内联 inline public text 第一行\nsecond line e\u{301} 结束\n".repeat(40);
    let (block, _) = fixture.message("inline", &text)?;
    let event = fixture
        .events()?
        .into_iter()
        .rev()
        .find(|e| e.kind == "public.message")
        .ok_or("the message")?;
    assert_eq!(
        event.payload["text"].as_str(),
        Some(text.as_str()),
        "an inline message: {}",
        event.payload
    );
    let mut tui = fixture.open("inline-copy")?;
    tui.draft_and_list()?;
    tui.select(&block)?;
    tui.key(b"\r")?;
    tui.screen_until("the body", |s| s.contains("第一行"))?;
    let kept = tui.kept()?;
    tui.key(b"y")?;
    let copied = tui.screen_until("the receipt", |s| s.contains("copied to file"))?;
    tui.same(&kept, "after the copy")?;
    let want = sha256(text.as_bytes());
    assert!(copied.contains(&format!("sha256 {want}")), "{copied}");
    let files = fixture.exports()?;
    assert_eq!(files.len(), 1, "{files:?}");
    assert_eq!(
        std::fs::read(&files[0])?,
        text.as_bytes(),
        "the public text"
    );
    no_osc_or_dcs(&tui.pty.output());
    assert_eq!(tui.detach()?, Some(0));
    Ok(())
}

/// AC-012-03: `ui.clipboard = "osc52"` is refused: at start the product client exits 78 before it draws anything;
/// set while it runs, `y` re-reads it and refuses in place with no file. No OSC or DCS byte in either capture.
#[test]
fn test_012_03_osc52_is_refused_with_zero_osc_or_dcs() -> R {
    let fixture = Fixture::new("mouse = false\nclipboard = \"osc52\"\n")?;
    let pty = Pty::new(ROWS, COLS)?;
    let r1 = fixture.r1()?;
    let mut hoh = spawn_in(&pty, &fixture.root(), &fixture.home, &["attach", &r1], &[])?;
    let status = exit_within(&mut hoh, WAIT)?;
    pty.drained(WAIT)?;
    assert_eq!(
        status.code(),
        Some(78),
        "osc52 at start is a configuration error"
    );
    let output = pty.output();
    no_osc_or_dcs(&output);
    assert!(
        String::from_utf8_lossy(&output).contains("clipboard"),
        "the refusal names the setting: {}",
        String::from_utf8_lossy(&output)
    );
    drop(hoh);

    // Valid at start, osc52 at copy time: refused in place, no file.
    fixture.configure("mouse = false\n")?;
    let (block, _) = fixture.block_of("public.message")?;
    let mut tui = fixture.open("osc52")?;
    tui.draft_and_list()?;
    tui.select(&block)?;
    let kept = tui.kept()?;
    fixture.configure("mouse = false\nclipboard = \"osc52\"\n")?;
    let since = tui.settled()?;
    let settled = (|| -> R {
        tui.key(b"y")?;
        tui.settle(since, None)
    })();
    fixture.configure("mouse = false\n")?;
    settled?;
    tui.same(&kept, "after the osc52 refusal")?;
    let refused = tui.screen_until("the osc52 refusal", |s| s.contains("复制被拒绝"))?;
    assert!(refused.contains("osc52"), "{refused}");
    assert!(!refused.contains("copied to file"), "{refused}");
    assert!(fixture.exports()?.is_empty(), "no file");
    no_osc_or_dcs(&tui.pty.output());
    assert_eq!(tui.detach()?, Some(0));
    Ok(())
}

/// One left press and its release at the 0-based cell (`column`, `row`), as SGR 1006 reports them (1-based).
fn click_at(column: usize, row: usize) -> Vec<u8> {
    let (x, y) = (column + 1, row + 1);
    format!("\x1b[<0;{x};{y}M\x1b[<0;{x};{y}m").into_bytes()
}

/// The screen row of the event row `#<seq> <kind>`.
fn row_of(screen: &str, seq: i64, kind: &str) -> Option<usize> {
    let want = format!("#{seq} {kind}");
    screen.lines().position(|l| l.contains(&want))
}

/// S5a self-test (ADR-014 decision 5 routing rows; not a TEST-012-01 case): through real SGR reports in the
/// application PTY, a click on a Workspace block row selects it and keeps it folded; a double click selects and
/// expands it exactly once, and a second double click keeps the one layer. The draft, its cursor and the Workspace's
/// own anchor are unchanged and nothing is posted.
#[test]
fn s5a_click_selects_a_workspace_block_and_a_double_click_expands_it() -> R {
    let fixture = Fixture::new("mouse = true\n")?;
    let (message, message_seq) = fixture.block_of("public.message")?;
    let (evidence, evidence_seq) = fixture.block_of("evidence.recorded")?;
    let before = fixture.host()?.commands_posted();
    let mut tui = fixture.open("click")?;
    tui.pty.send("甲乙".as_bytes())?;
    tui.screen_until("the draft", |s| s.contains("甲乙"))?;
    tui.key(LEFT)?;
    let editor = tui.kept()?.editor();
    let screen = tui.screen_until("both rows", |s| {
        row_of(s, message_seq, "public.message").is_some()
            && row_of(s, evidence_seq, "evidence.recorded").is_some()
    })?;
    let y = row_of(&screen, message_seq, "public.message").ok_or("message row")?;
    tui.key(&click_at(8, y))?;
    let kept = tui.kept()?;
    assert_eq!(kept.block, message, "a click selects the block");
    assert!(tui.layers()?.is_empty(), "a click keeps it folded");
    assert_eq!(kept.editor(), editor);
    let screen = tui.screen()?;
    let y = row_of(&screen, evidence_seq, "evidence.recorded").ok_or("evidence row")?;
    tui.key(&[click_at(8, y), click_at(8, y)].concat())?;
    assert_eq!(tui.kept()?.block, evidence, "a double click selects");
    assert_eq!(tui.layers()?, ["expand"], "and expands once");
    tui.screen_until("the expansion", |s| {
        s.contains(&format!("展开 evidence {evidence}"))
    })?;
    let screen = tui.screen()?;
    let y = row_of(&screen, evidence_seq, "evidence.recorded").ok_or("evidence row")?;
    tui.key(&[click_at(8, y), click_at(8, y)].concat())?;
    assert_eq!(
        tui.layers()?,
        ["expand"],
        "a second double click keeps one layer"
    );
    assert_eq!(tui.kept()?.editor(), editor, "the editor is untouched");
    assert_eq!(
        fixture.host()?.commands_posted(),
        before,
        "nothing is posted"
    );
    assert_eq!(tui.detach()?, Some(0));
    Ok(())
}

/// The token `host.json` names.
fn host_token(root: &Path) -> R<String> {
    let info: Value = serde_json::from_slice(&std::fs::read(root.join(".hoh/host.json"))?)?;
    Ok(info["token"]
        .as_str()
        .ok_or("host.json has no token")?
        .to_owned())
}

/// Which token a request carried.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Token {
    Old,
    New,
    Other,
}

/// What the proxy saw, in order: a request read from the client (its connection, `METHOD path`, token) and the status
/// the host answered on that connection.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Seen {
    Request {
        conn: usize,
        line: String,
        token: Token,
    },
    Answer {
        conn: usize,
        status: u16,
        /// How much the watched terminal ([`Proxy::watch`]) had been written before the first byte of this answer was
        /// passed on: a frame that ended before that cannot hold it.
        drawn: Option<usize>,
    },
}

/// The 403 fixture's counting proxy: the restarted host's socket moved aside, the proxy bound at `.hoh/host.sock`
/// (where `host.json` says the host is), so every request of the client passes it. It writes down each request when
/// it has read it and each answer's status when the host gave it, then passes the bytes on.
///
/// FLAKE-69 fix1b (Amendment 1 A2, mechanism 2): a health check, the reader's look for the host again, is held
/// (neither passed on nor written down) while no 403 was answered yet, so that the look cannot hand the client the
/// restarted host's token before a request of the client's own, sent with the old token, was answered 403 by the
/// real host. Once one was, the held connection is closed without an answer: nothing of that look reaches the host
/// (the test asserts it), and the reader, whose connection is stale from then on, never looks again. From the test's
/// reconnect step on ([`Proxy::release`]) every request is passed on. Only [`Proxy::start`] arms this hold;
/// [`Proxy::forward`] holds nothing (FLAKE-79).
///
/// The looks it holds are counted ([`Proxy::looked`]): the old stream's end is what makes the reader look.
///
/// The run's snapshot (getRun) a reconnect asks for with the new token is written down and then held until
/// [`Proxy::snapshot`] says whether it is passed on or its connection closed without an answer; once passed on, its
/// answer can be held too, at the proxy and not yet at the client ([`Proxy::answers`]).
///
/// FLAKE-61: the first page of the window the reconnect opens with is written down and then held until
/// [`Proxy::pass_window`], so that the test sees what the reconnect says before that window replaces it.
struct Proxy {
    log: Arc<std::sync::Mutex<Vec<Seen>>>,
    open: Arc<std::sync::Mutex<Vec<std::os::unix::net::UnixStream>>>,
    stop: Arc<std::sync::atomic::AtomicBool>,
    released: Arc<std::sync::atomic::AtomicBool>,
    window: Arc<std::sync::atomic::AtomicBool>,
    looks: Arc<std::sync::atomic::AtomicUsize>,
    snapshot: Arc<std::sync::atomic::AtomicU8>,
    answers: Arc<std::sync::atomic::AtomicUsize>,
    watched: Arc<std::sync::Mutex<Option<Arc<std::sync::atomic::AtomicUsize>>>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

/// What the proxy does with a getRun that carries the new token ([`Shared::snapshot`]).
const SNAPSHOT_HELD: u8 = 0;
const SNAPSHOT_CLOSED: u8 = 1;
const SNAPSHOT_PASSED: u8 = 2;
/// Passed on, and what the host answers held.
const SNAPSHOT_ANSWER_HELD: u8 = 3;

impl Proxy {
    fn start(root: &Path, old: &str) -> R<Proxy> {
        let new = host_token(root)?;
        assert_ne!(new, old, "the restarted host has a token of its own");
        Self::spawn(root, old, new, true)
    }

    /// A request counter alone needs no host credentials, and it holds nothing: every request, the client's own
    /// health checks before it attaches included, is passed on from the start (FLAKE-79).
    fn forward(root: &Path, old: &str, new: String) -> R<Proxy> {
        Self::spawn(root, old, new, false)
    }

    /// `hold`: the reader's look for the host again is held until the 403 (see [`Proxy`]), until [`Proxy::release`].
    fn spawn(root: &Path, old: &str, new: String, hold: bool) -> R<Proxy> {
        use std::sync::atomic::Ordering;
        let socket = root.join(".hoh/host.sock");
        let upstream = root.join(".hoh/host-restarted.sock");
        std::fs::rename(&socket, &upstream)?;
        let listener = std::os::unix::net::UnixListener::bind(&socket)?;
        listener.set_nonblocking(true)?;
        let log = Arc::new(std::sync::Mutex::new(Vec::new()));
        let open = Arc::new(std::sync::Mutex::new(Vec::new()));
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let refused = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let released = Arc::new(std::sync::atomic::AtomicBool::new(!hold));
        let (log_in, open_in, stop_in, old) =
            (log.clone(), open.clone(), stop.clone(), old.to_owned());
        let window = Arc::new(std::sync::atomic::AtomicBool::new(!hold));
        let (refused_in, released_in, window_in) =
            (refused.clone(), released.clone(), window.clone());
        let looks = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let snapshot = Arc::new(std::sync::atomic::AtomicU8::new(if hold {
            SNAPSHOT_HELD
        } else {
            SNAPSHOT_PASSED
        }));
        let (looks_in, snapshot_in) = (looks.clone(), snapshot.clone());
        let answers = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let watched = Arc::new(std::sync::Mutex::new(None));
        let (answers_in, watched_in) = (Arc::clone(&answers), Arc::clone(&watched));
        let thread = std::thread::spawn(move || {
            let mut conn = 0usize;
            while !stop_in.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((client, _)) => {
                        conn += 1;
                        let shared = Shared {
                            log: log_in.clone(),
                            open: open_in.clone(),
                            upstream: upstream.clone(),
                            old: old.clone(),
                            new: new.clone(),
                            stop: stop_in.clone(),
                            refused: refused_in.clone(),
                            released: released_in.clone(),
                            window: window_in.clone(),
                            looks: looks_in.clone(),
                            snapshot: snapshot_in.clone(),
                            answers: answers_in.clone(),
                            watched: watched_in.clone(),
                        };
                        std::thread::spawn(move || {
                            let _ = relay(conn, client, &shared);
                        });
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(2));
                    }
                    Err(_) => break,
                }
            }
        });
        Ok(Proxy {
            log,
            open,
            stop,
            released,
            window,
            looks,
            snapshot,
            answers,
            watched,
            thread: Some(thread),
        })
    }

    /// The test's reconnect step begins: from now on every request, the health check included, is passed on.
    fn release(&self) {
        self.released
            .store(true, std::sync::atomic::Ordering::SeqCst);
    }

    /// The reconnect's notice was seen: its window's pages are passed on from now on (FLAKE-61).
    fn pass_window(&self) {
        self.window.store(true, std::sync::atomic::Ordering::SeqCst);
    }

    /// Waits until the reader looked for the host again: the stream it had is gone.
    fn looked(&self) -> R {
        let end = Instant::now() + LOAD;
        while self.looks.load(std::sync::atomic::Ordering::SeqCst) == 0 {
            if Instant::now() > end {
                return Err("the old stream's reader never looked for the host again".into());
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        Ok(())
    }

    /// What becomes of the getRun held now and of every later one with the new token.
    fn snapshot(&self, answer: u8) {
        self.snapshot
            .store(answer, std::sync::atomic::Ordering::SeqCst);
    }

    /// Waits until the host's answer to a getRun is held: the proxy has its status, and the client no byte of it.
    fn holds_an_answer(&self) -> R {
        let end = Instant::now() + LOAD;
        while self.answers.load(std::sync::atomic::Ordering::SeqCst) == 0 {
            if Instant::now() > end {
                return Err(format!("no getRun was answered: {:?}", self.log()).into());
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        Ok(())
    }

    /// The terminal (its [`Pty::len_probe`]) whose output [`Seen::Answer`] counts from now on.
    fn watch(&self, output: Arc<std::sync::atomic::AtomicUsize>) {
        *self
            .watched
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(output);
    }

    fn log(&self) -> Vec<Seen> {
        self.log
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    fn until(&self, what: &str, done: impl Fn(&[Seen]) -> bool) -> R {
        let end = Instant::now() + LOAD;
        while !done(&self.log()) {
            if Instant::now() > end {
                return Err(format!("{what}: the proxy saw {:?}", self.log()).into());
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        Ok(())
    }
}

impl Drop for Proxy {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::SeqCst);
        for stream in self
            .open
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .drain(..)
        {
            let _ = stream.shutdown(std::net::Shutdown::Both);
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// What every connection through the proxy shares: the log, the open streams, the host's socket, the two tokens, and
/// the proxy's flags.
struct Shared {
    log: Arc<std::sync::Mutex<Vec<Seen>>>,
    open: Arc<std::sync::Mutex<Vec<std::os::unix::net::UnixStream>>>,
    upstream: PathBuf,
    old: String,
    new: String,
    stop: Arc<std::sync::atomic::AtomicBool>,
    refused: Arc<std::sync::atomic::AtomicBool>,
    released: Arc<std::sync::atomic::AtomicBool>,
    window: Arc<std::sync::atomic::AtomicBool>,
    looks: Arc<std::sync::atomic::AtomicUsize>,
    snapshot: Arc<std::sync::atomic::AtomicU8>,
    answers: Arc<std::sync::atomic::AtomicUsize>,
    watched: Arc<std::sync::Mutex<Option<Arc<std::sync::atomic::AtomicUsize>>>>,
}

/// One connection through the proxy: the request head (and a body by Content-Length) read and written down, sent to
/// the host, the answer's status line written down, everything after it copied back until the host closes.
fn relay(
    conn: usize,
    mut client: std::os::unix::net::UnixStream,
    s: &Shared,
) -> std::io::Result<()> {
    use std::io::{BufRead as _, Read as _, Write as _};
    client.set_nonblocking(false)?;
    let mut head = Vec::new();
    let mut byte = [0u8; 1];
    while !head.ends_with(b"\r\n\r\n") {
        if client.read(&mut byte)? == 0 {
            return Ok(());
        }
        head.push(byte[0]);
    }
    let text = String::from_utf8_lossy(&head).into_owned();
    let mut lines = text.split("\r\n");
    let mut first = lines.next().unwrap_or_default().split(' ');
    let line = format!(
        "{} {}",
        first.next().unwrap_or_default(),
        first.next().unwrap_or_default()
    );
    let mut token = Token::Other;
    let mut length = 0usize;
    for header in lines {
        if let Some((name, value)) = header.split_once(':') {
            if name.eq_ignore_ascii_case("x-hoh-token") {
                let value = value.trim();
                token = if value == s.old {
                    Token::Old
                } else if value == s.new {
                    Token::New
                } else {
                    Token::Other
                };
            }
            if name.eq_ignore_ascii_case("content-length") {
                length = value.trim().parse().unwrap_or(0);
            }
        }
    }
    let mut body = vec![0u8; length];
    client.read_exact(&mut body)?;
    // The reader's look for the host again is held until the real host answered 403 to a request with the old
    // token, then closed without an answer: nothing of that held look is passed on or written down (Proxy).
    // A health check that arrives only after that 403, and before release, is not passed on either, and it is
    // written down so "nothing after the 403" fails (FL69-R-253).
    let seq = std::sync::atomic::Ordering::SeqCst;
    let page = line.starts_with("GET /v1/runs/") && line.contains("/events?");
    if line == "GET /healthz" && !s.released.load(seq) {
        if s.refused.load(seq) {
            s.log
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push(Seen::Request { conn, line, token });
            return Ok(());
        }
        s.looks.fetch_add(1, seq);
        while !s.refused.load(seq) && !s.stop.load(seq) {
            std::thread::sleep(Duration::from_millis(10));
        }
        return Ok(());
    }
    let get_run = token == Token::New
        && line
            .strip_prefix("GET /v1/runs/")
            .is_some_and(|run| !run.contains(['/', '?']));
    s.log
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .push(Seen::Request { conn, line, token });
    if page {
        while !s.window.load(seq) && !s.stop.load(seq) {
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    if get_run {
        while s.snapshot.load(seq) == SNAPSHOT_HELD && !s.stop.load(seq) {
            std::thread::sleep(Duration::from_millis(10));
        }
        if s.snapshot.load(seq) == SNAPSHOT_CLOSED {
            return Ok(());
        }
    }
    let mut host = std::os::unix::net::UnixStream::connect(&s.upstream)?;
    {
        let mut open = s
            .open
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        open.push(client.try_clone()?);
        open.push(host.try_clone()?);
    }
    host.write_all(&head)?;
    host.write_all(&body)?;
    let mut answer = std::io::BufReader::new(host);
    let mut status_line = String::new();
    answer.read_line(&mut status_line)?;
    let status = status_line
        .split(' ')
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    if get_run && s.snapshot.load(seq) == SNAPSHOT_ANSWER_HELD {
        s.answers.fetch_add(1, seq);
        while s.snapshot.load(seq) == SNAPSHOT_ANSWER_HELD && !s.stop.load(seq) {
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    // Written down before `hoh` can act on it.
    let drawn = s
        .watched
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .as_ref()
        .map(|output| output.load(seq));
    s.log
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .push(Seen::Answer {
            conn,
            status,
            drawn,
        });
    if status == 403 {
        s.refused.store(true, seq);
    }
    client.write_all(status_line.as_bytes())?;
    std::io::copy(&mut answer, &mut client)?;
    Ok(())
}

/// Ctrl+P, then Down `row` times and Enter: the palette's row `row`.
fn palette_row(tui: &mut Tui, row: usize) -> R {
    tui.key(b"\x10")?;
    tui.screen_until("the palette", |s| s.contains("命令面板"))?;
    for _ in 0..row {
        tui.key(DOWN)?;
    }
    tui.key(b"\r")
}

/// The palette's row just before its last (Timeline) selected: Down past the end (the selection stops there), Up.
fn palette_at_before_last(tui: &mut Tui) -> R {
    tui.key(b"\x10")?;
    tui.screen_until("the palette", |s| s.contains("命令面板"))?;
    for _ in 0..40 {
        tui.key(DOWN)?;
    }
    tui.key(UP)
}

/// The snapshot's watermark in the status line (` │ H<n>`).
fn snapshot_watermark(screen: &str) -> Option<i64> {
    screen.lines().find_map(|line| {
        let digits: String = line
            .split_once("│ H")?
            .1
            .chars()
            .take_while(char::is_ascii_digit)
            .collect();
        digits.parse().ok()
    })
}

/// The fields of a bar's row.
fn fields(row: &str) -> Vec<String> {
    row.split(" │ ")
        .map(|field| field.trim().to_owned())
        .collect()
}

/// What `screen` says of the Run, whole: the top bar's fields but the connection's, the status line's (from the row with
/// the watermark to the input row) but the elapsed time, and the bottom bar's mode, event count and event number. The
/// mode stands in each of the three.
fn run_state(screen: &str) -> R<Vec<String>> {
    let rows: Vec<&str> = screen.lines().collect();
    let top = rows.first().ok_or("no top bar")?;
    let status = rows
        .iter()
        .position(|row| snapshot_watermark(row).is_some())
        .ok_or("no status line")?;
    let mut state: Vec<String> = fields(top)
        .into_iter()
        .filter(|field| !field.starts_with("host "))
        .collect();
    state.extend(
        rows[status..]
            .iter()
            .take_while(|row| !row.starts_with('>'))
            .flat_map(|row| fields(row))
            .filter(|field| !field.starts_with("elapsed ")),
    );
    let bottom = fields(rows.last().ok_or("no last row")?);
    let [mode, events, ..] = &bottom[..] else {
        return Err(format!("no mode and events in the bottom bar: {bottom:?}").into());
    };
    let mut events = events.split(" · ");
    let (Some(count), Some(number)) = (events.next(), events.next()) else {
        return Err(format!("no event count and number: {bottom:?}").into());
    };
    if !count.contains("事件 ") || !number.starts_with('#') {
        return Err(format!("no event count and number: {bottom:?}").into());
    }
    state.extend([mode, count, number].map(str::to_owned));
    Ok(state)
}

/// Whether `screen` says the connection is refused, in each of the two places that say what it is: the top bar's host
/// field, which says 已连接 otherwise, and the bottom bar beside the event number.
fn refused_places(screen: &str) -> R<[bool; 2]> {
    let host = screen
        .lines()
        .next()
        .and_then(|top| fields(top).into_iter().find(|f| f.starts_with("host ")))
        .ok_or("no host in the top bar")?;
    let top = match host.as_str() {
        "host 已连接" => false,
        "host 认证失效 [~]" => true,
        other => return Err(format!("{other:?} is no state of the connection").into()),
    };
    let bottom = fields(screen.lines().last().ok_or("no last row")?);
    let word = bottom.get(1).ok_or("no events in the bottom bar")?;
    Ok([
        top,
        word.split(" · ").any(|part| part == "认证失效 stale [~]"),
    ])
}

/// The number of the last event read, in the bottom bar.
fn event_number(screen: &str) -> Option<i64> {
    screen
        .lines()
        .last()?
        .split_once(" · #")?
        .1
        .split(' ')
        .next()?
        .parse()
        .ok()
}

/// The palette's rows with the default keys, in their order.
const PALETTE: [&str; 31] = [
    "工作区  [global · 未绑定]",
    "团队  [global · 未绑定]",
    "聚焦  [global · 未绑定]",
    "分屏  [global · 未绑定]",
    "状态  [global · 未绑定]",
    "团队摘要 收起/展开  [global · 未绑定]",
    "基线详情  [global · 未绑定]",
    "Task 清单  [global · 未绑定]",
    "Issue 清单  [global · 未绑定]",
    "Evidence 清单  [global · 未绑定]",
    "聚焦 会话筛选  [global · 未绑定]",
    "状态行 切换档位  [global · 未绑定]",
    "打开命令面板  [global Ctrl+P]",
    "键位设置  [global · 未绑定]",
    "恢复默认键位  [global · 未绑定]",
    "切换模式  [global Shift+Tab]",
    "历史搜索  [editor Ctrl+R]",
    "下一个锚点  [editor Ctrl+N]",
    "列表搜索  [list /]",
    "帮助  [list ?]",
    "切换焦点  [editor Tab · list Tab · dialog Tab]",
    "展开  [list · 未绑定]",
    "折叠  [list Space]",
    "全屏  [list f]",
    "复制到文件  [list y]",
    "下一处  [list n]",
    "上一处  [list N]",
    "重试  [list · 未绑定]",
    "附着 Run /resume  [global · 未绑定]",
    "重新连接  [global · 未绑定]",
    "Timeline 时间线  [global · 未绑定]",
];
/// The seeded Run's team, over the list, the palette and the drawer.
const TEAM: [&str; 3] = [
    "commander · codex · epoch 1 · session 无",
    "cto · claude · epoch 1 · session 无",
    "另 4 个职位 · 团队视图查看全部",
];
const STALE_BLOCK: &str =
    "  连接认证失效（stale） [~] · 在命令面板中选「重新连接」，之后 Enter 重试";

/// A screen that the keys typed and the committed events lead to, between the top bar and the status line.
#[derive(Clone)]
struct Want {
    head: Vec<String>,
    /// The list, the palette or the drawer in its order, and the row of it that is in view wherever it is scrolled to.
    rows: Vec<String>,
    at: usize,
    foot: String,
    /// A read under way: its answer may be there before the frame is.
    passing: bool,
}

impl Want {
    /// Whether `body` is this screen: the rows in their order and number, as many as there is room for, then nothing.
    fn is(&self, body: &[&str]) -> bool {
        let Some(room) = body.len().checked_sub(self.head.len() + 1) else {
            return false;
        };
        let shown = room.min(self.rows.len());
        let (head, rest) = body.split_at(self.head.len());
        let (window, under) = rest.split_at(shown);
        shown > 0
            && self.head == head
            && under[0] == self.foot
            && under[1..].iter().all(|row| row.is_empty())
            && (self.at.saturating_sub(shown - 1)..=self.at.min(self.rows.len() - shown))
                .any(|from| self.rows[from..from + shown] == *window)
    }

    /// A box over the list: its title and `rows`, each as wide as the terminal.
    fn boxed(title: &str, rows: &[String], at: usize) -> Self {
        let wide = |text: &str| text.chars().map(|c| 1 + usize::from(c >= '\u{2e80}')).sum();
        let fill = |text: String, with: &str, end: &str| {
            let used: usize = wide(&text);
            format!("{text}{}{end}", with.repeat(COLS as usize - 1 - used))
        };
        let mut head = TEAM.map(str::to_owned).to_vec();
        head.push(fill(format!("┌ {title} "), "─", "┐"));
        Self {
            head,
            rows: rows
                .iter()
                .enumerate()
                .map(|(n, row)| {
                    let mark = if n == at { '>' } else { ' ' };
                    fill(format!("│{mark} {row}"), " ", "│")
                })
                .collect(),
            at,
            foot: fill("└".into(), "─", "┘"),
            passing: false,
        }
    }

    fn palette(at: usize) -> Self {
        let title = "命令面板 · ↑↓ 选择 · Enter 执行 · Esc 返回";
        Self::boxed(title, &PALETTE.map(str::to_owned), at)
    }

    /// The Task drawer (22 rows in this terminal) with `row` under the current Task.
    fn drawer(h: i64, row: &str) -> Self {
        let mut rows = vec![format!("当前 Task（ui.task @H{h}）：无"), row.to_owned()];
        rows.resize(22, String::new());
        Self::boxed("Task 清单 · ↑↓ 滚动 · Esc 返回", &rows, 0)
    }
}

/// The list as the keys leave it: the committed events' rows, what stands under some of them, and hoh's own notices.
#[derive(Clone)]
struct List {
    events: Vec<String>,
    selected: usize,
    under: std::collections::BTreeMap<usize, Vec<String>>,
    notices: Vec<String>,
    focus: &'static str,
}

impl List {
    fn want(&self, passing: bool) -> Want {
        let (mut rows, mut at) = (Vec::new(), 0);
        for (n, event) in self.events.iter().enumerate() {
            if n == self.selected {
                at = rows.len();
                rows.push(format!("> {event}"));
            } else {
                rows.push(event.clone());
            }
            rows.extend(self.under.get(&n).cloned().unwrap_or_default());
        }
        rows.extend(self.notices.iter().cloned());
        Want {
            head: TEAM.map(str::to_owned).to_vec(),
            rows,
            at,
            foot: format!("> 焦点 {}", self.focus),
            passing,
        }
    }

    /// The selected block, `what` it is, opened and refused with `detail`, then closed: the screens of that. The first
    /// refusal is on the connection before hoh takes in the block's own answer: a frame may be drawn between the two.
    fn refused(&mut self, what: &str, reading: &str, detail: &str, screens: &mut Vec<Want>) {
        let id = what.split_once(' ').map_or(what, |(_, id)| id);
        let title = format!("  展开 {what} · Space 折叠 · Esc 返回");
        self.under
            .insert(self.selected, vec![title.clone(), format!("  {reading}")]);
        screens.push(self.want(true));
        if self.notices.is_empty() {
            // The first refusal is the connection's too: from it on the notice stands under the events.
            self.notices.extend([
                "连接认证失效（host 答 403 FORBIDDEN）".to_owned(),
                "[~]：草稿与上次快照保留，不再发送任何请求；在命令面板中选「重新连接」（connection.reconnect）重新读取凭据"
                    .to_owned(),
            ]);
            screens.push(self.want(true));
        }
        let error = [
            &title,
            &format!("  block {id}"),
            "  status error",
            "  error 403 AUTH_REQUIRED",
            &format!("  detail {detail}"),
            "  actions return",
            STALE_BLOCK,
        ];
        self.under
            .insert(self.selected, error.map(str::to_owned).to_vec());
        screens.push(self.want(false));
        let closed = ["  读取失败 403 AUTH_REQUIRED · Enter 重试", STALE_BLOCK];
        self.under
            .insert(self.selected, closed.map(str::to_owned).to_vec());
        screens.push(self.want(false));
    }
}

/// The rows of R1's committed events, each made of the event alone; an evidence row has its check's row under it.
fn committed_rows(events: &[hoh_core::persistence::EventRow]) -> R<Vec<String>> {
    let mut rows = Vec::new();
    for event in events {
        let (seq, kind, said) = (event.seq, event.kind.as_str(), &event.payload);
        let field = |name: &str| {
            said[name]
                .as_str()
                .ok_or(format!("#{seq} {kind}: no {name}"))
        };
        rows.push(match kind {
            "attempt.created" => {
                let (attempt, task) = (field("attempt_id")?, field("task_id")?);
                format!("#{seq} {kind} {attempt} PREPARED task {task}")
            }
            "candidate.frozen" => {
                let commit = field("git_commit")?.get(..12).ok_or("a short commit")?;
                format!("#{seq} {kind} {} {commit}", field("candidate_id")?)
            }
            "public.message" => {
                let text = match said["text"].as_str() {
                    Some(text) => text.to_owned(),
                    None => format!("块引用 {}", field("block_id")?),
                };
                format!("助手 developer · #{seq} {kind} {text}")
            }
            _ => format!("#{seq} {kind}"),
        });
        if kind == "evidence.recorded" {
            let (evidence, check) = (field("evidence_id")?, field("check_id")?);
            let outcome = field("outcome")?;
            rows.push(format!(
                "  测试 {evidence} · {check} · {outcome} [+] · PASS 1 · TEST-901-01"
            ));
        }
    }
    Ok(rows)
}

/// AC-012-03's 403 on every one of `frames` (each with the byte it ended before) from the byte `from`, before the refusal,
/// on. Until the answer of the reconnect's getRun was passed on (at the byte `answered`) every place that says the mode,
/// the event number, the snapshot's H or the connection is the old `state` whole, and from the first refusal on both
/// places of the connection say it. Such a frame is judged whole too: it is one of `screens`, which the scene writes down
/// from its keys and the committed events (never from a frame), row by row; they come in their order, and none but a read
/// under way is left out. Not seen from outside: where a list is scrolled to, but that the selected row is in view, and the
/// elapsed time. From the refusal on no row says a success but a committed event's own (`events`). Once a frame holds the
/// answer both places say the connection is there, and none goes back: not to the refusal, not to an older H or event number.
fn refusal_on_frames(
    frames: &[(usize, String)],
    from: usize,
    answered: usize,
    state: &[String],
    (events, screens): (&[String], &[Want]),
) -> R {
    const SUCCESS: [&str; 4] = ["PASS", "通过", "已连接", "（正文为空）"];
    const KEYS: &str = "Enter 发送 · ↑↓ 历史 · Ctrl+R 搜索 · Ctrl+C 清空/退出";
    let frames = &frames[frames.partition_point(|(drawn, _)| *drawn < from)..];
    let h_old = frames
        .first()
        .and_then(|(_, frame)| snapshot_watermark(frame));
    let [.., mode, count, number] = state else {
        return Err(format!("no mode, event count and number: {state:?}").into());
    };
    let followed = number.trim_start_matches('#');
    let (mut stale, mut held, mut last) = (0, 0, (h_old, None));
    // How many of `screens` have been left or are on the terminal.
    let mut seen = 0;
    for (at, (drawn, frame)) in frames.iter().enumerate() {
        let so_far = (stale, held);
        let wrong = |what: &str| -> R {
            let of = frames.len();
            Err(format!("frame {at} of {of} {so_far:?} refused and after: {what}:\n{frame}").into())
        };
        let places = refused_places(frame)?;
        let says = run_state(frame)?;
        if held == 0 && (*drawn <= answered || places[0]) {
            if says != state {
                return wrong("not the old snapshot");
            }
            if places != [stale > 0; 2] && places != [true; 2] {
                return wrong(&format!("refused at {places:?}"));
            }
            let rows: Vec<&str> = frame.lines().collect();
            let own = |row: &str| events.iter().any(|event| event == row);
            let mut others = rows
                .iter()
                .filter(|row| !own(row) && !row.strip_prefix("> ").is_some_and(own));
            if places[0] && others.any(|row| SUCCESS.iter().any(|word| row.contains(word))) {
                return wrong("a success while refused");
            }
            // Before the refusal the stream alone is lost for a moment.
            let bottom = |lost: &str| {
                rows.last().is_some_and(|row| {
                    *row == format!(
                        " {mode} │ {count} · {number}{lost} · 已跟到 {followed} │ {KEYS}"
                    )
                })
            };
            if !(places[0] && bottom(" · 认证失效 stale [~]")
                || !places[0] && (bottom("") || bottom(" · stale [~]")))
                || rows[rows.len() - 2] != "> 甲乙"
            {
                return wrong("another input row or bottom bar");
            }
            let status = rows
                .iter()
                .position(|row| snapshot_watermark(row).is_some())
                .ok_or("no status line")?;
            let reached = screens
                .iter()
                .enumerate()
                .skip(seen.max(1) - 1)
                .take_while(|(n, _)| *n <= seen || screens[seen..*n].iter().all(|s| s.passing))
                .find(|(_, screen)| screen.is(&rows[1..status]));
            let Some((n, _)) = reached else {
                let of = screens.len();
                return wrong(&format!(
                    "neither screen {seen} of the {of} that the keys lead to nor the next"
                ));
            };
            seen = n + 1;
            stale += usize::from(places[0]);
        } else {
            held += 1;
            if seen != screens.len() {
                return wrong(&format!(
                    "connected after screen {seen} of {}",
                    screens.len()
                ));
            }
            if places != [false; 2] {
                return wrong("refused still");
            }
            let now = (snapshot_watermark(frame), event_number(frame));
            // The window with the new snapshot comes after the connection: until then the old one is there whole.
            if now.0 <= h_old && says != state {
                return wrong("not the old snapshot, and no newer one");
            }
            if now.0 < last.0 || now.1 < last.1 {
                return wrong(&format!("{now:?} after {last:?}"));
            }
            last = now;
            if says.iter().filter(|f| f.ends_with("BUILD")).count() != 3 {
                return wrong("the mode");
            }
        }
    }
    if stale <= 10 || held == 0 {
        return Err(format!("{stale} refused, {held} after").into());
    }
    super::never_back(frames.iter().map(|(_, frame)| frame.as_str()))
}

/// [`refusal_on_frames`] as it stood at 02d22bb92, called beside the present one: a frame has to pass both (T04GA-R-351).
///
/// AC-012-03's 403 on every one of `frames` (each with the byte it ended before) from the byte `from`, before the refusal,
/// on. Until the answer of the reconnect's getRun was passed on (at the byte `answered`) every place that says the mode,
/// the event number, the snapshot's H or the connection is the old `state` whole, and from the first refusal on both
/// places of the connection say it. Such a frame is judged whole too: it is one of the screens the scene stood still on
/// (`fences`, [`Tui::fence`]) but for the elapsed time, or on the way from one to the next: rows of such screens, or of a read
/// waited for, with every row that both have. From the refusal on no row says a success. Once a frame holds the answer both places say the connection is there, and
/// none goes back: not to the refusal, not to an older H or event number.
fn refusal_on_frames_02d22bb92(
    frames: &[(usize, String)],
    from: usize,
    fences: &[usize],
    answered: usize,
    state: &[String],
) -> R {
    const WAITING: [&str; 3] = ["读取中 0/66560 字节", "解析中（只读查询）", "读取中…"];
    const SUCCESS: [&str; 4] = ["PASS", "通过", "已连接", "（正文为空）"];
    let still = |frame: &str| -> Vec<String> {
        let clock = |field: &&str| !field.trim().starts_with("elapsed ");
        frame
            .lines()
            .map(|row| {
                row.split(" │ ")
                    .filter(clock)
                    .collect::<Vec<_>>()
                    .join(" │ ")
            })
            .collect()
    };
    // Each fence with the last frame before it.
    let stood: Vec<(usize, Vec<String>)> = fences
        .iter()
        .filter_map(|&fence| {
            let (_, frame) = frames.iter().rfind(|(drawn, _)| *drawn <= fence)?;
            Some((fence, still(frame)))
        })
        .collect();
    if stood.is_empty() {
        return Err("no screen the scene stood still on".into());
    }
    let frames = &frames[frames.partition_point(|(drawn, _)| *drawn < from)..];
    let h_old = frames
        .first()
        .and_then(|(_, frame)| snapshot_watermark(frame));
    let (mut stale, mut held, mut last) = (0, 0, (h_old, None));
    for (at, (drawn, frame)) in frames.iter().enumerate() {
        let so_far = (stale, held);
        let wrong = |what: &str| -> R {
            let of = frames.len();
            Err(format!("frame {at} of {of} {so_far:?} refused and after: {what}:\n{frame}").into())
        };
        let places = refused_places(frame)?;
        let says = run_state(frame)?;
        if held == 0 && (*drawn <= answered || places[0]) {
            if says != state {
                return wrong("not the old snapshot");
            }
            if places != [stale > 0; 2] && places != [true; 2] {
                return wrong(&format!("refused at {places:?}"));
            }
            let mut rows = frame
                .lines()
                .filter(|row| !test_row(row.trim_start_matches("> ")));
            if places[0] && rows.any(|row| SUCCESS.iter().any(|word| row.contains(word))) {
                return wrong("a success while refused");
            }
            // Before the refusal the stream alone is lost for a moment.
            let now = still(&match places[0] {
                false => frame.replace(" · stale [~]", ""),
                true => frame.clone(),
            });
            let next = stood.partition_point(|(fence, _)| fence < drawn);
            let seen = &stood[..stood.len().min(next + 1)];
            if !seen.iter().any(|(_, screen)| *screen == now) {
                // On its way: rows the scene stood still with, or a read waited for. What both sides have stays, but for
                // the block's own lines (indented) while it is read; with no screen after it (hoh waits for the
                // reconnect) what the one before has around an open palette or drawer stays.
                let waits = |row: &String| WAITING.contains(&row.trim_matches([' ', '│']));
                let reads = now.iter().any(waits);
                let odd = now
                    .iter()
                    .find(|row| !waits(row) && !seen.iter().any(|(_, s)| s.contains(row)));
                let one = &stood[next.saturating_sub(1)].1;
                let gone = one.iter().find(|row| {
                    let both = match stood.get(next) {
                        Some((_, two)) => two.contains(row),
                        None => !row.starts_with(['┌', '│', '└']),
                    };
                    both && !(reads && row.starts_with("  ")) && !now.contains(row)
                });
                if odd.is_some() || gone.is_some() {
                    return wrong(&format!(
                        "a row of no such screen {odd:?}, or one missing {gone:?}"
                    ));
                }
            }
            stale += usize::from(places[0]);
        } else {
            held += 1;
            if places != [false; 2] {
                return wrong("refused still");
            }
            let now = (snapshot_watermark(frame), event_number(frame));
            // The window with the new snapshot comes after the connection: until then the old one is there whole.
            if now.0 <= h_old && says != state {
                return wrong("not the old snapshot, and no newer one");
            }
            if now.0 < last.0 || now.1 < last.1 {
                return wrong(&format!("{now:?} after {last:?}"));
            }
            last = now;
            if says.iter().filter(|f| f.ends_with("BUILD")).count() != 3 {
                return wrong("the mode");
            }
        }
    }
    if stale <= 10 || held == 0 {
        return Err(format!("{stale} refused, {held} after").into());
    }
    super::never_back(frames.iter().map(|(_, frame)| frame.as_str()))
}

/// Both judges of the refusal, the one of 02d22bb92 beside the present one: what either refuses is refused (T04GA-R-351).
fn refusal_on_every_frame(
    frames: &[(usize, String)],
    (from, fences, answered): (usize, &[usize], usize),
    state: &[String],
    of: (&[String], &[Want]),
) -> R {
    refusal_on_frames_02d22bb92(frames, from, fences, answered, state)?;
    refusal_on_frames(frames, from, answered, state, of)
}

/// [`refusal_on_frames`]: the refusal lasts to the answer, and every frame of it is the screen the keys lead to, row by row
/// (T04GA-R-202, T04GA-R-252).
#[test]
fn the_refusal_lasts_until_the_answer_and_every_frame_of_it_is_whole() -> R {
    let events = [
        "#41 run.created",
        "#42 evidence.recorded",
        "  测试 E1 · unit · PASS",
        "#43 a",
    ]
    .map(str::to_owned);
    let mut list = List {
        events: events.to_vec(),
        selected: 3,
        under: Default::default(),
        notices: Vec::new(),
        focus: "list",
    };
    let mut screens = vec![list.want(false)];
    list.refused("message B1", "读取中…", "D", &mut screens);
    screens.push(Want::palette(0));
    screens.push(list.want(false));
    let draw = |screen: &Want, refused: bool, h: i64, rows: usize| {
        let (host, lost) = match refused {
            true => ("认证失效 [~]", " · 认证失效 stale [~]"),
            false => ("已连接", ""),
        };
        let shown = screen.rows.len().min(rows);
        let from = screen.at.saturating_sub(shown - 1);
        let mut body = [&screen.head[..], &screen.rows[from..from + shown]].concat();
        body.push(screen.foot.clone());
        body.resize(rows + screen.head.len() + 1, String::new());
        format!(
            "HoH │ 模式 BUILD │ host {host}\n{}\n BUILD │ H{h} │ RUNNING │ elapsed 1s\n> 甲乙\n BUILD │ 事件 {h} · #{h}{lost} · 已跟到 {h} │ Enter 发送 · ↑↓ 历史 · Ctrl+R 搜索 · Ctrl+C 清空/退出",
            body.join("\n")
        )
    };
    let [first, reading, between, error, closed, palette, last] = &screens[..] else {
        return Err("the screens".into());
    };
    let state = run_state(&draw(first, false, 43, 9))?;
    // Two frames before the refusal, twelve of it, and the answer passed on after `answered`; the seventh is another one.
    let frames_of = |seventh: Option<&str>, order: &[&Want]| {
        let mut frames = vec![draw(first, false, 43, 9), draw(reading, false, 43, 9)];
        frames.extend(order.iter().map(|screen| draw(screen, true, 43, 9)));
        if let Some(frame) = seventh {
            frames[6] = frame.to_owned();
        }
        frames.extend([draw(last, false, 43, 9), draw(last, false, 44, 9)]);
        let frames: Vec<(usize, String)> = (1..).zip(frames).collect();
        frames
    };
    let judged = |answered: usize, seventh: Option<&str>, order: &[&Want]| {
        let frames = frames_of(seventh, order);
        refusal_on_frames(&frames, 0, answered, &state, (&events, &screens))
    };
    let order = [
        error, error, closed, closed, closed, closed, palette, palette, palette, last, last, last,
    ];
    let whole = draw(closed, true, 43, 9);
    judged(14, None, &order)?;
    judged(14, Some(&whole), &order)?;
    // The connection is refused, the block's answer not taken in yet: once, and not after that answer.
    let mut before = order;
    before[0] = between;
    judged(14, None, &before)?;
    before.swap(0, 1);
    assert!(judged(14, None, &before).is_err(), "the read comes back");
    judged(14, Some(&whole.replace("elapsed 1s", "elapsed 2s")), &order)?;
    // The same screen in less room, scrolled so that the selected row is in view.
    judged(14, Some(&draw(closed, true, 43, 5)), &order)?;
    assert!(
        judged(15, None, &order).is_err(),
        "connected before the answer passed"
    );
    let mut left_out = order;
    left_out[6..9].fill(last);
    assert!(
        judged(14, None, &left_out).is_err(),
        "a screen the keys lead to is not there"
    );
    let mut again = order;
    again[9] = palette;
    again[8] = last;
    assert!(
        judged(14, None, &again).is_err(),
        "a screen after the next one"
    );
    for wrong in [
        // The reviewer's (T04GA-R-252): two rows changed over, a row twice, one more, one gone, another check's row, its outcome.
        whole.replace(
            "#41 run.created\n#42 evidence.recorded",
            "#42 evidence.recorded\n#41 run.created",
        ),
        whole
            .replace("#41 run.created\n", "#41 run.created\n#41 run.created\n")
            .replace("> 焦点 list\n\n", "> 焦点 list\n"),
        whole.replace("#41 run.created", "  unexpected"),
        whole.replace("#41 run.created\n", ""),
        whole
            .replace("#41 run.created\n", "")
            .replace("> 焦点 list\n", "> 焦点 list\n\n"),
        whole.replace("#41 run.created", "  测试 通过 已连接 PASS"),
        whole.replace("unit · PASS", "unit · FAIL"),
        // Those of before.
        whole.replace("#41 run.created", "  status PASS"),
        whole.replace("#42 evidence.recorded", "#42 evidence.recorded 通过"),
        whole.replace("#41 run.created", ""),
        whole.replace("> #43 a", "#43 a"),
        whole.replace(" · 认证失效 stale [~]", ""),
        whole.replace("认证失效 [~]\n", "已连接\n"),
        whole.replace("#43 ·", "#42 ·"),
        whole.replace("> 甲乙", "> 甲"),
        whole.replace("已跟到 43", "已跟到 42"),
        draw(closed, false, 43, 9),
        draw(reading, true, 43, 9),
    ] {
        assert!(
            wrong != whole && judged(14, Some(&wrong), &order).is_err(),
            "passed:\n{wrong}"
        );
    }
    // Beside the judge of 02d22bb92, with the scene standing still at the last frame of each screen: what the present one
    // does not see (T04GA-R-351).
    let both = |seventh: &str| {
        let still = [1, 4, 8, 11, 14];
        let (frames, of) = (
            frames_of(Some(seventh), &order),
            (&events[..], &screens[..]),
        );
        refusal_on_every_frame(&frames, (0, &still, 14), &state, of)
    };
    both(&whole)?;
    for wrong in [
        whole.replace("> 甲乙", "> 伪造草稿\n  任意内容\n> 甲乙"),
        whole.replace("host 认证失效 [~]", "host 认证失效 [~] │ host 正常"),
    ] {
        assert!(wrong != whole && both(&wrong).is_err(), "passed:\n{wrong}");
    }
    Ok(())
}

/// Waits, at most 5 s, until every thread of `pid` is stopped: each task listed in /proc/<pid>/task has state `T` in
/// its /proc/<tid>/stat (S5AF2-R-203).
fn stopped(pid: u32) -> R {
    let end = Instant::now() + Duration::from_secs(5);
    loop {
        let mut all = true;
        for entry in std::fs::read_dir(format!("/proc/{pid}/task"))? {
            let tid: u32 = entry?
                .file_name()
                .to_string_lossy()
                .parse()
                .map_err(|_| "a task id")?;
            if pty::proc_state(tid)? != Some('T') {
                all = false;
                break;
            }
        }
        if all {
            return Ok(());
        }
        if Instant::now() >= end {
            return Err(format!("hoh ({pid}) did not stop within 5 s").into());
        }
        std::thread::sleep(Duration::from_millis(2));
    }
}

/// AC-012-03, the 403 clause (lead ruling Q2; fixture 独立认证403变体): the attached client stopped, its host stopped
/// and started again on the same socket path with another token while the client keeps the old one, a counting proxy
/// in front of the new host, the client continued. The trigger (FLAKE-69 fix1b, Amendment 1 A2): the proxy holds the
/// reader's look for the host again, so the connection still holds the old credentials when the selected block's
/// read goes out with the old token; the restarted host's own authentication answers it 403, and the whole
/// connection is stale. The draft, its cursor and the anchors are as they were (the S4 201 proof, before any error text); the status
/// names 认证失效 and stale. While stale, no key sends a request: a block's segment read, the evidence block's
/// resolution, the Task drawer and Enter on the draft are stopped in the client, the stream does not open again and
/// `host.json` is not read again. `connection.reconnect` (the palette) reads the credentials again, takes the getRun
/// snapshot and only then opens the stream; every request after it carries the new token, and the draft stays.
#[test]
fn test_012_03_403_marks_the_connection_stale_until_explicit_reconnect() -> R {
    let mut fixture = Fixture::new("mouse = false\n")?;
    let (big, _) = fixture.message("big403", &big_text())?;
    let (evidence, _) = fixture.block_of("evidence.recorded")?;
    let r1 = fixture.r1()?;
    let mut tui = fixture.open("auth403")?;
    // The old stream is live: with the first window drawn (its last row is the message above), an event committed
    // now reaches the screen, and only the stream can bring it.
    let window_last = fixture.events()?.last().ok_or("no event")?.seq;
    tui.screen_until("the first window", |s| {
        s.contains(&format!("· #{window_last}"))
    })?;
    let (_, live) = fixture.message("live403", "live before the restart")?;
    let snapshot = tui.screen_until("an event over the old stream", |s| {
        row_of(s, live, "public.message").is_some() && snapshot_watermark(s) >= Some(live)
    })?;
    let h_old = snapshot_watermark(&snapshot).ok_or("no H on the status line")?;
    tui.draft_and_list()?;
    tui.select(&big)?;
    let kept = tui.kept()?;
    let old = host_token(&fixture.root())?;
    let (state, state_from) = (run_state(&tui.screen()?)?, tui.pty.output().len());
    // The screens that the keys below lead to, from what is committed up to here ([`refusal_on_frames`]).
    let committed = committed_rows(&fixture.events()?)?;
    let row_with = |what: &str| committed.iter().position(|row| row.contains(what));
    let mut list = List {
        selected: row_with(&big).ok_or("no row of the message")?,
        events: committed.clone(),
        under: Default::default(),
        notices: Vec::new(),
        focus: "list",
    };
    let mut screens = vec![list.want(false)];
    assert!(
        state.iter().any(|field| field == "模式 BUILD")
            && state.contains(&format!("H{h_old}"))
            && state.iter().any(|field| field == "budget iterations 0/100"),
        "{state:?}"
    );
    pty::signal(tui.hoh()?, Signal::STOP)?;
    // The stop is delivered asynchronously: the host is restarted only once every thread of hoh is stopped, so its
    // stream reader cannot meet the restart's missing socket and find the new host before the proxy (S5AF2-R-203).
    stopped(tui.hoh()?.0.id())?;
    // The project is this test's from here (FLAKE-67, REQ-010): a client whose look finds no host must not hold it
    // while starting one.
    let project_lock = std::fs::File::open(fixture.root())?;
    rustix::fs::flock(
        &project_lock,
        rustix::fs::FlockOperation::NonBlockingLockExclusive,
    )?;
    let proxy = fixture
        .restart()
        .and_then(|()| Proxy::start(&fixture.root(), &old));
    pty::signal(tui.hoh()?, Signal::CONT)?;
    let proxy = proxy?;
    proxy.watch(tui.pty.len_probe());
    // The old stream is gone: its reader looks for the host again.
    proxy.looked()?;
    // The trigger: the reader's look is held by the proxy, the connection's host is still the one read before the
    // restart, and the selected block's read carries the old token to the real host, which answers 403.
    tui.key(b"\r")?;
    proxy.until("the first 403", |log| {
        log.iter()
            .any(|seen| matches!(seen, Seen::Answer { status: 403, .. }))
    })?;
    // The S4 201 proof, before any error text.
    tui.same(&kept, "after the 403")?;
    tui.screen_until("the stale connection named", |s| {
        s.lines()
            .next()
            .is_some_and(|top| top.contains("host 认证失效"))
            && s.contains("认证失效 stale")
    })?;
    // The host's own refusal is named, on the connection and in the block that met it; nothing is a success, and the
    // last snapshot is still there.
    let refused_now = |screen: &str, what: &str| {
        assert_eq!(
            refused_places(screen).ok(),
            Some([true; 2]),
            "{what}: not stale:\n{screen}"
        );
        // The check's own row in the list keeps the outcome it was recorded with: it is the last snapshot's.
        assert!(
            screen
                .lines()
                .filter(|line| !test_row(line))
                .all(|line| !line.contains("PASS") && !line.contains("（正文为空）")),
            "{what}: a success or an empty body:\n{screen}"
        );
        assert_eq!(
            snapshot_watermark(screen),
            Some(h_old),
            "{what}: the last snapshot's H:\n{screen}"
        );
    };
    let screen = tui.screen()?;
    refused_now(&screen, "after the 403");
    let block_403 = expansion(&screen, &format!("展开 message {big}"));
    one_line(&block_403, "  error 403 AUTH_REQUIRED");
    one_line(
        &block_403,
        "  detail HTTP 403 FORBIDDEN (missing or wrong X-HoH-Token)",
    );
    let (message, reading) = (format!("message {big}"), "读取中 0/66560 字节");
    let forbidden = "HTTP 403 FORBIDDEN (missing or wrong X-HoH-Token)";
    list.refused(&message, reading, forbidden, &mut screens);
    // The trigger left the block expanded; it is closed, so that the read below is one attempted while stale.
    tui.esc(0)?;
    let screen = tui.screen()?;
    refused_now(&screen, "with the block closed");
    assert!(
        screen.contains("host 答 403 FORBIDDEN"),
        "the connection's 403:\n{screen}"
    );
    assert!(
        row_of(&screen, live, "public.message").is_some(),
        "the last snapshot's rows:\n{screen}"
    );
    // What the host commits from here is not on the screen before the reconnect.
    let (_, unseen) = fixture.message("unseen403", "committed during the outage")?;
    // While stale: the selected block's segment read, the evidence block's resolution, the Task drawer, Enter on the
    // draft. Each is stopped in the client and says why; the draft stays.
    tui.key(b"\r")?;
    tui.screen_until("the block's read stopped", |s| {
        expansion(s, &format!("展开 message {big}"))
            .iter()
            .any(|l| l.contains("认证失效"))
    })?;
    tui.esc(0)?;
    tui.select(&evidence)?;
    tui.key(b"\r")?;
    tui.screen_until("the evidence read stopped", |s| {
        expansion(s, &format!("展开 evidence {evidence}"))
            .iter()
            .any(|l| l.contains("认证失效"))
    })?;
    tui.esc(0)?;
    palette_row(&mut tui, 7)?;
    tui.screen_until("the drawer's read stopped", |s| {
        s.contains("未能读取：认证失效")
    })?;
    let auth_stale = "AUTH_STALE the connection is stale after a 403; reconnect from the palette";
    list.refused(&message, reading, auth_stale, &mut screens);
    // Down to the last row (`live403`), then up to the evidence, which is over its check's row.
    let evidence_at = row_with("evidence.recorded").ok_or("no row of the evidence")?;
    for at in [committed.len() - 1]
        .into_iter()
        .chain((evidence_at..committed.len() - 1).rev())
    {
        list.selected = at;
        screens.push(list.want(false));
    }
    let what = format!("evidence {evidence}");
    list.refused(&what, "解析中（只读查询）", auth_stale, &mut screens);
    screens.extend((0..=7).map(Want::palette));
    let mut reads = Want::drawer(h_old, "读取中…");
    reads.passing = true;
    screens.push(reads);
    screens.push(Want::drawer(
        h_old,
        "未能读取：认证失效（host 答 403 FORBIDDEN）：未发送；在命令面板中选「重新连接」（connection.reconnect）",
    ));
    screens.push(list.want(false));
    list.focus = "editor";
    screens.push(list.want(false));
    // Esc closes the drawer, then leaves the list for the editor.
    for _ in 0..4 {
        if tui.screen()?.contains("> 焦点 editor") {
            break;
        }
        tui.esc(0)?;
    }
    tui.screen_until("the editor's focus", |s| s.contains("> 焦点 editor"))?;
    tui.key(b"\r")?;
    tui.screen_until("Enter refused in place", |s| {
        s.contains("未发送") && s.contains("重新连接")
    })?;
    assert_eq!(tui.kept()?.editor(), kept.editor(), "the draft stays");
    // The stream's reader would have opened again by now (it waits 500 ms after a failure).
    std::thread::sleep(Duration::from_millis(1500));
    let stale = proxy.log();
    let refused = stale
        .iter()
        .position(|seen| matches!(seen, Seen::Answer { status: 403, .. }))
        .ok_or("no 403")?;
    let after: Vec<&Seen> = stale[refused..]
        .iter()
        .filter(|seen| matches!(seen, Seen::Request { .. }))
        .collect();
    assert!(
        after.is_empty(),
        "after the first 403 no request reached the host (no old token, no host found again): {stale:?}"
    );
    assert!(
        stale[..refused].iter().all(|seen| match seen {
            Seen::Request { token, .. } => *token == Token::Old,
            Seen::Answer { status, .. } => *status == 403,
        }),
        "before it only the old token, refused: {stale:?}"
    );
    // connection.reconnect: the palette row just before Timeline. From here the proxy passes every request on.
    // Its getRun is held first: the health check passed and the connection is still stale, with the old snapshot. Then
    // that getRun gets no answer: the reconnect failed, says so, and nothing changed.
    let mark = stale.len();
    proxy.release();
    palette_at_before_last(&mut tui)?;
    tui.pty.send(b"\r")?;
    let get_run = format!("GET /v1/runs/{r1}");
    let asked = |log: &[Seen]| {
        log[mark..]
            .iter()
            .any(|seen| matches!(seen, Seen::Request { line, .. } if *line == get_run))
    };
    proxy.until("the reconnect's getRun", asked)?;
    let held = tui.screen()?;
    refused_now(&held, "while the reconnect's getRun is held");
    // No frame is drawn while hoh waits for that answer: what its connection is meanwhile is written down by itself, just
    // before the request. The refusal of before, still.
    assert_eq!(
        std::fs::read_to_string(fixture.home.join("auth403.holds/reconnect-getrun"))?,
        "host 答 403 FORBIDDEN",
        "the connection while the reconnect's getRun is awaited"
    );
    assert!(!held.contains("已重新连接"), "{held}");
    proxy.snapshot(SNAPSHOT_CLOSED);
    let failed = tui.screen_until("the reconnect failed", |s| s.contains("重新连接失败"))?;
    refused_now(&failed, "after a getRun without an answer");
    assert!(!failed.contains("已重新连接"), "{failed}");
    assert!(
        row_of(&failed, unseen, "public.message").is_none(),
        "an event of the new host before a snapshot of it:\n{failed}"
    );
    tui.fence()?;
    let tried = proxy.log();
    assert!(
        tried[mark..].iter().all(|seen| match seen {
            Seen::Request { line, token, .. } =>
                *token == Token::New && (line == "GET /healthz" || *line == get_run),
            Seen::Answer { .. } => true,
        }),
        "a reconnect without its snapshot opens nothing else: {tried:?}"
    );
    // Again, and now the getRun is answered. Its answer is held at the proxy until all that was drawn by then is read:
    // nothing can say what the host answered before the proxy passes it on.
    let mark = tried.len();
    proxy.snapshot(SNAPSHOT_ANSWER_HELD);
    palette_at_before_last(&mut tui)?;
    tui.pty.send(b"\r")?;
    proxy.until("the second reconnect's getRun", |log| {
        log[mark..]
            .iter()
            .any(|seen| matches!(seen, Seen::Request { line, .. } if *line == get_run))
    })?;
    proxy.holds_an_answer()?;
    tui.pty.drained(WAIT)?;
    proxy.snapshot(SNAPSHOT_PASSED);
    // The window the reconnect opens with replaces every message but the notice (FLKE-R-102). Until the notice is seen,
    // the proxy keeps that window's first page (FLAKE-61); the refusal's own message is still there with it.
    tui.screen_until("reconnected", |s| {
        s.contains("已重新连接")
            && s.contains("连接认证失效")
            && refused_places(s).is_ok_and(|places| places == [false; 2])
    })?;
    proxy.pass_window();
    // The refusal's message goes with the window, so no frame from before it is taken for one after it (FLKD2-R-100).
    tui.screen_until("the window installed, connected, the notice there", |s| {
        s.contains("已重新连接")
            && !s.contains("连接认证失效")
            && refused_places(s).is_ok_and(|places| places == [false; 2])
            && !s.contains("stale")
            && snapshot_watermark(s) >= Some(unseen)
            && row_of(s, unseen, "public.message").is_some()
    })?;
    // Every frame, from before the restart to now ([`refusal_on_frames`]).
    let answered = proxy.log()[mark..]
        .iter()
        .filter_map(|seen| match seen {
            Seen::Request { conn, line, .. } if *line == get_run => Some(*conn),
            _ => None,
        })
        .next()
        .and_then(|asked| {
            proxy.log().iter().find_map(|seen| match seen {
                Seen::Answer {
                    conn,
                    status: 200,
                    drawn,
                } if *conn == asked => *drawn,
                _ => None,
            })
        })
        .ok_or("the second reconnect's getRun was not answered 200")?;
    let frames = pty::frames_at(&tui.pty.output(), 0, ROWS, COLS)?;
    list.notices.push(
        "已返回编辑，未发送；修改草稿（可粘贴或接受历史），或按 Ctrl+J 换行后，再按 Enter 发送"
            .into(),
    );
    screens.push(list.want(false));
    // The palette to its end and one up (`palette_at_before_last`), and Enter there, twice; the first time in vain.
    for failed in [true, false] {
        screens.extend((0..PALETTE.len()).map(Want::palette));
        screens.push(Want::palette(PALETTE.len() - 2));
        screens.push(list.want(false));
        if failed {
            let at = list.notices.len() - 1;
            let why = "重新连接失败：the host closed the connection；连接仍认证失效";
            list.notices.insert(at, why.into());
            screens.push(list.want(false));
        }
    }
    refusal_on_every_frame(
        &frames,
        (state_from, &tui.fences, answered),
        &state,
        (&committed, &screens),
    )?;
    proxy.until("the stream opened again", |log| {
        log[mark..].iter().any(
            |seen| matches!(seen, Seen::Request { line, .. } if line.starts_with("GET /v1/events")),
        )
    })?;
    let log = proxy.log();
    let requests: Vec<(&str, Token)> = log[mark..]
        .iter()
        .filter_map(|seen| match seen {
            Seen::Request { line, token, .. } => Some((line.as_str(), *token)),
            Seen::Answer { .. } => None,
        })
        .collect();
    assert_eq!(
        requests.first(),
        Some(&("GET /healthz", Token::New)),
        "the reconnect reads host.json and finds the host first: {requests:?}"
    );
    assert!(
        requests.iter().all(|(_, token)| *token == Token::New),
        "every request after the reconnect carries the new token: {requests:?}"
    );
    let snapshot = requests
        .iter()
        .position(|(line, _)| *line == format!("GET /v1/runs/{r1}"))
        .ok_or_else(|| format!("no getRun snapshot: {requests:?}"))?;
    let stream = requests
        .iter()
        .position(|(line, _)| line.starts_with("GET /v1/events"))
        .ok_or("no stream")?;
    assert!(
        snapshot < stream,
        "the snapshot before the stream: {requests:?}"
    );
    assert_eq!(tui.kept()?.editor(), kept.editor(), "the draft stays");
    assert_eq!(fixture.host()?.commands_posted(), 0, "nothing was posted");
    no_osc_or_dcs(&tui.pty.output());
    assert_eq!(tui.detach()?, Some(0));
    drop(proxy);
    Ok(())
}

/// TEST-012-03: S5a's copied `Tui::fence` has the same shape as the keyboard fence (WINCH, then the
/// debug-record mtime, no drain). FLAKE-70's stale frame is that shape. The oracle is bytes after
/// SHOW_CURSOR, which the reader still holds while the record mtime has already changed.
#[test]
fn flake70_test_012_03_s5a_fence_waits_until_the_reader_drains() -> R {
    let fixture = Fixture::new("mouse = false\n")?;
    let mut tui = fixture.open("flake70-s5a")?;
    let from = tui.pty.output().len();
    let pause = tui
        .pty
        .pause_after_every(pty::SHOW_CURSOR, std::time::Duration::from_millis(600));
    tui.key("甲".as_bytes())?;
    let output = tui.pty.output();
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
