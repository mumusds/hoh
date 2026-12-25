//! Four-path delivery for AC-015-02 (M4-T07 S3b). Bytes are written to the outer terminal and observed
//! on the application PTY: STOP the application (pid and start time from a file the pane writes),
//! FIONREAD on `/proc/<pid>/fd/0`, then CONT. tmux SIGCONTs its own direct child, so a foreground
//! foreman owns the pane and `hoh` is that foreman's child. The child's stdin is the pane PTY slave.
//! A shell background job redirected from `/dev/tty` would leave fd 0 as the `/dev/tty` node, and this
//! test process (no controlling terminal) gets ENXIO when it opens that path.
//!
//! Lifetime (T07S3B-R-101/R-102): Drop ends what a test started by pid and start time. A test killed
//! by a signal runs no Drop, so the tmux client, the ssh client and the test sshd get
//! PR_SET_PDEATHSIG (`setpriv --pdeathsig TERM`), and the pane's foreman follows the test process
//! and ends its application when the test is gone (see `FOREMAN_PY`).
//!
//! Two kill windows are stated, not probed (S3b fix-3 residuals). (1) The test sshd. Between the spawn of `setpriv`
//! and its `prctl(PR_SET_PDEATHSIG)` (about a millisecond, by reading setpriv: it sets the flag, then execs) a SIGKILL
//! of the test gives that process no death signal: the test sshd, started before any foreman exists, then keeps
//! listening on its loopback port until it is ended by hand. The test can also die after the sshd started and before
//! `sshd.ident` is published (`start_sshd`): no record names that sshd then, so no foreman can end it by its
//! identity; only its PDEATHSIG does, when set. Either way the test's owned directory is left: nothing removes the
//! directory of a test that died (no record there proves whose it is; the sweep was withdrawn, LOW21-R-102), so a
//! `m4t07-s3b-*` directory left in TMPDIR is a person's to remove once its processes are gone. (2) Around the ssh
//! client on ssh_tmux at hoh's start, two different deaths, by reading. The ssh client killed alone (the test lives):
//! the SSH session ends and the remote tmux client with it, but the tmux server and its pane run on (no
//! `destroy-unattached`), so the foreman gets no hangup and finds the test alive; hoh runs until the test's drop
//! ends the tmux server, which ends the pane and its foreman (which ends hoh first), and the owned directory goes once
//! the foreman is gone. The test process dying: the ssh client's PDEATHSIG ends the SSH session the same way, and the
//! foreman, which checks the test process before it forks hoh and while hoh runs, finds it gone, ends hoh, TERMs the
//! sshd `sshd.ident` names and removes the owned directory (by its device and inode). No probe kills either there.
//!
//! Each test binary uses a subset of this module (the direct suite does not measure every path).
#![allow(dead_code)]

use super::super::pty::{self, Hoh, Pty, R};
use super::super::world::{self, World};
use super::WAIT;
use hoh_terminal_width::TMUX_CONFIG;
use serde_json::{Value, json};
use std::cell::RefCell;
use std::fs;
use std::io::{Read, Seek, Write};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const SHIFT_ENTER: &[u8] = b"\x1b[13;2u";
pub(crate) const SHIFT_CLAUSE: &str = "AC-015-02 identifiable Shift+Enter";
/// Why a path that rewrites Shift+Enter does not prove the clause (lead ruling Q3, docs/12).
const SHIFT_REASON: &str = "the wrapper delivers Shift+Enter as CR (tmux 3.6 without extended keys): \
     identifiable Shift+Enter is not applicable on this path (lead ruling Q3); Shift+Enter submits";

/// The raw SGR clauses of AC-015-02, written into the application PTY: the direct path only
/// (CR-028 section 4: a byte sent to a wrapper that intercepts it is not delivered).
pub(crate) const SGR_CASES: &[&str] = &[
    "sgr-coordinate-300",
    "sgr-truncated-x10",
    "sgr-bounded",
    "sgr-split-after-csi",
    "sgr-winch-stream",
];
/// The tmux mouse-capture clause: run on a tmux path's mouse-on variant.
pub(crate) const MOUSE_CAPTURE: &str = "mouse-capture-exit-pairing";

const CASES: &[&str] = &[
    "multiline",
    "shift-enter",
    "escape-timing",
    "layers",
    "history",
    "noops",
    "rearm",
    "palette-cancel",
    "detach-cancel",
    "ctrl-c",
    "armed-list",
    "rejected-paste",
    "rejected-history",
    "bounded-paste",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    Direct,
    Tmux { mouse: bool },
    Ssh,
    SshTmux { mouse: bool },
}

impl Kind {
    pub(crate) fn id(self) -> &'static str {
        match self {
            Kind::Direct => "direct",
            Kind::Tmux { .. } => "tmux",
            Kind::Ssh => "ssh",
            Kind::SshTmux { .. } => "ssh-tmux",
        }
    }

    fn mouse(self) -> bool {
        matches!(
            self,
            Kind::Tmux { mouse: true } | Kind::SshTmux { mouse: true }
        )
    }

    fn ssh(self) -> bool {
        matches!(self, Kind::Ssh | Kind::SshTmux { .. })
    }

    pub(super) fn tmux(self) -> bool {
        matches!(self, Kind::Tmux { .. } | Kind::SshTmux { .. })
    }

    /// Whether something stands between hoh and the outer terminal.
    pub(super) fn wrapped(self) -> bool {
        !matches!(self, Kind::Direct)
    }

    fn term(self) -> &'static str {
        if self.tmux() {
            "tmux-256color"
        } else {
            "xterm-256color"
        }
    }
}

struct Table {
    rows: Vec<(Vec<u8>, Vec<u8>)>,
}

thread_local! {
    static ACTIVE: std::cell::Cell<Kind> = const { std::cell::Cell::new(Kind::Direct) };
    static TABLE: RefCell<Table> = const { RefCell::new(Table { rows: Vec::new() }) };
    static RAN: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
    static NA: RefCell<Vec<&'static str>> = const { RefCell::new(Vec::new()) };
    /// S3 restore: the shell that started hoh stays up until `release` appears in this directory.
    static RETAIN: RefCell<Option<PathBuf>> = const { RefCell::new(None) };
}

/// Load the committed delivery table and select `kind`, without measuring. S3 sends only bytes the
/// manifest already lists, or blobs the table does not rewrite as a whole; measuring every clause
/// again would spend the budget on the recorder.
#[cfg(feature = "tui-acceptance")]
pub(crate) fn activate_committed(kind: Kind) -> R {
    let rows = committed_table(&manifest_path(&platform_id()?), kind)?;
    TABLE.with(|t| t.borrow_mut().rows = rows);
    ACTIVE.with(|k| k.set(kind));
    Ok(())
}

/// The delivery table `path` records for `kind`, of this machine only: what was measured with another tmux, ssh, sshd,
/// TERM or configuration is not this path's table (S3-4).
#[cfg(feature = "tui-acceptance")]
fn committed_table(path: &Path, kind: Kind) -> R<Vec<(Vec<u8>, Vec<u8>)>> {
    let doc: Value = serde_json::from_slice(&fs::read(path)?)?;
    let entry = &doc["paths"][kind.id()];
    if let Some(drift) = meta_drift(entry, &path_meta(kind)?) {
        return Err(format!("{} in {}: {drift}", kind.id(), path.display()).into());
    }
    let key = delivery_key(kind);
    let listed = entry[key]
        .as_array()
        .ok_or_else(|| format!("{}: manifest has no {key} table", kind.id()))?;
    let mut rows = Vec::with_capacity(listed.len());
    for row in listed {
        let sent = unhex(row["sent"].as_str().ok_or("delivery sent")?)?;
        let received = unhex(row["received"].as_str().ok_or("delivery received")?)?;
        rows.push((sent, received));
    }
    if rows.is_empty() {
        return Err(format!("{}: empty committed {key} table", kind.id()).into());
    }
    Ok(rows)
}

#[cfg(feature = "tui-acceptance")]
fn unhex(text: &str) -> R<Vec<u8>> {
    if !text.len().is_multiple_of(2) {
        return Err(format!("odd hex {text}").into());
    }
    (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&text[i..i + 2], 16).map_err(|e| e.to_string().into()))
        .collect()
}

/// While this guard is alive, [`launch`] puts a shell above hoh that stays until `dir/release` exists. For the launch
/// only: whoever launched then holds a [`Release`].
#[cfg(feature = "tui-acceptance")]
pub(crate) struct RetainGuard;

#[cfg(feature = "tui-acceptance")]
impl RetainGuard {
    pub(crate) fn enter(dir: &Path) -> Self {
        RETAIN.with(|slot| *slot.borrow_mut() = Some(dir.to_path_buf()));
        Self
    }
}

#[cfg(feature = "tui-acceptance")]
impl Drop for RetainGuard {
    fn drop(&mut self) {
        RETAIN.with(|slot| *slot.borrow_mut() = None);
    }
}

/// Ends the shell that waits for `dir/release`, at the latest when it is dropped. It is dropped before the client whose
/// session the shell is: a clause that fails in the middle then ends as fast as one that does not.
pub(crate) struct Release(Option<PathBuf>);

impl Release {
    pub(crate) fn on_drop(dir: &Path) -> Self {
        Release(Some(dir.join("release")))
    }

    pub(crate) fn now(&mut self) -> R {
        match self.0.take() {
            Some(at) => Ok(fs::write(at, b"")?),
            None => Err("the shell was released before".into()),
        }
    }

    fn keep(&mut self) {
        self.0 = None;
    }
}

impl Drop for Release {
    fn drop(&mut self) {
        if self.0.is_some() {
            let _ = self.now();
        }
    }
}

fn retain_dir() -> Option<PathBuf> {
    RETAIN.with(|slot| slot.borrow().clone())
}

pub(crate) fn active_kind() -> Kind {
    ACTIVE.with(|k| k.get())
}

pub(crate) fn clear_active() {
    ACTIVE.with(|k| k.set(Kind::Direct));
    TABLE.with(|t| t.borrow_mut().rows.clear());
    RAN.with(|r| r.borrow_mut().clear());
    NA.with(|n| n.borrow_mut().clear());
    RETAIN.with(|slot| *slot.borrow_mut() = None);
}

/// Drop clears the thread-local path so a later test on the same thread starts from direct/identity.
pub(crate) struct PathScope;

impl PathScope {
    pub(crate) fn enter() -> Self {
        Self
    }
}

impl Drop for PathScope {
    fn drop(&mut self) {
        clear_active();
    }
}

pub(crate) fn clear_ran() {
    RAN.with(|r| r.borrow_mut().clear());
    NA.with(|n| n.borrow_mut().clear());
}

/// A case reached its end: recorded after its last assertion, so an early return is not a run
/// (T07S3B-R-206). `began` stays a no-op marker at the entry for the logs.
pub(crate) fn began(_name: &str) {}

pub(crate) fn finished(name: &str) {
    RAN.with(|r| r.borrow_mut().push(name.to_owned()));
}

pub(crate) fn ran() -> Vec<String> {
    RAN.with(|r| r.borrow().clone())
}

pub(crate) fn not_applicable() -> Vec<&'static str> {
    NA.with(|n| n.borrow().clone())
}

pub(crate) fn record_na(clause: &'static str) {
    NA.with(|n| {
        if !n.borrow().contains(&clause) {
            n.borrow_mut().push(clause);
        }
    });
}

pub(crate) fn expected(sent: &[u8]) -> Vec<u8> {
    TABLE.with(|t| {
        t.borrow()
            .rows
            .iter()
            .find(|(s, _)| s == sent)
            .map(|(_, r)| r.clone())
            .unwrap_or_else(|| sent.to_vec())
    })
}

/// How many bytes the active path delivers for `sent`, when the delivery table says so: the direct
/// path (no table), a path whose every row is identity, or a write that is itself a row. `None`
/// for a multi-key write on a path that rewrites some keys (T07S3B-R-211).
pub(crate) fn expected_len(sent: &[u8]) -> Option<usize> {
    TABLE.with(|t| {
        let table = t.borrow();
        if let Some((_, received)) = table.rows.iter().find(|(s, _)| s == sent) {
            return Some(received.len());
        }
        table.rows.iter().all(|(s, r)| s == r).then_some(sent.len())
    })
}

pub(crate) fn shift_enter_identifiable() -> bool {
    expected(SHIFT_ENTER) == SHIFT_ENTER
}

/// Cases that were not recorded. Empty when `ran` is the full required set, in order.
pub(crate) fn missing_cases(ran: &[impl AsRef<str>]) -> Vec<&'static str> {
    let got: Vec<&str> = ran.iter().map(|s| s.as_ref()).collect();
    CASES.iter().copied().filter(|c| !got.contains(c)).collect()
}

pub(crate) fn assert_cases() -> R {
    let got = RAN.with(|r| r.borrow().clone());
    let missing = missing_cases(&got);
    let keyboard = got.iter().filter(|c| CASES.contains(&c.as_str())).count();
    if !missing.is_empty() || keyboard != CASES.len() {
        return Err(format!("keyboard cases finished {got:?}; missing {missing:?}").into());
    }
    Ok(())
}

/// The cases a variant of `kind` must finish: the keyboard set, the raw SGR clauses on the direct
/// path, the mouse-capture clause on a tmux path with tmux's mouse on.
pub(crate) fn required_cases(kind: Kind) -> Vec<&'static str> {
    let mut want: Vec<&'static str> = CASES.to_vec();
    if matches!(kind, Kind::Direct) {
        want.extend(SGR_CASES);
    }
    if kind.mouse() {
        want.push(MOUSE_CAPTURE);
    }
    want
}

/// One finished variant, appended to `HOH_TUI_MATRIX_RECORD` (tui-pty.sh hands it to the gate):
/// path, tmux mouse, the cases that reached their end, and what was not applicable, with why and the
/// delivery row it rests on (T07S3B-R-204, R-206). Also printed to stderr.
pub(crate) fn record_variant(kind: Kind) -> R {
    let ran = ran();
    let want = required_cases(kind);
    let missing: Vec<&str> = want
        .iter()
        .copied()
        .filter(|c| !ran.iter().any(|r| r == c))
        .collect();
    if !missing.is_empty() {
        return Err(format!(
            "{} (tmux mouse {}): cases not finished {missing:?}; finished {ran:?}",
            kind.id(),
            kind.mouse()
        )
        .into());
    }
    let record = json!({
        "path": kind.id(),
        "tmux_mouse": kind.mouse(),
        "cases": ran,
        "not_applicable": na_entries(kind, &not_applicable())?,
    });
    eprintln!("S3B_VARIANT {record}");
    if let Some(path) = std::env::var_os("HOH_TUI_MATRIX_RECORD") {
        let mut file = fs::OpenOptions::new()
            .append(true)
            .create(true)
            .open(path)?;
        file.write_all(format!("{record}\n").as_bytes())?;
    }
    Ok(())
}

/// One finished width of the last-column cases (`keyboard/width.rs`) or one path's corpus (`keyboard/corpus.rs`),
/// appended to the same file for the gate.
#[allow(dead_code)]
// only the matrix records them
pub(super) fn record_width(record: &Value) -> R {
    // The bytes it was judged from stay in the record file.
    let mut said = record.clone();
    said.as_object_mut().map(|r| r.remove("judged_from"));
    eprintln!("S4B2B_WIDTH {said}");
    if let Some(path) = std::env::var_os("HOH_TUI_MATRIX_RECORD") {
        let mut file = fs::OpenOptions::new()
            .append(true)
            .create(true)
            .open(path)?;
        file.write_all(format!("{record}\n").as_bytes())?;
    }
    Ok(())
}

/// One finished S3 clause on one path (`keyboard/clauses.rs`). No `width_columns` and no `tmux_mouse`,
/// so the width and keyboard gates do not read it as one of theirs.
#[allow(dead_code)]
pub(crate) fn record_clause(path_id: &str, clause: &str) -> R {
    let record = json!({
        "path": path_id,
        "clause": clause,
        "cases": [clause],
    });
    eprintln!("S4B2S3_CLAUSE {record}");
    if let Some(path) = std::env::var_os("HOH_TUI_MATRIX_RECORD") {
        let mut file = fs::OpenOptions::new()
            .append(true)
            .create(true)
            .open(path)?;
        file.write_all(format!("{record}\n").as_bytes())?;
    }
    Ok(())
}

/// The not-applicable entries for clauses `na`, each with its reason and the measured delivery row.
fn na_entries(kind: Kind, na: &[&str]) -> R<Value> {
    let mut out = Vec::new();
    for clause in na {
        if *clause != SHIFT_CLAUSE {
            return Err(format!("{}: unknown not-applicable clause {clause}", kind.id()).into());
        }
        out.push(json!({
            "clause": clause,
            "reason": SHIFT_REASON,
            "delivery_row": {"sent": hex(SHIFT_ENTER), "received": hex(&expected(SHIFT_ENTER))},
        }));
    }
    Ok(Value::Array(out))
}

/// What a delivery table makes not applicable: Shift+Enter that does not arrive as itself.
fn na_from_rows(rows: &[(Vec<u8>, Vec<u8>)]) -> R<Value> {
    let shift = rows
        .iter()
        .find(|(sent, _)| sent.as_slice() == SHIFT_ENTER)
        .ok_or("delivery table has no Shift+Enter row")?;
    if shift.1.as_slice() == SHIFT_ENTER {
        return Ok(json!([]));
    }
    Ok(json!([{
        "clause": SHIFT_CLAUSE,
        "reason": SHIFT_REASON,
        "delivery_row": {"sent": hex(SHIFT_ENTER), "received": hex(&shift.1)},
    }]))
}

pub(crate) fn assert_shift_enter_policy(kind: Kind) -> R {
    let got = expected(SHIFT_ENTER);
    let recorded = NA.with(|n| n.borrow().contains(&SHIFT_CLAUSE));
    if kind.tmux() {
        if got.as_slice() != b"\r" {
            return Err(format!("tmux Shift+Enter arrived as {}, not CR", hex(&got)).into());
        }
        if !recorded {
            return Err(
                "tmux path did not record identifiable Shift+Enter as not applicable".into(),
            );
        }
    } else if got.as_slice() != SHIFT_ENTER {
        return Err(format!("{} Shift+Enter was rewritten to {}", kind.id(), hex(&got)).into());
    } else if recorded {
        return Err("non-tmux path recorded Shift+Enter as not applicable".into());
    }
    Ok(())
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub(crate) struct Launched {
    pub child: Hoh,
    pub app_pid: u32,
    pub start: String,
    pub status_file: Option<PathBuf>,
    pub supervision: Option<Supervision>,
}

pub(crate) struct Supervision {
    temp: OwnedTemp,
    sshd: Option<std::process::Child>,
    sshd_start: Option<String>,
    tmux_socket: Option<PathBuf>,
    tmux_server: Option<(u32, String)>,
}

impl Supervision {
    /// What this path's own tmux server prints for `args`; `None` when the path has no tmux.
    #[allow(dead_code)]
    // only the matrix asks
    pub(super) fn tmux(&self, args: &[&str]) -> R<Option<String>> {
        self.tmux_by(args, Instant::now() + WAIT)
    }

    /// [`Supervision::tmux`], which answers before `end` or fails.
    pub(super) fn tmux_by(&self, args: &[&str], end: Instant) -> R<Option<String>> {
        let Some(sock) = &self.tmux_socket else {
            return Ok(None);
        };
        let mut command = Command::new(tmux_bin()?);
        command.arg("-S").arg(sock).args(args).env_clear();
        command
            .env("PATH", "/usr/bin:/bin")
            .env("LC_ALL", "C.UTF-8");
        let out = output_by(&mut command, end).map_err(|e| format!("tmux {args:?}: {e}"))?;
        if !out.status.success() {
            return Err(format!("tmux {args:?}: {}", String::from_utf8_lossy(&out.stderr)).into());
        }
        Ok(Some(String::from_utf8(out.stdout)?))
    }
}

/// What `command` wrote once it has ended. At `end` it is KILLed and reaped, and that is an error (S3-19). It writes to files:
/// a pipe nobody empties would hold it.
fn output_by(command: &mut Command, end: Instant) -> R<std::process::Output> {
    let (mut out, mut err) = (tempfile::tempfile()?, tempfile::tempfile()?);
    command.stdin(Stdio::null());
    command.stdout(out.try_clone()?).stderr(err.try_clone()?);
    let status = reaped_by(command.spawn()?, end)?;
    let read = |file: &mut fs::File| -> R<Vec<u8>> {
        let mut bytes = Vec::new();
        file.rewind()?;
        file.read_to_end(&mut bytes)?;
        Ok(bytes)
    };
    Ok(std::process::Output {
        status,
        stdout: read(&mut out)?,
        stderr: read(&mut err)?,
    })
}

/// The end of `child`, which is reaped however this ends. One that is seen only behind `end` is late (S3-29).
fn reaped_by(mut child: std::process::Child, end: Instant) -> R<std::process::ExitStatus> {
    loop {
        let ended = child.try_wait()?;
        if let Some(status) = ended
            && Instant::now() < end
        {
            return Ok(status);
        }
        if ended.is_some() {
            return Err(format!("pid {} ended, but not in time", child.id()).into());
        }
        if Instant::now() >= end {
            child.kill()?;
            child.wait()?;
            return Err(format!("pid {} did not end in time and was killed", child.id()).into());
        }
        std::thread::sleep(Duration::from_millis(2));
    }
}

struct OwnedTemp {
    path: PathBuf,
    dev: u64,
    ino: u64,
    /// A pane running [`FOREMAN_PY`] was started for this directory.
    foreman: bool,
}

impl OwnedTemp {
    fn new() -> R<Self> {
        // Parent is `env::temp_dir()` (TMPDIR), as the keyboard Fixture's. A literal home path fails the
        // machine-path scan. The path is made absolute: the tmux pane (`-c project`) and the SSH remote
        // (its login directory) resolve it from another cwd than this test's (T07S3B-R-100).
        let made = tempfile::Builder::new()
            .prefix("m4t07-s3b-")
            .tempdir()?
            .keep();
        let path = fs::canonicalize(&made)?;
        if !path.is_absolute() {
            return Err(format!("temp dir {} is not absolute", path.display()).into());
        }
        let meta = fs::symlink_metadata(&path)?;
        let owned = Self {
            path,
            dev: meta.dev(),
            ino: meta.ino(),
            foreman: false,
        };
        let start = hoh_agents::identity::start_id(std::process::id())?.unwrap_or_default();
        fs::write(
            owned.path.join("owner.json"),
            serde_json::to_vec(&json!({
                "pid": std::process::id(),
                "start": start,
                "task": "M4-T07-s3b",
            }))?,
        )?;
        Ok(owned)
    }
}

/// `tmux -S <sock> kill-server`, at most 5 s (T07S3B-R-107); the caller then KILLs the server by its
/// registered pid and start time. The tmux command itself is this test's child. Like every tmux
/// command here it sees PATH only, nothing of the test's environment (T07S3B-R-301).
pub(crate) fn kill_server(bin: &Path, sock: &Path) {
    if let Ok(mut kill) = Command::new(bin)
        .args(["-S"])
        .arg(sock)
        .arg("kill-server")
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    {
        let end = Instant::now() + Duration::from_secs(5);
        while kill.try_wait().ok().flatten().is_none() && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(20));
        }
        if kill.try_wait().ok().flatten().is_none() {
            let _ = kill.kill();
            let _ = kill.wait();
        }
    }
}

/// The path an `OwnedTemp` gets. A relative path resolves against each process's own cwd: the
/// tmux pane (`-c project`) and the SSH remote (its login directory) would look elsewhere (T07S3B-R-100).
pub(crate) fn owned_temp_path() -> R<PathBuf> {
    let owned = OwnedTemp::new()?;
    Ok(owned.path.clone())
}

/// What `foreman.ident` in an owned directory says of the foreman that published it (LOW21-R-103).
#[derive(Debug, PartialEq)]
enum Foreman {
    /// No `foreman.ident`: none published yet, or none started ([`OwnedTemp::foreman`] tells).
    Absent,
    /// The recorded process runs: the same start time, not a zombie.
    Alive(u32, String),
    /// The recorded process has ended: its pid is free, another process's (another start time), or a zombie's.
    Gone,
    /// The record cannot be read or parsed, or the process cannot be looked at: nothing is proven.
    Unknown(String),
}

/// The state of the foreman `dir/foreman.ident` records: exactly `<pid> <start>\n`, which [`FOREMAN_PY`] publishes
/// whole (written to a file of its own, then renamed over that name).
fn foreman_state(dir: &Path) -> Foreman {
    let text = match fs::read_to_string(dir.join("foreman.ident")) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Foreman::Absent,
        Err(e) => return Foreman::Unknown(format!("foreman.ident not readable: {e}")),
    };
    let recorded = text
        .strip_suffix('\n')
        .and_then(|line| line.split_once(' '))
        .and_then(|(pid, start)| {
            let pid = pid.parse::<u32>().ok().filter(|pid| *pid > 1)?;
            (!start.is_empty() && start.bytes().all(|b| b.is_ascii_digit()))
                .then(|| (pid, start.to_owned()))
        });
    let Some((pid, start)) = recorded else {
        return Foreman::Unknown(format!("foreman.ident not `<pid> <start>`: {text:?}"));
    };
    match standing(Path::new("/proc"), pid, &start) {
        Standing::There => Foreman::Alive(pid, start),
        Standing::Gone | Standing::Another | Standing::Zombie => Foreman::Gone,
        Standing::Unread(why) => Foreman::Unknown(why),
    }
}

/// What `/proc` says of the process that had this pid and start time (S3-20). Three of the answers prove that it has ended.
#[derive(Clone, Debug, PartialEq)]
enum Standing {
    There,
    /// No process has its pid.
    Gone,
    /// Its pid is another process's.
    Another,
    /// It has ended and nobody has reaped it.
    Zombie,
    /// Nothing is proven: the process is there, or was, and its state or start time could not be read.
    Unread(String),
}

/// `proc` is `/proc`, or a directory of a test's own in its place.
fn standing(proc: &Path, pid: u32, start: &str) -> Standing {
    let at = proc.join(pid.to_string()).join("stat");
    let stat = match fs::read(&at) {
        Ok(stat) => stat,
        Err(e)
            if e.kind() == std::io::ErrorKind::NotFound
                || e.raw_os_error() == Some(rustix::io::Errno::SRCH.raw_os_error()) =>
        {
            return Standing::Gone;
        }
        Err(e) => return Standing::Unread(format!("{}: {e}", at.display())),
    };
    let fields: Vec<&str> = hoh_agents::identity::after_command_name(&stat)
        .map(|rest| rest.split_whitespace().collect())
        .unwrap_or_default();
    match (fields.first(), fields.get(19)) {
        (Some(_), Some(now)) if *now != start => Standing::Another,
        (Some(&("Z" | "X")), _) => Standing::Zombie,
        (Some(_), Some(_)) => Standing::There,
        _ => Standing::Unread(format!("{} has no state or start time", at.display())),
    }
}

/// How long an owned directory's drop waits for its foreman before it KILLs it (then 2 s more).
const FOREMAN_WAIT: Duration = Duration::from_secs(5);

/// Whether the owned directory `dir` may go as far as its foreman is concerned (T08S2-R-201, LOW21-R-103): the foreman
/// `foreman.ident` records is proven gone, or none was started for it (`started` false: the two launches that start a
/// pane running [`FOREMAN_PY`], `launch_wrapped` and `measure`, set it before they start one) and none is recorded. A
/// foreman writes its status files after its child ends, which may be after the test's last step: removing the
/// directory meanwhile once left a `rec.status` behind. It waits up to `wait`; a foreman alive then is KILLed by its
/// pid and start time and waited for 2 s more. Alive, unknown, or (one started) absent at that deadline keeps the
/// directory: its exact path and the state are written to stderr.
fn foreman_settled(dir: &Path, started: bool, wait: Duration) -> bool {
    let mut deadline = Instant::now() + wait;
    let mut killed = false;
    loop {
        let state = foreman_state(dir);
        match &state {
            Foreman::Gone => return true,
            Foreman::Absent if !started => return true,
            _ => {}
        }
        if Instant::now() >= deadline {
            if let Foreman::Alive(pid, start) = &state
                && !killed
            {
                let _ = hoh_agents::identity::signal_if_same(
                    *pid,
                    start,
                    rustix::process::Signal::KILL,
                );
                killed = true;
                deadline = Instant::now() + Duration::from_secs(2);
                continue;
            }
            eprintln!(
                "owned temp {} kept: its foreman is not proven gone at the deadline: {state:?}",
                dir.display()
            );
            return false;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Whether `child` was reaped within `bound`, polled: never a blocking wait, which a KILL that failed would make
/// endless (LOW21-R-109).
fn reaped_within(child: &mut std::process::Child, bound: Duration) -> bool {
    let end = Instant::now() + bound;
    loop {
        if child.try_wait().ok().flatten().is_some() {
            return true;
        }
        if Instant::now() >= end {
            return false;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

impl Drop for OwnedTemp {
    /// Removed when it is still the directory made (device and inode, looked at before and after the wait) and its
    /// foreman is proven gone or none was started ([`foreman_settled`]); else kept, its path and why on stderr. A
    /// removal that fails is recorded on stderr with the exact path, the error and what is left (T08S2-R-201).
    fn drop(&mut self) {
        let same = |path: &Path| {
            fs::symlink_metadata(path)
                .is_ok_and(|meta| meta.dev() == self.dev && meta.ino() == self.ino)
        };
        if !same(&self.path)
            || !foreman_settled(&self.path, self.foreman, FOREMAN_WAIT)
            || !same(&self.path)
        {
            return;
        }
        if let Err(e) = fs::remove_dir_all(&self.path) {
            let left: Vec<String> = fs::read_dir(&self.path)
                .map(|d| {
                    d.flatten()
                        .map(|e| e.file_name().to_string_lossy().into_owned())
                        .collect()
                })
                .unwrap_or_default();
            eprintln!(
                "owned temp {} not removed: {e}; left: {left:?}",
                self.path.display()
            );
        }
    }
}

impl Drop for Supervision {
    fn drop(&mut self) {
        preserve_temp(&self.temp.path);
        if let Some(sock) = &self.tmux_socket {
            if let Ok(bin) = tmux_bin() {
                kill_server(&bin, sock);
            }
            if let Some((pid, start)) = &self.tmux_server {
                let end = Instant::now() + Duration::from_secs(2);
                while hoh_agents::identity::start_id(*pid)
                    .ok()
                    .flatten()
                    .as_deref()
                    == Some(start.as_str())
                    && Instant::now() < end
                {
                    std::thread::sleep(Duration::from_millis(20));
                }
                if hoh_agents::identity::start_id(*pid)
                    .ok()
                    .flatten()
                    .as_deref()
                    == Some(start.as_str())
                {
                    let _ = hoh_agents::identity::signal_if_same(
                        *pid,
                        start,
                        rustix::process::Signal::KILL,
                    );
                }
            }
        }
        if let Some(child) = self.sshd.as_mut() {
            let pid = child.id();
            if self.sshd_start.as_deref().is_some_and(|start| {
                hoh_agents::identity::start_id(pid)
                    .ok()
                    .flatten()
                    .as_deref()
                    == Some(start)
            }) {
                let start = self.sshd_start.clone().unwrap_or_default();
                let _ = hoh_agents::identity::signal_if_same(
                    pid,
                    &start,
                    rustix::process::Signal::TERM,
                );
                let end = Instant::now() + Duration::from_secs(2);
                loop {
                    if child.try_wait().ok().flatten().is_some() {
                        break;
                    }
                    if Instant::now() >= end {
                        if hoh_agents::identity::start_id(pid)
                            .ok()
                            .flatten()
                            .as_deref()
                            == Some(start.as_str())
                        {
                            let _ = hoh_agents::identity::signal_if_same(
                                pid,
                                &start,
                                rustix::process::Signal::KILL,
                            );
                        }
                        if !reaped_within(child, Duration::from_secs(2)) {
                            eprintln!(
                                "test sshd {pid} not reaped 2 s after its KILL: left, not waited on"
                            );
                        }
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(20));
                }
            }
        }
        // The owned directory goes last (its drop, after this): it waits for the foreman, which the end of the tmux
        // server and the sshd ends (`foreman_settled`).
    }
}

fn preserve_temp(dir: &Path) {
    let Some(root) = std::env::var_os("HOH_S3B_EVIDENCE") else {
        return;
    };
    let dest = PathBuf::from(root).join(format!(
        "temp-{}-{}",
        std::process::id(),
        dir.file_name().and_then(|s| s.to_str()).unwrap_or("dir")
    ));
    let _ = fs::create_dir_all(&dest);
    if let Ok(entries) = fs::read_dir(dir) {
        for entry in entries.flatten() {
            let name = entry.file_name();
            // The test sshd's private host and user keys stay out of shared evidence (T07S3B-R-106).
            if name == "host" || name == "user" {
                continue;
            }
            let _ = fs::copy(entry.path(), dest.join(name));
        }
    }
}

fn tmux_bin() -> R<PathBuf> {
    ["/usr/bin/tmux", "/bin/tmux"]
        .iter()
        .map(PathBuf::from)
        .find(|p| p.exists())
        .ok_or_else(|| "tmux is not installed (/usr/bin/tmux, /bin/tmux)".into())
}

fn setsid_bin() -> R<PathBuf> {
    ["/usr/bin/setsid", "/bin/setsid"]
        .iter()
        .map(PathBuf::from)
        .find(|p| p.exists())
        .ok_or_else(|| "setsid is not installed".into())
}

/// `setpriv --pdeathsig TERM -- <program>`: the kernel sends TERM when the spawning test thread
/// ends, also when the test is killed by a signal and runs no Drop (T07S3B-R-101/R-102). setpriv
/// sets PR_SET_PDEATHSIG and execs: the pid and start time stay the program's.
fn setpriv_bin() -> R<PathBuf> {
    ["/usr/bin/setpriv", "/bin/setpriv"]
        .iter()
        .map(PathBuf::from)
        .find(|p| p.exists())
        .ok_or_else(|| "setpriv is not installed".into())
}

fn pdeath_args(program: &Path) -> Vec<String> {
    vec![
        "--pdeathsig".into(),
        "TERM".into(),
        "--".into(),
        program.display().to_string(),
    ]
}

fn sh_quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', "'\\''"))
}

pub(crate) fn tmux_config(mouse: bool) -> String {
    if mouse {
        TMUX_CONFIG.replace("set -g mouse off\n", "set -g mouse on\n")
    } else {
        TMUX_CONFIG.to_owned()
    }
}

fn digest_file(path: &Path) -> R<String> {
    Ok(world::sha256_hex(&fs::read(path)?))
}

fn command_version(program: &Path, args: &[&str]) -> R<String> {
    let out = Command::new(program).args(args).output()?;
    let mut text = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    if text.is_empty() {
        text = String::from_utf8_lossy(&out.stderr).trim().to_owned();
    }
    Ok(text.lines().next().unwrap_or("").to_owned())
}

pub(crate) fn platform_id() -> R<String> {
    let text = fs::read_to_string("/etc/os-release")?;
    let mut id = None;
    let mut version = None;
    for line in text.lines() {
        if let Some(v) = line.strip_prefix("ID=") {
            id = Some(v.trim().trim_matches('"').to_owned());
        } else if let Some(v) = line.strip_prefix("VERSION_ID=") {
            version = Some(v.trim().trim_matches('"').to_owned());
        }
    }
    let arch = String::from_utf8(Command::new("uname").arg("-m").output()?.stdout)?;
    Ok(format!(
        "{}-{}-{}",
        id.ok_or("os-release ID")?,
        version.ok_or("os-release VERSION_ID")?,
        arch.trim()
    ))
}

/// The test infrastructure record ([`infra_path`]), parsed.
pub(crate) fn read_infra() -> R<Value> {
    read_infra_at(&infra_path(), std::env::var_os("HOH_TEST_INFRA").is_some())
}

/// The record at `path`. One that cannot be read says how to get it (S5D-004): a fresh clone has no
/// `.hoh-dev/test-infra.json` until `scripts/dev/test-infra.sh` writes it, or `HOH_TEST_INFRA` names one. A path that
/// variable gave is not printed (variable names only).
fn read_infra_at(path: &Path, named_by_env: bool) -> R<Value> {
    let bytes = fs::read(path).map_err(|e| {
        let what = if named_by_env {
            "the file HOH_TEST_INFRA names".to_owned()
        } else {
            path.display().to_string()
        };
        format!(
            "test infrastructure record {what} not readable ({e}): run scripts/dev/test-infra.sh in this checkout, \
             or set HOH_TEST_INFRA to the test-infra.json it wrote"
        )
    })?;
    Ok(serde_json::from_slice(&bytes)?)
}

pub(crate) fn infra_path() -> PathBuf {
    if let Some(path) = std::env::var_os("HOH_TEST_INFRA") {
        return PathBuf::from(path);
    }
    let beside = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.hoh-dev/test-infra.json");
    if beside.is_file() {
        return beside;
    }
    PathBuf::from(".hoh-dev/test-infra.json")
}

pub(crate) fn manifest_path(platform: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures/tui-matrix")
        .join(format!("{platform}.json"))
}

/// Why the formal matrix must not run. `None` only when the check id, platform and four paths agree.
pub(crate) fn gate_problem(
    check_id: Option<&str>,
    manifest: &Value,
    platform: &str,
) -> Option<String> {
    if check_id != Some("tui-pty") {
        return Some(format!("HOH_CHECK_ID must be tui-pty, got {check_id:?}"));
    }
    if manifest.get("platform").and_then(|v| v.as_str()) != Some(platform) {
        return Some(format!(
            "platform manifest is {:?}, this machine is {platform}",
            manifest.get("platform")
        ));
    }
    let Some(paths) = manifest.get("paths").and_then(|v| v.as_object()) else {
        return Some("platform manifest has no paths object".into());
    };
    for id in hoh_terminal_width::PATHS {
        let Some(entry) = paths.get(id) else {
            return Some(format!("platform manifest has no path {id}"));
        };
        match entry.get("delivery").and_then(|v| v.as_array()) {
            Some(rows) if !rows.is_empty() => {}
            _ => return Some(format!("path {id} has no delivery table")),
        }
    }
    None
}

pub(crate) fn enforce() {
    // The formal matrix compares the committed manifest; it never rewrites it (T07S3B-R-210).
    if std::env::var_os("HOH_S3B_WRITE_MANIFEST").is_some() {
        panic!("HOH_S3B_WRITE_MANIFEST is set: the formal matrix compares, it does not record");
    }
    let check_id = std::env::var("HOH_CHECK_ID").ok();
    let platform = platform_id().unwrap_or_else(|e| panic!("platform id: {e}"));
    let path = manifest_path(&platform);
    let bytes = fs::read(&path).unwrap_or_else(|e| {
        panic!(
            "platform manifest {} is required for tui_matrix ({e})",
            path.display()
        )
    });
    let manifest: Value = serde_json::from_slice(&bytes)
        .unwrap_or_else(|e| panic!("platform manifest is not JSON: {e}"));
    if let Some(problem) = gate_problem(check_id.as_deref(), &manifest, &platform) {
        panic!("{problem}");
    }
}

pub(crate) fn enforce_if_matrix() {
    let name = std::env::current_exe()
        .ok()
        .and_then(|p| p.file_name().map(|s| s.to_string_lossy().into_owned()))
        .unwrap_or_default();
    if name.starts_with("tui_matrix") {
        enforce();
    }
}

fn wait_app(pidfile: &Path, want: &str) -> R<(u32, String)> {
    let end = Instant::now() + WAIT;
    let mut last = String::from("pid file missing");
    while Instant::now() < end {
        if let Ok(text) = fs::read_to_string(pidfile) {
            let mut lines = text.lines();
            if let (Some(pid_s), Some(start)) = (lines.next(), lines.next())
                && let Ok(pid) = pid_s.parse::<u32>()
            {
                let same = hoh_agents::identity::start_id(pid)?.as_deref() == Some(start);
                if same {
                    match fs::read_link(format!("/proc/{pid}/exe")) {
                        Ok(exe) => {
                            let name = exe.file_name().and_then(|s| s.to_str()).unwrap_or("");
                            let ok = if want == "hoh" {
                                name == "hoh" || name.starts_with("hoh ")
                            } else {
                                name.starts_with("python")
                            };
                            if ok {
                                if want == "hoh" {
                                    let link = fs::read_link(format!("/proc/{pid}/fd/0"))
                                        .map_err(|e| format!("application stdin: {e}"))?;
                                    let text = link.to_string_lossy();
                                    if !text.starts_with("/dev/pts/") {
                                        return Err(format!(
                                                "application stdin is {text}; FIONREAD needs the pane PTY slave"
                                            )
                                            .into());
                                    }
                                }
                                return Ok((pid, start.to_owned()));
                            }
                            last = format!("exe is {name}");
                        }
                        Err(e) => last = e.to_string(),
                    }
                } else {
                    last = format!("start time of {pid} changed");
                }
            }
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    Err(format!("{}: {last}", pidfile.display()).into())
}

/// The terminal a started program gets: the tests' [`Pty`], or the corpus test's own, which answers its reports itself
/// (`keyboard/corpus.rs`).
pub(super) trait Slave {
    fn stdio(&self) -> R<Stdio>;
}

impl Slave for Pty {
    fn stdio(&self) -> R<Stdio> {
        Pty::stdio(self)
    }
}

fn spawn_raw(
    pty: &dyn Slave,
    program: &Path,
    args: &[String],
    env: &[(&str, &std::ffi::OsStr)],
) -> R<Hoh> {
    let mut command = Command::new(setsid_bin()?);
    command.arg("--ctty").arg(program).args(args);
    command
        .env_clear()
        .envs(env.iter().copied())
        .stdin(pty.stdio()?)
        .stdout(pty.stdio()?)
        .stderr(pty.stdio()?);
    let child = Hoh(command.spawn()?);
    let pid = child.0.id();
    let end = Instant::now() + Duration::from_secs(10);
    loop {
        let stat = fs::read(format!("/proc/{pid}/stat")).unwrap_or_default();
        let fields = hoh_agents::identity::after_command_name(&stat)
            .map(|s| s.split_whitespace().map(str::to_owned).collect::<Vec<_>>())
            .unwrap_or_default();
        // After the command name: 0 state, 1 ppid, 2 pgrp, 3 session, 4 tty_nr (identity::start_id).
        let session = fields.get(3).and_then(|s| s.parse::<u32>().ok());
        let tty = fields
            .get(4)
            .and_then(|s| s.parse::<u32>().ok())
            .unwrap_or(0);
        if session == Some(pid) && tty != 0 {
            break;
        }
        if Instant::now() > end {
            return Err(format!("{program:?} did not take the terminal").into());
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    Ok(child)
}

/// stat fields after the command name: state, ppid, pgrp, session, tty_nr are indices 0..5.
fn pane_script(body: &str) -> String {
    format!("#!/bin/sh\n{body}\n")
}

fn hoh_body(project: &Path, foreman: &Path, foreman_env: &str, env: &[(String, String)]) -> String {
    let exports = env
        .iter()
        .map(|(k, v)| format!("export {k}={}", sh_quote(v)))
        .collect::<Vec<_>>()
        .join("\n");
    // Foreground `exec` keeps the pane PTY as stdin. The foreman forks `hoh`, so STOP hits the
    // application and not tmux's direct child. See the module comment for the `/dev/tty` ENXIO.
    format!(
        "{exports}\ncd {}\n{foreman_env}exec /usr/bin/python3 {}\n",
        sh_quote(&project.display().to_string()),
        sh_quote(&foreman.display().to_string()),
    )
}

/// Inherits the pane PTY, forks the application (`HOH_CHILD_ARGV`) with that slave as stdin, records
/// its pid and start time, then the shell-style wait status (128+signal). `fields[19]` is
/// `starttime`, matching `identity::start_id`.
///
/// It also ties the pane to the test's life (T07S3B-R-101): a test killed by a signal runs no Drop.
/// The foreman watches the test process (`HOH_OWNER_PID` with its start time) and takes TERM, HUP
/// and INT (tmux `kill-server`, an SSH hangup). When the test is gone or a signal came, it CONTs the
/// application (the test may have left it stopped), TERMs it, KILLs it after 3 s, and exits: the
/// pane closes and tmux's `exit-empty` ends the server. Whenever the application has ended and the
/// test is gone (an SSH hangup is how its death often arrives, and may end the application first)
/// the foreman also TERMs the test sshd registered in `sshd.ident` (pid and start time) and removes
/// the owned temp dir, both only when their identity (start time; device and inode) still matches.
/// A zombie counts as gone. When the test is gone or a signal came before the application was
/// started (the `HOH_GO` wait of a tapped pane), it starts none: it says why, cleans up the same way
/// and returns (T07S3B-R-300). Otherwise its own exit code is the one it wrote to `HOH_STATUS`. A pane that has a world
/// (`HOH_WORLD_DIR` with its device and inode, [`launch_wrapped`]) loses that directory with the owned one: nobody else
/// is left to remove it.
pub(crate) const FOREMAN_PY: &str = r#"import json, os, pathlib, shutil, signal, time
def start_of(pid):
    try:
        stat = pathlib.Path(f"/proc/{pid}/stat").read_bytes()
    except OSError:
        return None
    fields = stat[stat.rfind(b")") + 1:].split()
    # A zombie has ended: its parent has not reaped it yet.
    return None if fields[0] in (b"Z", b"X") else fields[19].decode()
def owner_gone():
    # True: the test has ended. False: it is there. None: it is there or was, and could not be looked at; that ends
    # nothing, the next turn looks again (S3-22). HOH_PROC is a test's own directory in place of /proc.
    at = pathlib.Path(os.environ.get("HOH_PROC", "/proc"), str(owner))
    try:
        stat = (at / "stat").read_bytes()
    except OSError:
        return None if at.is_dir() else True
    fields = stat[stat.rfind(b")") + 1:].split()
    if len(fields) < 20:
        return None
    return fields[0] in (b"Z", b"X") or fields[19].decode() != owner_start
stop = []
for s in (signal.SIGTERM, signal.SIGHUP, signal.SIGINT):
    signal.signal(s, lambda n, f: stop.append(n))
owner = int(os.environ["HOH_OWNER_PID"])
owner_start = os.environ["HOH_OWNER_START"]
# The test waits for this process by its identity before it removes the owned dir (T08S2-R-201). Published whole:
# written to a file of its own in the same directory, then renamed over the name the test reads (LOW21-R-103).
ident = pathlib.Path(os.environ["HOH_OWNED_DIR"], "foreman.ident")
staged = ident.with_name(f"foreman.ident.{os.getpid()}")
staged.write_text(f"{os.getpid()} {start_of(os.getpid())}\n")
os.replace(staged, ident)
def clean_up_after_the_test():
    # A hangup (SSH, the tmux client's terminal) often comes because the test died: decide by the test,
    # also when the hangup ended the application before the foreman saw anything (the SSH path).
    end = time.monotonic() + 3
    while owner_gone() is None and time.monotonic() < end:
        time.sleep(0.02)
    if not owner_gone():
        return
    owned = os.environ["HOH_OWNED_DIR"]
    try:
        pid_s, sshd_start = pathlib.Path(owned, "sshd.ident").read_text().split()
        if start_of(int(pid_s)) == sshd_start:
            os.kill(int(pid_s), signal.SIGTERM)
    except (OSError, ValueError):
        pass
    # The test's world first, where there is one: the foreman's own directory is the last to go.
    for which in ("HOH_WORLD", "HOH_OWNED"):
        at = os.environ.get(which + "_DIR")
        try:
            meta = os.lstat(at) if at else None
            if meta and (meta.st_dev, meta.st_ino) == (int(os.environ[which + "_DEV"]), int(os.environ[which + "_INO"])):
                shutil.rmtree(at, ignore_errors=True)
        except OSError:
            pass
go = os.environ.get("HOH_GO")
# Started by the shell above to clean up, or after the application has ended: it never starts one (S3-22).
clean = "HOH_CLEAN" in os.environ or os.path.exists(os.environ["HOH_STATUS"])
while go and not clean and not os.path.exists(go) and not stop and not owner_gone():
    time.sleep(0.01)
if clean or stop or owner_gone():
    # The test is gone or a signal came before the application was started: start none.
    why = f"signal {stop[0]}" if stop else "clean" if clean else "owner gone"
    pathlib.Path(os.environ["HOH_STATUS"] + ".ended").write_text(why)
    clean_up_after_the_test()
    raise SystemExit(0)
argv = json.loads(os.environ["HOH_CHILD_ARGV"])
child = os.fork()
if child == 0:
    try:
        os.execv(argv[0], argv)
    except OSError:
        os._exit(127)
pathlib.Path(os.environ["HOH_PIDFILE"]).write_text(f"{child}\n{start_of(child)}\n")
st = None
reason = None
while st is None:
    pid, status = os.waitpid(child, os.WNOHANG)
    if pid == child:
        st = status
    elif stop:
        reason = f"signal {stop[0]}"
    elif owner_gone():
        reason = "owner gone"
    if reason is not None and st is None:
        os.kill(child, signal.SIGCONT)
        os.kill(child, signal.SIGTERM)
        end = time.monotonic() + 3
        while st is None and time.monotonic() < end:
            pid, status = os.waitpid(child, os.WNOHANG)
            if pid == child:
                st = status
            else:
                time.sleep(0.02)
        if st is None:
            os.kill(child, signal.SIGKILL)
            _pid, st = os.waitpid(child, 0)
    elif st is None:
        time.sleep(0.05)
code = 128 + os.WTERMSIG(st) if os.WIFSIGNALED(st) else os.WEXITSTATUS(st)
pathlib.Path(os.environ["HOH_STATUS"]).write_text(str(code))
if reason is not None:
    pathlib.Path(os.environ["HOH_STATUS"] + ".ended").write_text(reason)
clean_up_after_the_test()
# A shell above this process reads the application's status as its own command's (S3-1).
raise SystemExit(code)
"#;

/// The test, for what must end with it.
fn owner() -> R<[(&'static str, String); 2]> {
    let me = std::process::id();
    let start = hoh_agents::identity::start_id(me)?.ok_or("test process start time")?;
    Ok([
        ("HOH_OWNER_PID", me.to_string()),
        ("HOH_OWNER_START", start),
    ])
}

/// The foreman's environment: the child it forks, where it reports, and whose life it follows.
fn foreman_exports(sup: &Supervision, argv: &[&str], pidfile: &Path, status: &Path) -> R<String> {
    let [pid, start] = owner()?;
    let pairs = [
        ("HOH_CHILD_ARGV", serde_json::to_string(argv)?),
        ("HOH_PIDFILE", pidfile.display().to_string()),
        ("HOH_STATUS", status.display().to_string()),
        pid,
        start,
        ("HOH_OWNED_DIR", sup.temp.path.display().to_string()),
        ("HOH_OWNED_DEV", sup.temp.dev.to_string()),
        ("HOH_OWNED_INO", sup.temp.ino.to_string()),
    ];
    Ok(pairs
        .iter()
        .map(|(k, v)| format!("export {k}={}\n", sh_quote(v)))
        .collect())
}

const DIRECT_PY: &str = "import os,pathlib\npid=os.getpid()\nstat=pathlib.Path(f'/proc/{pid}/stat').read_bytes()\ni=stat.rfind(b')')\nfields=stat[i+1:].split()\npathlib.Path(os.environ['HOH_PIDFILE']).write_text(f'{pid}\\n{fields[19].decode()}\\n')\nos.execv(os.environ['HOH_BIN'],[os.environ['HOH_BIN'],'attach',os.environ['HOH_RUN']])\n";

/// The outer terminal's own line, printed there before a retained session starts (S3-9).
pub(crate) const OUTER_BEFORE: &str = "S3OUTER-BEFORE";

/// The shell that starts hoh stays in the session after hoh ends, until `$HOH_RETAIN/release` exists. `$?` is hoh's status.
/// Sentinels and `stty -g` are this shell's own. [`RETAIN_DIRECT`] or [`RETAIN_WRAPPED`] goes before it: they say what is
/// run (`"$@"`) and what ends the wait when the test is gone (`follow`).
const RETAIN_BODY: &str = r#"printf 'S3SENTINEL-BEFORE\n'
stty -g > "$HOH_RETAIN/stty-before"
"$@"
status=$?
printf '%s\n' "$status" > "$HOH_RETAIN/shell-status"
stty -g > "$HOH_RETAIN/stty-after"
printf 'S3SENTINEL-AFTER\n'
: > "$HOH_RETAIN/shell-ready"
while [ ! -f "$HOH_RETAIN/release" ]; do
  follow
  sleep 0.05
done
exit "$status"
"#;

/// Whether the test is there, by pid and start time: 0 it is, 1 it has ended, 2 it could not be looked at, which ends nothing
/// (S3-22: the next turn looks again). It goes before every other part. `HOH_PROC` is a test's own directory in place of /proc.
const RETAIN_OWNER: &str = r#"owner() {
  at="${HOH_PROC:-/proc}/$HOH_OWNER_PID"
  stat=
  { read -r stat < "$at/stat"; } 2>/dev/null
  # Behind the command name: the state is the first field, the start time the twentieth. A zombie has ended.
  set -- ${stat##*")"}
  if [ -z "${20:-}" ]; then
    [ ! -d "$at" ] || return 2
    return 1
  fi
  [ "$1" != Z ] && [ "$1" != X ] && [ "${20}" = "$HOH_OWNER_START" ]
}
"#;

/// On the direct path the test holds the terminal, and its end hangs that up. A runner may have the hangup ignored
/// (`nohup`), so the shell looks for the test here too. The python child execs hoh, so `$?` is hoh's.
const RETAIN_DIRECT: &str = r#"follow() {
  owner
  [ $? -ne 1 ] || exit 1
}
set -- /usr/bin/python3 -c "$HOH_DIRECT_PY"
"#;

/// On a wrapped path the shell stands above the foreman, which stands above hoh as everywhere (S3-1): `$?` is the
/// foreman's exit code, hoh's status. The shell ends with the test too. In each of its two waits it looks for the test by
/// pid and start time; once that is gone it becomes a foreman that starts nothing (`HOH_CLEAN`) and removes what the test
/// left ([`FOREMAN_PY`]). A hangup alone ends no wait: over SSH it comes with the test's death and before the look, and a
/// test that lives writes `release` ([`Release`]). That ends the first wait too: the test's launch failed before it gave
/// the word to start (S3-22).
const RETAIN_WRAPPED: &str = r#"trap : HUP INT TERM
clean() {
  trap '' HUP INT TERM
  export HOH_CLEAN=1
  exec /usr/bin/python3 "$HOH_FOREMAN"
}
follow() {
  owner
  [ $? -ne 1 ] || clean
}
while [ -n "${HOH_GO:-}" ] && [ ! -f "$HOH_GO" ]; do
  follow
  [ ! -f "$HOH_RETAIN/release" ] || clean
  sleep 0.01
done
set -- /usr/bin/python3 "$HOH_FOREMAN"
"#;

/// The delivery recorder. It first writes what hoh writes at start (terminal.rs): the private-mode
/// reset, then the alternate screen and bracketed paste (no mouse modes: the keyboard set runs with
/// `[ui] mouse = false`). tmux forwards paste markers only to a pane that enabled 2004
/// (T07S3B-R-202), so the table records what hoh receives.
const REC_PY: &str = "import os,pathlib,select,tty\ntty.setraw(0)\nos.write(1,b'\\x1b[?1000l\\x1b[?1002l\\x1b[?1003l\\x1b[?1006l\\x1b[?2004l\\x1b[?25h\\x1b[?1049h\\x1b[?2004h')\npid=os.getpid()\nstat=pathlib.Path(f'/proc/{pid}/stat').read_bytes()\ni=stat.rfind(b')')\nfields=stat[i+1:].split()\npathlib.Path(os.environ['HOH_PIDFILE']).write_text(f'{pid}\\n{fields[19].decode()}\\n')\nlog=open(os.environ['HOH_LOG'],'ab',buffering=0)\npoll=select.poll()\npoll.register(0, select.POLLIN)\nwhile True:\n    poll.poll()\n    data=os.read(0,65536)\n    if not data:\n        break\n    log.write(data)\n";

/// The pane's script for a shell that outlives the application `app`: its environment, then [`RETAIN_WRAPPED`] and
/// [`RETAIN_BODY`]. `world` goes with the test, like the owned directory.
fn retained_script(
    sup: &Supervision,
    world: &Path,
    retain: &Path,
    app: &[&str],
    go: Option<&Path>,
    env: &[(String, String)],
) -> R<String> {
    let dir = &sup.temp.path;
    let foreman = dir.join("foreman.py");
    fs::write(&foreman, FOREMAN_PY)?;
    let mut out = foreman_exports(sup, app, &dir.join("app.pid"), &dir.join("app.status"))?;
    let mut export = |k: &str, v: &str| out.push_str(&format!("export {k}={}\n", sh_quote(v)));
    export_world(world, &mut export)?;
    export("HOH_FOREMAN", &foreman.display().to_string());
    export("HOH_RETAIN", &retain.display().to_string());
    if let Some(go) = go {
        export("HOH_GO", &go.display().to_string());
    }
    for (k, v) in env {
        export(k, v);
    }
    Ok(format!("{out}{RETAIN_OWNER}{RETAIN_WRAPPED}{RETAIN_BODY}"))
}

/// The directory of the test's world, for the foreman to remove once the test is gone.
fn export_world(world: &Path, export: &mut impl FnMut(&str, &str)) -> R {
    let meta = fs::symlink_metadata(world)?;
    export("HOH_WORLD_DIR", &world.display().to_string());
    export("HOH_WORLD_DEV", &meta.dev().to_string());
    export("HOH_WORLD_INO", &meta.ino().to_string());
    Ok(())
}

fn world_env_pairs(world: &World) -> Vec<(String, String)> {
    world
        .env()
        .into_iter()
        .map(|(k, v)| (k.to_owned(), v.to_string_lossy().into_owned()))
        .chain([("LC_ALL".into(), "C.UTF-8".into())])
        .collect()
}

fn debug_env(draft: &Path, bound: &Path, keys: &Path, trace: &Path) -> Vec<(String, String)> {
    vec![
        ("HOH_DEBUG_TUI_DRAFT".into(), draft.display().to_string()),
        (
            "HOH_DEBUG_TUI_COMMAND_LOG".into(),
            bound.display().to_string(),
        ),
        ("HOH_DEBUG_TUI_KEYS".into(), keys.display().to_string()),
        ("HOH_DEBUG_TUI_COMMANDS".into(), trace.display().to_string()),
    ]
}

pub(super) struct LaunchPaths<'a> {
    pub label: &'a str,
    pub draft: &'a Path,
    pub bound: &'a Path,
    pub keys: &'a Path,
    pub trace: &'a Path,
    /// On a tmux path, pipe the pane into this file before hoh starts. On direct and ssh the
    /// test fills the same path from the pty after the shell is ready; launch does not read it.
    pub tap: Option<&'a Path>,
}

pub(super) fn launch(
    world: &World,
    pty: &Pty,
    run: &str,
    paths: LaunchPaths<'_>,
    extra: &[(&str, &str)],
) -> R<Launched> {
    let kind = ACTIVE.with(|k| k.get());
    if retain_dir().is_some() {
        // A line of the terminal's own, there before the session and after it (S3-9).
        let said = Command::new("/usr/bin/printf")
            .arg(format!("{OUTER_BEFORE}\\n"))
            .stdout(pty.stdio()?)
            .status()?;
        if !said.success() {
            return Err("the outer terminal's own line".into());
        }
    }
    if matches!(kind, Kind::Direct) {
        return launch_direct(world, pty, run, paths, extra);
    }
    launch_wrapped(kind, world, pty, run, paths, extra)
}

fn launch_direct(
    world: &World,
    pty: &Pty,
    run: &str,
    paths: LaunchPaths<'_>,
    extra: &[(&str, &str)],
) -> R<Launched> {
    let pidfile = world.root().join(format!("{}.pid", paths.label));
    let retain = retain_dir();
    let mut more: Vec<(String, std::ffi::OsString)> = vec![
        ("HOH_PIDFILE".into(), pidfile.as_os_str().to_owned()),
        ("HOH_BIN".into(), std::ffi::OsString::from(world::HOH)),
        ("HOH_RUN".into(), std::ffi::OsString::from(run)),
        ("LC_ALL".into(), std::ffi::OsString::from("C.UTF-8")),
    ];
    for (k, v) in debug_env(paths.draft, paths.bound, paths.keys, paths.trace) {
        more.push((k, std::ffi::OsString::from(v)));
    }
    for (k, v) in extra {
        more.push(((*k).to_owned(), std::ffi::OsString::from(*v)));
    }
    let (program, args): (String, Vec<String>) = if let Some(dir) = &retain {
        let script = dir.join("retain.sh");
        fs::write(
            &script,
            pane_script(&format!("{RETAIN_OWNER}{RETAIN_DIRECT}{RETAIN_BODY}")),
        )?;
        more.push(("HOH_DIRECT_PY".into(), DIRECT_PY.into()));
        more.push(("HOH_RETAIN".into(), dir.as_os_str().to_owned()));
        more.extend(owner()?.map(|(k, v)| (k.to_owned(), v.into())));
        ("/bin/sh".into(), vec![script.display().to_string()])
    } else {
        (
            "/usr/bin/python3".into(),
            vec!["-c".into(), DIRECT_PY.into()],
        )
    };
    let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();
    let refs: Vec<(&str, &std::ffi::OsStr)> = more
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_os_str()))
        .collect();
    let mut child =
        world.spawn_pty_with(pty, std::ffi::OsStr::new(&program), &arg_refs, true, &refs)?;
    match wait_app(&pidfile, "hoh") {
        Ok((app_pid, start)) => Ok(Launched {
            child,
            app_pid,
            start,
            // The outer child's own: hoh, or the shell that exits with hoh's status.
            status_file: None,
            supervision: None,
        }),
        Err(e) => {
            kill_owned(&mut child);
            Err(e)
        }
    }
}

/// The file a pane is tapped to. Without a pane nothing would write it, and what is judged from it would be nothing.
fn pane_tap(kind: Kind, tap: Option<&Path>) -> R<Option<&Path>> {
    if tap.is_some() && !kind.tmux() {
        return Err("a pane tap needs a tmux path".into());
    }
    Ok(tap)
}

fn launch_wrapped(
    kind: Kind,
    world: &World,
    pty: &Pty,
    run: &str,
    paths: LaunchPaths<'_>,
    extra: &[(&str, &str)],
) -> R<Launched> {
    let mut sup = Supervision {
        temp: OwnedTemp::new()?,
        sshd: None,
        sshd_start: None,
        tmux_socket: None,
        tmux_server: None,
    };
    let dir = sup.temp.path.clone();
    let pidfile = dir.join("app.pid");
    let status = dir.join("app.status");
    let mut env = world_env_pairs(world);
    let LaunchPaths {
        draft,
        bound,
        keys,
        trace,
        tap,
        ..
    } = paths;
    let tap = pane_tap(kind, tap)?;
    env.extend(debug_env(draft, bound, keys, trace));
    for (k, v) in extra {
        env.push(((*k).to_owned(), (*v).to_owned()));
    }
    if !kind.tmux() {
        env.push(("TERM".into(), "xterm-256color".into()));
    }
    let script = dir.join("pane.sh");
    let foreman = dir.join("foreman.py");
    let retain = retain_dir();
    // With a tap, hoh starts only once the tap is in place.
    let go = dir.join("go");
    let app = [world::HOH, "attach", run];
    // From here a pane running the foreman may start: the owned dir then waits for it (`foreman_settled`).
    sup.temp.foreman = true;
    // Dropped before `sup` by every early return: the shell of a launch that failed ends without a wait.
    let mut release = retain.as_deref().map(Release::on_drop);
    let body = if let Some(retain_at) = &retain {
        let go = tap.is_some().then_some(go.as_path());
        let at = sh_quote(&world.project().display().to_string());
        let script = retained_script(&sup, world.root(), retain_at, &app, go, &env)?;
        format!("cd {at}\n{script}")
    } else {
        fs::write(&foreman, FOREMAN_PY)?;
        let mut foreman_env = foreman_exports(&sup, &app, &pidfile, &status)?;
        let mut export =
            |k: &str, v: &str| foreman_env.push_str(&format!("export {k}={}\n", sh_quote(v)));
        export_world(world.root(), &mut export)?;
        if tap.is_some() {
            export("HOH_GO", &go.display().to_string());
        }
        hoh_body(&world.project(), &foreman, &foreman_env, &env)
    };
    fs::write(&script, pane_script(&body))?;
    let mut child = spawn_kind(kind, pty, world, &mut sup, &script)?;
    if let Some(tap) = tap {
        let sock = sup.tmux_socket.clone().ok_or("tmux socket")?;
        let out = Command::new(tmux_bin()?)
            .arg("-S")
            .arg(&sock)
            .args(["pipe-pane", "-O", "-t", "s3b:0.0"])
            .arg(format!("cat >> {}", sh_quote(&tap.display().to_string())))
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .output()?;
        if !out.status.success() {
            // The shell waits for `go`, which does not come: it ends before its terminal does.
            drop(release);
            kill_owned(&mut child);
            return Err(format!("pipe-pane: {}", String::from_utf8_lossy(&out.stderr)).into());
        }
        fs::write(&go, b"")?;
    }
    match wait_app(&pidfile, "hoh") {
        Ok((app_pid, start)) => {
            // Whoever launched holds the shell from here.
            if let Some(release) = &mut release {
                release.keep();
            }
            Ok(Launched {
                child,
                app_pid,
                start,
                status_file: Some(status),
                supervision: Some(sup),
            })
        }
        Err(e) => {
            let _ = sup_note(&dir, e.as_ref());
            kill_owned(&mut child);
            Err(e)
        }
    }
}

/// Bare `hoh` in `project` with `env` on the active path: no world, no host, no run. `dir` is the caller's, for the
/// direct path's script. The wrapped paths start it as [`measure`] starts its recorder, under the foreman.
pub(super) fn launch_alone(
    tty: &dyn Slave,
    dir: &Path,
    project: &Path,
    env: &[(String, String)],
) -> R<Launched> {
    let kind = active_kind();
    if matches!(kind, Kind::Direct) {
        let script = dir.join("direct.sh");
        let exports: String = env
            .iter()
            .map(|(k, v)| format!("export {k}={}\n", sh_quote(v)))
            .collect();
        let project = sh_quote(&project.display().to_string());
        let body = format!("{exports}cd {project}\nexec {}", sh_quote(world::HOH));
        fs::write(&script, pane_script(&body))?;
        let child = spawn_raw(
            tty,
            Path::new("/bin/sh"),
            &[script.display().to_string()],
            &[
                ("HOME", dir.as_os_str()),
                ("PATH", std::ffi::OsStr::new("/usr/bin:/bin")),
                ("TERM", std::ffi::OsStr::new(kind.term())),
                ("LC_ALL", std::ffi::OsStr::new("C.UTF-8")),
            ],
        )?;
        // The shell execs hoh: one process, one pid, one start time.
        let app_pid = child.0.id();
        let start = hoh_agents::identity::start_id(app_pid)?.ok_or("hoh's start time")?;
        return Ok(Launched {
            child,
            app_pid,
            start,
            status_file: None,
            supervision: None,
        });
    }
    let mut sup = Supervision {
        temp: OwnedTemp::new()?,
        sshd: None,
        sshd_start: None,
        tmux_socket: None,
        tmux_server: None,
    };
    let own = sup.temp.path.clone();
    let pidfile = own.join("app.pid");
    let status = own.join("app.status");
    let foreman = own.join("foreman.py");
    fs::write(&foreman, FOREMAN_PY)?;
    sup.temp.foreman = true;
    let foreman_env = foreman_exports(&sup, &[world::HOH], &pidfile, &status)?;
    let script = own.join("pane.sh");
    let mut env = env.to_vec();
    env.push(("LC_ALL".into(), "C.UTF-8".into()));
    fs::write(
        &script,
        pane_script(&hoh_body(project, &foreman, &foreman_env, &env)),
    )?;
    let mut child = spawn_measure(kind, tty, &mut sup, &script)?;
    match wait_app(&pidfile, "hoh") {
        Ok((app_pid, start)) => Ok(Launched {
            child,
            app_pid,
            start,
            status_file: Some(status),
            supervision: Some(sup),
        }),
        Err(e) => {
            let _ = sup_note(&own, e.as_ref());
            kill_owned(&mut child);
            let ended = fs::read_to_string(&status).unwrap_or_default();
            Err(format!("{e}; hoh's exit status {ended:?}").into())
        }
    }
}

fn kill_owned(child: &mut Hoh) {
    let _ = child.0.kill();
    let _ = child.0.wait();
}

fn sup_note(dir: &Path, err: &(dyn std::error::Error + 'static)) -> R {
    let _ = fs::write(dir.join("launch.err"), format!("{err}"));
    Ok(())
}

fn spawn_kind(
    kind: Kind,
    pty: &Pty,
    world: &World,
    sup: &mut Supervision,
    script: &Path,
) -> R<Hoh> {
    let command = format!("/bin/sh {}", sh_quote(&script.display().to_string()));
    let inner = if kind.tmux() {
        let conf = sup.temp.path.join("tmux.conf");
        fs::write(&conf, tmux_config(kind.mouse()))?;
        let sock = sup.temp.path.join("tmux.sock");
        sup.tmux_socket = Some(sock.clone());
        let tmux = tmux_bin()?;
        let line = format!(
            "{} -S {} -f {} new-session -s s3b -x {} -y {} -c {} {}",
            sh_quote(&tmux.display().to_string()),
            sh_quote(&sock.display().to_string()),
            sh_quote(&conf.display().to_string()),
            super::COLS,
            super::ROWS,
            sh_quote(&world.project().display().to_string()),
            command
        );
        (line, sock)
    } else {
        (command, PathBuf::new())
    };
    let child = if kind.ssh() {
        start_sshd(sup)?;
        let port = fs::read_to_string(sup.temp.path.join("port"))?;
        let mut args = ssh_args(&sup.temp.path, port.trim());
        args.push("127.0.0.1".into());
        // The remote HOME is the owned temp dir, as in `spawn_measure` (T07S3B-R-105): the remote
        // tmux never reads the user's files. The pane script exports the world's own HOME for hoh.
        args.push(format!(
            "exec env TERM=xterm-256color LC_ALL=C.UTF-8 HOME={} /bin/sh -c {}",
            sh_quote(&sup.temp.path.display().to_string()),
            sh_quote(&inner.0)
        ));
        let mut wrapped = pdeath_args(Path::new("/usr/bin/ssh"));
        wrapped.extend(args);
        let refs: Vec<&str> = wrapped.iter().map(String::as_str).collect();
        world.spawn_pty_with(
            pty,
            setpriv_bin()?.as_os_str(),
            &refs,
            true,
            &[("LC_ALL", std::ffi::OsStr::new("C.UTF-8"))],
        )?
    } else {
        let tmux = tmux_bin()?;
        let conf = sup.temp.path.join("tmux.conf");
        let sock = inner.1;
        let wrapped = pdeath_args(&tmux);
        world.spawn_pty_with(
            pty,
            setpriv_bin()?.as_os_str(),
            &[
                wrapped[0].as_str(),
                wrapped[1].as_str(),
                wrapped[2].as_str(),
                wrapped[3].as_str(),
                "-S",
                sock.to_str().ok_or("socket")?,
                "-f",
                conf.to_str().ok_or("conf")?,
                "new-session",
                "-s",
                "s3b",
                "-x",
                &super::COLS.to_string(),
                "-y",
                &super::ROWS.to_string(),
                "-c",
                world.project().to_str().ok_or("project")?,
                &format!("/bin/sh {}", sh_quote(&script.display().to_string())),
            ],
            true,
            &[("LC_ALL", std::ffi::OsStr::new("C.UTF-8"))],
        )?
    };
    if kind.tmux() {
        remember_server(sup)?;
    }
    Ok(child)
}

fn remember_server(sup: &mut Supervision) -> R {
    let sock = sup.tmux_socket.clone().ok_or("tmux socket")?;
    let bin = tmux_bin()?;
    let end = Instant::now() + WAIT;
    let mut last = String::new();
    while Instant::now() < end {
        let out = Command::new(&bin)
            .arg("-S")
            .arg(&sock)
            .args([
                "display-message",
                "-p",
                "-t",
                "s3b:0.0",
                "#{pid} #{pane_pid}",
            ])
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .output()?;
        last = String::from_utf8_lossy(&out.stdout).trim().to_owned();
        let mut parts = last.split_whitespace();
        let server = parts.next().and_then(|s| s.parse::<u32>().ok());
        let pane = parts.next().and_then(|s| s.parse::<u32>().ok());
        if out.status.success()
            && let (Some(pid), Some(_pane)) = (server, pane)
        {
            let start = hoh_agents::identity::start_id(pid)?.ok_or("server start")?;
            sup.tmux_server = Some((pid, start));
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    Err(format!("tmux server pid not ready ({last})").into())
}

fn ssh_args(dir: &Path, port: &str) -> Vec<String> {
    vec![
        "-F".into(),
        "/dev/null".into(),
        "-tt".into(),
        "-o".into(),
        "BatchMode=yes".into(),
        "-o".into(),
        "ObscureKeystrokeTiming=no".into(),
        "-o".into(),
        "IdentityAgent=none".into(),
        "-o".into(),
        "IdentitiesOnly=yes".into(),
        "-o".into(),
        "GlobalKnownHostsFile=/dev/null".into(),
        "-o".into(),
        "StrictHostKeyChecking=yes".into(),
        "-o".into(),
        "LogLevel=ERROR".into(),
        "-o".into(),
        format!("UserKnownHostsFile={}", dir.join("known_hosts").display()),
        "-i".into(),
        dir.join("user").display().to_string(),
        "-p".into(),
        port.into(),
    ]
}

fn start_sshd(sup: &mut Supervision) -> R<u16> {
    let dir = sup.temp.path.clone();
    for name in ["host", "user"] {
        let status = Command::new("/usr/bin/ssh-keygen")
            .args(["-q", "-t", "ed25519", "-N", "", "-f"])
            .arg(dir.join(name))
            .status()?;
        if !status.success() {
            return Err("ssh-keygen failed".into());
        }
    }
    let infra = read_infra()?;
    let sshd = infra["test_sshd"]["sshd"]["path"]
        .as_str()
        .ok_or("test sshd path")?;
    let want = infra["test_sshd"]["sshd"]["sha256"]
        .as_str()
        .ok_or("test sshd digest")?;
    if digest_file(Path::new(sshd))? != want {
        return Err("test sshd digest differs from test-infra.json".into());
    }
    let mut session = None;
    let mut auth = None;
    for (key, slot) in [("sshd_session", &mut session), ("sshd_auth", &mut auth)] {
        if let Some(path) = infra["test_sshd"][key]["path"].as_str() {
            let digest = infra["test_sshd"][key]["sha256"].as_str().unwrap_or("");
            if digest_file(Path::new(path))? != digest {
                return Err(format!("test {key} digest differs").into());
            }
            *slot = Some(path.to_owned());
        }
    }
    let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
    let port = listener.local_addr()?.port();
    drop(listener);
    let cfg = hoh_terminal_width::sshd_config(
        port,
        &dir.join("host").display().to_string(),
        &dir.join("sshd.pid").display().to_string(),
        &dir.join("user.pub").display().to_string(),
        session.as_deref(),
        auth.as_deref(),
    );
    fs::write(dir.join("sshd.conf"), &cfg)?;
    fs::write(dir.join("port"), port.to_string())?;
    let child = Command::new(setpriv_bin()?)
        .args(pdeath_args(Path::new(sshd)))
        .args(["-D", "-e", "-f"])
        .arg(dir.join("sshd.conf"))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(fs::File::create(dir.join("sshd.log"))?)
        .spawn()?;
    let sshd_pid = child.id();
    sup.sshd_start = hoh_agents::identity::start_id(sshd_pid)?;
    sup.sshd = Some(child);
    // The foreman ends this listener by its identity if the test dies without Drop (R-102).
    if let Some(start) = &sup.sshd_start {
        fs::write(dir.join("sshd.ident"), format!("{sshd_pid} {start}\n"))?;
    }
    let end = Instant::now() + WAIT;
    while Instant::now() < end {
        if std::net::TcpStream::connect(("127.0.0.1", port)).is_ok() {
            let public = fs::read_to_string(dir.join("host.pub"))?;
            fs::write(
                dir.join("known_hosts"),
                format!("[127.0.0.1]:{port} {public}"),
            )?;
            return Ok(port);
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let log = fs::read_to_string(dir.join("sshd.log")).unwrap_or_default();
    Err(format!("test sshd did not listen: {log}").into())
}

fn probes() -> Vec<Vec<u8>> {
    let mut rows = vec![
        b"\r".to_vec(),
        b"\n".to_vec(),
        b"\x1b".to_vec(),
        b"\x1b\r".to_vec(),
        SHIFT_ENTER.to_vec(),
        b"\x1b[13;2u\r".to_vec(),
        b"\x1b[B".to_vec(),
        b"\x10".to_vec(),
        b"\x03".to_vec(),
        b"\x12".to_vec(),
        b"\x07".to_vec(),
        b"\x7f".to_vec(),
        b"\x1b[200~".to_vec(),
        b"\x1b[201~".to_vec(),
        b"\x1b[A".to_vec(),
        b"\x1b[D".to_vec(),
        b"\x1b[C".to_vec(),
        b"\x1b[F".to_vec(),
        b"\x1b[H".to_vec(),
        b"\x1b[3~".to_vec(),
    ];
    rows.insert(6, "甲".as_bytes().to_vec());
    rows
}

/// Measure one path's delivery table with a recorder, not hoh. The caller compares or stores it.
pub(crate) fn measure(kind: Kind) -> R<Vec<(Vec<u8>, Vec<u8>)>> {
    let mut sup = Supervision {
        temp: OwnedTemp::new()?,
        sshd: None,
        sshd_start: None,
        tmux_socket: None,
        tmux_server: None,
    };
    let dir = sup.temp.path.clone();
    let pidfile = dir.join("app.pid");
    let log = dir.join("recv.bin");
    let rec = dir.join("rec.py");
    fs::write(&rec, REC_PY)?;
    let foreman = dir.join("foreman.py");
    fs::write(&foreman, FOREMAN_PY)?;
    // From here a pane running the foreman may start: the owned dir then waits for it (`foreman_settled`).
    // The direct launch starts the recorder itself.
    sup.temp.foreman = !matches!(kind, Kind::Direct);
    let script = dir.join("pane.sh");
    // The recorder is the foreman's child, as hoh is in the keyboard phase: a STOPped recorder is
    // CONTed and ended when the test dies (T07S3B-R-101).
    let rec_path = rec.display().to_string();
    let foreman_env = foreman_exports(
        &sup,
        &["/usr/bin/python3", rec_path.as_str()],
        &pidfile,
        &dir.join("rec.status"),
    )?;
    let body = format!(
        "export HOH_LOG={}\nexport LC_ALL=C.UTF-8\n{foreman_env}exec /usr/bin/python3 {}\n",
        sh_quote(&log.display().to_string()),
        sh_quote(&foreman.display().to_string()),
    );
    fs::write(&script, pane_script(&body))?;
    let mut pty = Pty::new(super::ROWS, super::COLS)?;
    let mut child = spawn_measure(kind, &pty, &mut sup, &script)?;
    let (app, start) = wait_app(&pidfile, "python")?;
    let wait = if matches!(kind, Kind::Direct) {
        pty::in_input_wait
    } else {
        pty::in_pane_wait
    };
    wait(app, WAIT)?;
    // Startup bytes a wrapper wrote are already in the log once the recorder is blocked in poll.
    let mut got_len = fs::read(&log).map(|bytes| bytes.len()).unwrap_or(0);
    let mut rows = Vec::new();
    for sent in probes() {
        wait(app, WAIT)?;
        if hoh_agents::identity::start_id(app)?.as_deref() != Some(start.as_str()) {
            return Err("recorder pid changed before STOP".into());
        }
        if !hoh_agents::identity::signal_if_same(app, &start, rustix::process::Signal::STOP)? {
            return Err("STOP was not delivered to the recorder".into());
        }
        // Every return from here CONTs the recorder first (T07S3B-R-103).
        let held = Held {
            pid: app,
            start: start.clone(),
        };
        wait_state(app, 'T', Duration::from_secs(2))?;
        pty.send(sent.as_slice())?;
        // A wrapper may keep the bytes (tmux kept a lone bracketed-paste marker from a pane that
        // had not enabled 2004; the recorder now enables it, as hoh does). A queue that stays empty
        // is that measurement, not a missed write.
        let queued = match wait_app_queue_settled(app, Duration::from_secs(3)) {
            Ok((queued, _)) => queued,
            Err(err) => match pty::queued_pid(app) {
                Ok(0) => 0,
                Ok(n) => {
                    return Err(format!(
                        "probe {} did not settle with {n} bytes queued: {err}",
                        hex(&sent)
                    )
                    .into());
                }
                Err(qerr) => {
                    return Err(format!("probe {}: {err}; queue: {qerr}", hex(&sent)).into());
                }
            },
        };
        drop(held);
        let received = wait_log(&log, got_len, queued, Duration::from_secs(3))?;
        got_len += received.len();
        rows.push((sent, received));
    }
    let _ = hoh_agents::identity::signal_if_same(app, &start, rustix::process::Signal::TERM);
    finish_child(&mut child);
    drop(sup);
    Ok(rows)
}

/// A STOPped recorder, CONTed on drop (by pid and start time), also on an early return.
struct Held {
    pid: u32,
    start: String,
}

impl Drop for Held {
    fn drop(&mut self) {
        let _ = hoh_agents::identity::signal_if_same(
            self.pid,
            &self.start,
            rustix::process::Signal::CONT,
        );
    }
}

fn finish_child(child: &mut Hoh) {
    let pid = child.0.id();
    let Some(start) = hoh_agents::identity::start_id(pid).ok().flatten() else {
        let _ = child.0.wait();
        return;
    };
    let _ = hoh_agents::identity::signal_if_same(pid, &start, rustix::process::Signal::TERM);
    let end = Instant::now() + Duration::from_secs(2);
    while Instant::now() < end {
        if child.0.try_wait().ok().flatten().is_some() {
            return;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    if hoh_agents::identity::start_id(pid)
        .ok()
        .flatten()
        .as_deref()
        == Some(start.as_str())
    {
        let _ = hoh_agents::identity::signal_if_same(pid, &start, rustix::process::Signal::KILL);
    }
    let _ = child.0.wait();
}

fn wait_state(pid: u32, want: char, timeout: Duration) -> R {
    let end = Instant::now() + timeout;
    while Instant::now() < end {
        if pty::proc_state(pid)? == Some(want) {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    Err(format!("pid {pid} did not reach state {want}").into())
}

/// `(bytes queued, instant that count last changed)`. The count must stay non-zero for 30 ms: a
/// wrapper can still be translating the write, and an empty queue right after the write proves nothing.
pub(super) fn wait_app_queue_settled(pid: u32, timeout: Duration) -> R<(usize, Instant)> {
    let end = Instant::now() + timeout;
    let mut last = None;
    let mut since = Instant::now();
    while Instant::now() < end {
        let queued = pty::queued_pid(pid)?;
        if Some(queued) == last {
            if queued > 0 && since.elapsed() >= Duration::from_millis(30) {
                return Ok((usize::try_from(queued)?, since));
            }
        } else {
            last = Some(queued);
            since = Instant::now();
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    Err(format!("application PTY queue did not settle (last {last:?})").into())
}

/// The instant the application PTY first holds `n` bytes, with no settle window: the 10/20 ms
/// sub-case times the arrivals themselves (T07S3B-R-203). More than `n` is an error.
pub(super) fn wait_app_queued(pid: u32, n: usize, timeout: Duration) -> R<Instant> {
    let end = Instant::now() + timeout;
    loop {
        let queued = usize::try_from(pty::queued_pid(pid)?)?;
        let at = Instant::now();
        if queued > n {
            return Err(format!("application PTY holds {queued} bytes, expected {n}").into());
        }
        if queued == n {
            return Ok(at);
        }
        if at >= end {
            return Err(format!("application PTY holds {queued} of {n} bytes").into());
        }
        std::thread::yield_now();
    }
}

fn permission_denied(err: &(dyn std::error::Error + 'static)) -> bool {
    err.downcast_ref::<std::io::Error>()
        .is_some_and(|io| io.kind() == std::io::ErrorKind::PermissionDenied)
}

pub(super) fn wait_app_queue_empty(pid: u32, timeout: Duration) -> R {
    let end = Instant::now() + timeout;
    let mut last = String::from("unread");
    while Instant::now() < end {
        match pty::queued_pid(pid) {
            Ok(0) => return Ok(()),
            Ok(n) => last = format!("{n} bytes"),
            // Exit denies fd/0 a moment before the state letter becomes Z. A live denial
            // (state still running) keeps failing until the deadline instead of passing.
            Err(err) if permission_denied(err.as_ref()) => last = err.to_string(),
            Err(err) => return Err(err),
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    Err(format!("application PTY still holds input ({last})").into())
}

/// A process, noted by what names it: its pid and start time. Of its command line the first words only.
#[derive(Clone, Debug)]
pub(crate) struct Noted {
    pub(crate) pid: u32,
    pub(crate) start: String,
    pub(crate) command: String,
}

/// State, parent and start time of `pid`, if it is there and has not ended (a zombie has).
fn running(pid: u32) -> Option<(u32, String)> {
    let stat = fs::read(format!("/proc/{pid}/stat")).ok()?;
    let fields: Vec<&str> = hoh_agents::identity::after_command_name(&stat)?
        .split_whitespace()
        .collect();
    if matches!(fields[0], "Z" | "X") {
        return None;
    }
    Some((fields[1].parse().ok()?, (*fields.get(19)?).to_owned()))
}

impl Noted {
    pub(crate) fn lives(&self) -> bool {
        // What could not be looked at is not known to have ended.
        let now = standing(Path::new("/proc"), self.pid, &self.start);
        matches!(now, Standing::There | Standing::Unread(_))
    }
}

/// What belongs to the test process `of` whose every temporary file is under `dir`: its descendants, and every process
/// that names `dir` on its command line or works below it (a tmux server and a host leave their parent). Not `of`.
pub(crate) fn belonging(of: u32, dir: &Path) -> R<Vec<Noted>> {
    let mut all = Vec::new();
    for entry in fs::read_dir("/proc")? {
        let name = entry?.file_name();
        let Some(pid) = name.to_str().and_then(|n| n.parse::<u32>().ok()) else {
            continue;
        };
        let Some((parent, start)) = running(pid) else {
            continue;
        };
        let line = fs::read(format!("/proc/{pid}/cmdline")).unwrap_or_default();
        let line = String::from_utf8_lossy(&line).replace('\0', " ");
        let here = fs::read_link(format!("/proc/{pid}/cwd")).is_ok_and(|at| at.starts_with(dir));
        let named = here || line.contains(&*dir.to_string_lossy());
        all.push((pid, parent, start, line, named));
    }
    let mut own = std::collections::BTreeSet::from([of]);
    loop {
        let before = own.len();
        for (pid, parent, _, _, named) in &all {
            if *pid != std::process::id() && (*named || own.contains(parent)) {
                own.insert(*pid);
            }
        }
        if own.len() == before {
            break;
        }
    }
    Ok(all
        .into_iter()
        .filter(|(pid, ..)| *pid != of && own.contains(pid))
        .map(|(pid, _, start, line, _)| Noted {
            pid,
            start,
            command: line.chars().take(200).collect(),
        })
        .collect())
}

/// Whether the clause test `name` is the direct path's.
pub(crate) fn is_direct(name: &str) -> bool {
    name.ends_with("_direct")
}

/// The end of a key that ends the application (S3-10): its queue is empty, or the application, by pid and start time, has
/// ended. It may read the key and be reaped between two looks; then there is no queue to read any more. That it could not be
/// looked at says neither (S3-20), and what is seen behind the limit is late (S3-29). Only here: every other key's wait ([`wait_app_queue_empty`]) fails on a process that is
/// not there.
pub(super) fn wait_app_left(pid: u32, start: &str, timeout: Duration) -> R {
    left_by(
        &|| pty::queued_pid(pid),
        &|| standing(Path::new("/proc"), pid, start),
        timeout,
    )
}

fn left_by(queued: &dyn Fn() -> R<u64>, now: &dyn Fn() -> Standing, timeout: Duration) -> R {
    let end = Instant::now() + timeout;
    loop {
        let (queued, now) = (queued(), now());
        let in_time = Instant::now() < end;
        match (&queued, &now) {
            (Ok(0), _) | (_, Standing::Gone | Standing::Another | Standing::Zombie) => {
                return match in_time {
                    true => Ok(()),
                    false => Err("the application left, but not in time".into()),
                };
            }
            _ if in_time => std::thread::sleep(Duration::from_millis(2)),
            (_, Standing::Unread(why)) => {
                return Err(format!("the application could not be looked at: {why}").into());
            }
            (_, Standing::There) => {
                return Err(
                    format!("the application is there and still holds input ({queued:?})").into(),
                );
            }
        }
    }
}

fn wait_log(path: &Path, before: usize, extra: usize, timeout: Duration) -> R<Vec<u8>> {
    let end = Instant::now() + timeout;
    while Instant::now() < end {
        let data = fs::read(path).unwrap_or_default();
        if data.len() >= before + extra {
            if data.len() > before + extra {
                return Err(format!(
                    "recorder read {} extra bytes: {}",
                    data.len() - before - extra,
                    hex(&data[before..])
                )
                .into());
            }
            return Ok(data[before..].to_vec());
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    let data = fs::read(path).unwrap_or_default();
    Err(format!(
        "recorder log grew by {}, wanted {extra}: {}",
        data.len().saturating_sub(before),
        hex(&data[before.min(data.len())..])
    )
    .into())
}

fn spawn_measure(kind: Kind, pty: &dyn Slave, sup: &mut Supervision, script: &Path) -> R<Hoh> {
    // A World is not required: the recorder only reads the PTY. HOME is the temp dir.
    let home = sup.temp.path.clone();
    let run = if kind.tmux() {
        let conf = home.join("tmux.conf");
        fs::write(&conf, tmux_config(kind.mouse()))?;
        let sock = home.join("tmux.sock");
        sup.tmux_socket = Some(sock.clone());
        let tmux = tmux_bin()?;
        let pane = format!("/bin/sh {}", sh_quote(&script.display().to_string()));
        format!(
            "{} -S {} -f {} new-session -s s3b -x {} -y {} {pane}",
            sh_quote(&tmux.display().to_string()),
            sh_quote(&sock.display().to_string()),
            sh_quote(&conf.display().to_string()),
            super::COLS,
            super::ROWS,
        )
    } else {
        format!("/bin/sh {}", sh_quote(&script.display().to_string()))
    };
    let child = if kind.ssh() {
        start_sshd(sup)?;
        let port = fs::read_to_string(home.join("port"))?;
        let mut args = ssh_args(&home, port.trim());
        args.push("127.0.0.1".into());
        args.push(format!(
            "exec env TERM=xterm-256color LC_ALL=C.UTF-8 HOME={} /bin/sh -c {}",
            sh_quote(&home.display().to_string()),
            sh_quote(&run)
        ));
        let mut wrapped = pdeath_args(Path::new("/usr/bin/ssh"));
        wrapped.extend(args);
        spawn_raw(
            pty,
            &setpriv_bin()?,
            &wrapped,
            &[
                ("HOME", home.as_os_str()),
                ("PATH", std::ffi::OsStr::new("/usr/bin:/bin")),
                ("TERM", std::ffi::OsStr::new("xterm-256color")),
                ("LC_ALL", std::ffi::OsStr::new("C.UTF-8")),
            ],
        )?
    } else if kind.tmux() {
        let tmux = tmux_bin()?;
        let conf = home.join("tmux.conf");
        let sock = home.join("tmux.sock");
        let pane = format!("/bin/sh {}", sh_quote(&script.display().to_string()));
        let mut wrapped = pdeath_args(&tmux);
        wrapped.extend([
            "-S".into(),
            sock.display().to_string(),
            "-f".into(),
            conf.display().to_string(),
            "new-session".into(),
            "-s".into(),
            "s3b".into(),
            "-x".into(),
            super::COLS.to_string(),
            "-y".into(),
            super::ROWS.to_string(),
            pane,
        ]);
        spawn_raw(
            pty,
            &setpriv_bin()?,
            &wrapped,
            &[
                ("HOME", home.as_os_str()),
                ("PATH", std::ffi::OsStr::new("/usr/bin:/bin")),
                ("TERM", std::ffi::OsStr::new("xterm-256color")),
                ("LC_ALL", std::ffi::OsStr::new("C.UTF-8")),
            ],
        )?
    } else {
        spawn_raw(
            pty,
            Path::new("/usr/bin/python3"),
            &["-c".into(), REC_PY.into()],
            &[
                ("HOME", home.as_os_str()),
                ("PATH", std::ffi::OsStr::new("/usr/bin:/bin")),
                ("TERM", std::ffi::OsStr::new("xterm-256color")),
                ("LC_ALL", std::ffi::OsStr::new("C.UTF-8")),
                ("HOH_PIDFILE", pidfile_of(sup).as_os_str()),
                ("HOH_LOG", home.join("recv.bin").as_os_str()),
            ],
        )?
    };
    if kind.tmux() {
        remember_server(sup)?;
    }
    Ok(child)
}

fn pidfile_of(sup: &Supervision) -> PathBuf {
    sup.temp.path.join("app.pid")
}

pub(crate) fn install(kind: Kind) -> R<Vec<(Vec<u8>, Vec<u8>)>> {
    let rows = measure(kind)?;
    TABLE.with(|t| t.borrow_mut().rows = rows.clone());
    ACTIVE.with(|k| k.set(kind));
    let platform = platform_id()?;
    let path = manifest_path(&platform);
    if std::env::var_os("HOH_S3B_WRITE_MANIFEST").is_some() {
        write_manifest(&path, &platform, kind, &rows)?;
    } else if path.is_file() {
        check_manifest(&path, kind, &rows)?;
    }
    Ok(rows)
}

fn na_key(kind: Kind) -> &'static str {
    if kind.mouse() {
        "mouse_on_not_applicable"
    } else {
        "not_applicable"
    }
}

fn delivery_key(kind: Kind) -> &'static str {
    if kind.mouse() {
        "mouse_on_delivery"
    } else {
        "delivery"
    }
}

fn rows_json(rows: &[(Vec<u8>, Vec<u8>)]) -> Value {
    Value::Array(
        rows.iter()
            .map(|(s, r)| json!({"sent": hex(s), "received": hex(r)}))
            .collect(),
    )
}

fn write_manifest(path: &Path, platform: &str, kind: Kind, rows: &[(Vec<u8>, Vec<u8>)]) -> R {
    let mut doc: Value = if path.is_file() {
        serde_json::from_slice(&fs::read(path)?)?
    } else {
        json!({"platform": platform, "paths": {}})
    };
    doc["platform"] = json!(platform);
    let fresh = path_meta(kind)?;
    let mut entry = doc["paths"][kind.id()].clone();
    if !entry.is_object() {
        entry = json!({});
    }
    if let Some(obj) = fresh.as_object() {
        for (key, value) in obj {
            entry[key] = value.clone();
        }
    }
    entry[delivery_key(kind)] = rows_json(rows);
    entry[na_key(kind)] = na_from_rows(rows)?;
    doc["paths"][kind.id()] = entry;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut file = fs::File::create(path)?;
    file.write_all(serde_json::to_string_pretty(&doc)?.as_bytes())?;
    file.write_all(b"\n")?;
    Ok(())
}

/// Version and digests only. The unpack directory is machine-local and must not enter the manifest.
fn sshd_identity(infra: &Value) -> Value {
    let src = &infra["test_sshd"];
    json!({
        "installed_as_system_package": src["installed_as_system_package"],
        "package": src["package"],
        "sshd": {"sha256": src["sshd"]["sha256"]},
        "sshd_auth": {"sha256": src["sshd_auth"]["sha256"]},
        "sshd_session": {"sha256": src["sshd_session"]["sha256"]},
        "version": src["version"],
    })
}

fn path_meta(kind: Kind) -> R<Value> {
    let mut meta = json!({
        "term": kind.term(),
        "locale": "C.UTF-8",
    });
    if kind.tmux() {
        let cfg = tmux_config(kind.mouse());
        let digest = world::sha256_hex(cfg.as_bytes());
        if kind.mouse() {
            meta["mouse_on_tmux_config_sha256"] = json!(digest);
        } else {
            meta["tmux_config_sha256"] = json!(digest);
        }
        let bin = tmux_bin()?;
        meta["terminal"] = json!({
            "program": bin.display().to_string(),
            "version": command_version(&bin, &["-V"])?,
            "sha256": digest_file(&bin)?,
        });
    }
    if kind.ssh() {
        let ssh = PathBuf::from("/usr/bin/ssh");
        meta["wrapper"] = json!({
            "program": ssh.display().to_string(),
            "version": command_version(&ssh, &["-V"])?,
            "sha256": digest_file(&ssh)?,
        });
        let infra = read_infra()?;
        meta["sshd"] = sshd_identity(&infra);
    }
    if matches!(kind, Kind::Direct) {
        meta["terminal"] = json!({
            "program": "pty",
            "version": format!("vt100 {}", vt100_pin()?),
            "sha256": Value::Null,
        });
    }
    Ok(meta)
}

/// The vt100 version this test crate pins (`vt100 = "=x.y.z"` in its Cargo.toml), not a literal
/// copy of it (T07S3B-R-214).
fn vt100_pin() -> R<String> {
    let toml = fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml"))?;
    toml.lines()
        .find_map(|line| {
            let rest = line.trim().strip_prefix("vt100")?.trim_start();
            let pin = rest.strip_prefix('=')?.trim().trim_matches('"');
            Some(pin.trim_start_matches('=').to_owned())
        })
        .ok_or_else(|| "hoh-app Cargo.toml pins no vt100 version".into())
}

fn check_manifest(path: &Path, kind: Kind, rows: &[(Vec<u8>, Vec<u8>)]) -> R {
    let doc: Value = serde_json::from_slice(&fs::read(path)?)?;
    // The versions, digests, TERM, locale and tmux configuration this run uses are the manifest's
    // (T07S3B-R-205): a drift fails instead of being accepted silently.
    let entry = &doc["paths"][kind.id()];
    let fresh = path_meta(kind)?;
    if let Some(drift) = meta_drift(entry, &fresh) {
        return Err(format!("{} in {}: {drift}", kind.id(), path.display()).into());
    }
    // What the table makes not applicable is recorded per path, with its reason and row (R-204).
    let want_na = na_from_rows(rows)?;
    if entry[na_key(kind)] != want_na {
        return Err(format!(
            "{} {}: manifest has {}, the measured table gives {want_na}",
            kind.id(),
            na_key(kind),
            entry[na_key(kind)]
        )
        .into());
    }
    let key = delivery_key(kind);
    let Some(want) = doc["paths"][kind.id()][key].as_array() else {
        return Err(format!("{} has no {key} in {}", kind.id(), path.display()).into());
    };
    let measured: Vec<(String, String)> = rows.iter().map(|(s, r)| (hex(s), hex(r))).collect();
    let borrowed: Vec<(&str, &str)> = measured
        .iter()
        .map(|(s, r)| (s.as_str(), r.as_str()))
        .collect();
    if let Some(problem) = table_diff(&Value::Array(want.clone()), &borrowed) {
        return Err(format!("{} {key}: {problem}", kind.id()).into());
    }
    Ok(())
}

/// The first field of `fresh` (this machine's path metadata) that the manifest `entry` records
/// differently. `None` when every field matches.
pub(crate) fn meta_drift(entry: &Value, fresh: &Value) -> Option<String> {
    let fields = fresh.as_object()?;
    for (key, value) in fields {
        if entry.get(key) != Some(value) {
            return Some(format!(
                "{key} is {value} on this machine, the manifest records {}",
                entry.get(key).unwrap_or(&Value::Null)
            ));
        }
    }
    None
}

/// A delivery table that does not match `committed` is a failure. Used without a live PTY.
pub(crate) fn table_diff(committed: &Value, measured_hex: &[(&str, &str)]) -> Option<String> {
    let Some(rows) = committed.as_array() else {
        return Some("delivery table is not a list".into());
    };
    if rows.len() != measured_hex.len() {
        return Some(format!(
            "delivery table has {} rows, measured {}",
            rows.len(),
            measured_hex.len()
        ));
    }
    for (row, (sent, received)) in rows.iter().zip(measured_hex) {
        if row.get("sent").and_then(|v| v.as_str()) != Some(*sent)
            || row.get("received").and_then(|v| v.as_str()) != Some(*received)
        {
            return Some(format!("delivery row {row} != {sent} -> {received}"));
        }
    }
    None
}

#[cfg(test)]
mod low21_tests {
    use super::{FOREMAN_PY, OwnedTemp, R, Supervision, read_infra_at};
    use serde_json::json;
    use std::fs;
    use std::os::unix::fs::MetadataExt as _;
    use std::path::PathBuf;
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    /// A `Supervision` of a fresh directory under TMPDIR (made here, not by `OwnedTemp::new`), which its drop removes;
    /// `foreman`: a foreman was started for it.
    fn supervised(label: &str, foreman: bool) -> R<(Supervision, PathBuf)> {
        let made = tempfile::Builder::new()
            .prefix(&format!("low21-{label}-"))
            .tempdir()?
            .keep();
        let path = fs::canonicalize(&made)?;
        let meta = fs::symlink_metadata(&path)?;
        let sup = Supervision {
            temp: OwnedTemp {
                path: path.clone(),
                dev: meta.dev(),
                ino: meta.ino(),
                foreman,
            },
            sshd: None,
            sshd_start: None,
            tmux_socket: None,
            tmux_server: None,
        };
        Ok((sup, path))
    }

    /// This test's own child, killed and reaped when the test leaves early.
    struct Own(std::process::Child);
    impl Drop for Own {
        fn drop(&mut self) {
            if self.0.try_wait().ok().flatten().is_none() {
                let _ = self.0.kill();
                let _ = self.0.wait();
            }
        }
    }

    /// LOW21-R-103. A foreman's identity file seen empty (opened, its line not yet written: a writer that does not
    /// publish it atomically) is no proof the foreman is gone. `Supervision`'s drop keeps the owned directory while
    /// that foreman lives, so its last write lands; the directory goes once it has ended.
    #[test]
    fn low21_r_103_a_partial_foreman_ident_keeps_the_dir_until_its_foreman_ended() -> R {
        use std::io::BufRead as _;
        let (sup, dir) = supervised("r103", true)?;
        let script = "import os, pathlib, sys, time\n\
d = pathlib.Path(sys.argv[1])\n\
s = pathlib.Path('/proc/self/stat').read_bytes()\n\
start = s[s.rfind(b')') + 1:].split()[19].decode()\n\
with (d / 'foreman.ident').open('w') as f:\n    print('opened', flush=True)\n    time.sleep(0.45)\n    f.write(f'{os.getpid()} {start}\\n')\n\
try:\n    (d / 'rec.status').write_text('143')\nexcept FileNotFoundError:\n    sys.exit(3)\n";
        let mut foreman = Own(Command::new("/usr/bin/python3")
            .args(["-c", script])
            .arg(&dir)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .spawn()?);
        let mut ready = String::new();
        std::io::BufReader::new(foreman.0.stdout.take().ok_or("stdout")?).read_line(&mut ready)?;
        assert_eq!(ready.trim(), "opened");
        assert_eq!(
            fs::metadata(dir.join("foreman.ident"))?.len(),
            0,
            "the identity file is still empty at the drop"
        );
        let started = Instant::now();
        drop(sup);
        let took = started.elapsed();
        let code = foreman.0.wait()?.code();
        assert_eq!(
            code,
            Some(0),
            "the foreman's last write (rec.status) failed: the dir went while it lived (drop took {took:?})"
        );
        assert!(
            !dir.exists(),
            "{} is left after its foreman ended",
            dir.display()
        );
        Ok(())
    }

    /// LOW21-R-103. What `foreman.ident` says, in four states, and what each does to the owned directory: absent
    /// with no foreman started lets it go at once; absent with one started, or a record that cannot be read or
    /// parsed, keeps it at the deadline; a recorded process that has ended lets it go; one alive at the deadline is
    /// KILLed by its pid and start time and, once proven gone, lets it go.
    #[test]
    fn low21_r_103_foreman_states_absent_alive_gone_and_unknown() -> R {
        use super::{Foreman, foreman_settled, foreman_state};
        let bound = Duration::from_millis(300);
        let (sup, dir) = supervised("r103s", false)?;
        assert_eq!(foreman_state(&dir), Foreman::Absent);
        let started = Instant::now();
        assert!(foreman_settled(&dir, false, bound), "absent, none started");
        assert!(started.elapsed() < bound, "none started: no wait");
        assert!(
            !foreman_settled(&dir, true, bound),
            "absent, one started: kept"
        );
        assert!(started.elapsed() >= bound, "one started: waited for it");
        for text in [
            "",
            "123",
            "123 456",
            "x 456\n",
            "123 4x6\n",
            "1 456\n",
            "123\n",
        ] {
            fs::write(dir.join("foreman.ident"), text)?;
            match foreman_state(&dir) {
                Foreman::Unknown(_) => {}
                other => return Err(format!("{text:?}: {other:?}").into()),
            }
            assert!(!foreman_settled(&dir, false, bound), "{text:?}: kept");
        }
        let mut gone = Command::new("true").spawn()?;
        let gone_start =
            hoh_agents::identity::start_id(gone.id())?.ok_or("the ended child's start time")?;
        gone.wait()?;
        fs::write(
            dir.join("foreman.ident"),
            format!("{} {gone_start}\n", gone.id()),
        )?;
        assert_eq!(foreman_state(&dir), Foreman::Gone);
        assert!(foreman_settled(&dir, true, bound), "gone");
        let mut alive = Own(Command::new("/bin/sleep").arg("30").spawn()?);
        let pid = alive.0.id();
        let start = hoh_agents::identity::start_id(pid)?.ok_or("the child's start time")?;
        fs::write(dir.join("foreman.ident"), format!("{pid} {start}\n"))?;
        assert_eq!(foreman_state(&dir), Foreman::Alive(pid, start));
        assert!(
            foreman_settled(&dir, true, bound),
            "alive, then KILLed and gone"
        );
        let status = alive.0.wait()?;
        assert_eq!(
            std::os::unix::process::ExitStatusExt::signal(&status),
            Some(9),
            "KILLed at the deadline"
        );
        drop(sup);
        assert!(!dir.exists(), "{} is left", dir.display());
        Ok(())
    }

    /// LOW21-R-109. The sshd reap in `Supervision`'s drop is bounded: a child still running at the bound (as one is
    /// after a KILL that failed) is not waited on past it; a child that ends within it is reaped.
    #[test]
    fn low21_r_109_a_child_alive_at_the_reap_bound_is_left_not_waited_on() -> R {
        let mut child = Own(Command::new("/bin/sleep").arg("30").spawn()?);
        let bound = Duration::from_millis(300);
        let started = Instant::now();
        let reaped = super::reaped_within(&mut child.0, bound);
        let took = started.elapsed();
        assert!(!reaped, "a running child was reaped");
        assert!(took >= bound && took < Duration::from_secs(3), "{took:?}");
        child.0.kill()?;
        assert!(
            super::reaped_within(&mut child.0, Duration::from_secs(5)),
            "a KILLed child is reaped within the bound"
        );
        Ok(())
    }

    /// LOW21-R-106. The real `FOREMAN_PY` publishes its identity (`foreman.ident`: its pid and start time) before it
    /// starts the application, and `Supervision`'s drop waits for that foreman: its last status write lands, it has
    /// ended when the drop returns, and only then is the directory gone.
    #[test]
    fn low21_r_106_the_real_foreman_publishes_its_ident_and_ends_before_its_dir_goes() -> R {
        let (sup, dir) = supervised("r106", true)?;
        let me = std::process::id();
        let my_start = hoh_agents::identity::start_id(me)?.ok_or("this test's start time")?;
        let meta = fs::symlink_metadata(&dir)?;
        fs::write(dir.join("foreman.py"), FOREMAN_PY)?;
        let pidfile = dir.join("app.pid");
        let mut foreman = Own(Command::new("/usr/bin/python3")
            .arg(dir.join("foreman.py"))
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("HOH_CHILD_ARGV", json!(["/bin/sleep", "0.5"]).to_string())
            .env("HOH_PIDFILE", &pidfile)
            .env("HOH_STATUS", dir.join("app.status"))
            .env("HOH_OWNER_PID", me.to_string())
            .env("HOH_OWNER_START", &my_start)
            .env("HOH_OWNED_DIR", &dir)
            .env("HOH_OWNED_DEV", meta.dev().to_string())
            .env("HOH_OWNED_INO", meta.ino().to_string())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .spawn()?);
        let pid = foreman.0.id();
        let start = hoh_agents::identity::start_id(pid)?.ok_or("the foreman's start time")?;
        let end = Instant::now() + Duration::from_secs(10);
        while !pidfile.exists() {
            if Instant::now() > end {
                return Err("the foreman started no application".into());
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        let ident = fs::read_to_string(dir.join("foreman.ident")).map_err(|e| {
            format!("the foreman published no foreman.ident before its application: {e}")
        })?;
        assert_eq!(
            ident,
            format!("{pid} {start}\n"),
            "foreman.ident is the foreman's pid and start time"
        );
        drop(sup);
        let ended_by_then = foreman.0.try_wait()?;
        let code = foreman.0.wait()?.code();
        assert!(
            ended_by_then.is_some(),
            "the drop returned while the foreman lived"
        );
        assert_eq!(code, Some(0), "the foreman's last status write failed");
        assert!(
            !dir.exists(),
            "{} is left after its foreman ended",
            dir.display()
        );
        Ok(())
    }

    /// S5D-004. A test infrastructure record that cannot be read says how to get one: the script that writes it and
    /// the variable that names another. A path the variable gave is not printed.
    #[test]
    fn s5d_004_a_missing_test_infra_record_names_hoh_test_infra() -> R {
        let dir = tempfile::tempdir()?;
        let missing = dir.path().join("test-infra.json");
        for named_by_env in [false, true] {
            let err = read_infra_at(&missing, named_by_env)
                .err()
                .ok_or("a missing record was read")?
                .to_string();
            assert!(err.contains("HOH_TEST_INFRA"), "{named_by_env}: {err}");
            assert!(
                err.contains("scripts/dev/test-infra.sh"),
                "{named_by_env}: {err}"
            );
            assert_eq!(
                err.contains(&missing.display().to_string()),
                !named_by_env,
                "the path is printed only when no variable gave it: {err}"
            );
        }
        Ok(())
    }

    /// T08S2-R-201. A foreman writes its status files after its child ends, which may come after the test's last
    /// step. `Supervision`'s drop waits for the foreman it recorded (`foreman.ident`) before the owned directory goes:
    /// the foreman's last write lands, and nothing is written into a directory being removed (where a `rec.status`
    /// was once left behind).
    #[test]
    fn t08s2_r_201_the_owned_dir_goes_only_after_its_foreman_ended() -> R {
        let sup = Supervision {
            temp: OwnedTemp::new()?,
            sshd: None,
            sshd_start: None,
            tmux_socket: None,
            tmux_server: None,
        };
        let dir = sup.temp.path.clone();
        // The foreman's last steps: it records itself, its child ends a moment later, it writes the status.
        let script = "import os, pathlib, sys, time\n\
d = pathlib.Path(sys.argv[1])\n\
stat = pathlib.Path('/proc/self/stat').read_bytes()\n\
start = stat[stat.rfind(b')') + 1:].split()[19].decode()\n\
(d / 'foreman.ident').write_text(f'{os.getpid()} {start}\\n')\n\
time.sleep(0.3)\n\
try:\n    (d / 'rec.status').write_text('143')\nexcept OSError:\n    sys.exit(3)\n";
        let mut foreman = Command::new("/usr/bin/python3")
            .args(["-c", script])
            .arg(&dir)
            .spawn()?;
        let end = Instant::now() + Duration::from_secs(10);
        while !dir.join("foreman.ident").exists() {
            if Instant::now() > end {
                let _ = foreman.kill();
                let _ = foreman.wait();
                return Err("the stand-in foreman did not record itself".into());
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        drop(sup);
        let status = foreman.wait()?;
        assert_eq!(
            status.code(),
            Some(0),
            "the owned dir was removed before the foreman's last write"
        );
        assert!(!dir.exists(), "{} is left", dir.display());
        Ok(())
    }
}

/// S3-1 and S3-10 (T07S3-R-150, R-106): who ends whom around the shell that outlives hoh.
#[cfg(feature = "tui-acceptance")]
mod retain_tests {
    use super::*;

    fn wait(what: &str, bound: Duration, mut there: impl FnMut() -> R<bool>) -> R {
        let end = Instant::now() + bound;
        loop {
            let got = there()?;
            // Also a yes: behind the limit it is late (S3-31).
            if Instant::now() >= end {
                return Err(format!("{what}: not within {bound:?}, now {got}").into());
            }
            if got {
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// S3-10 (T07S3-R-106). hoh reads the Enter that ends it and is reaped before its queue is looked at: the key
    /// arrived, and there is no queue left. Any other key's wait still fails on a process that is not there.
    #[test]
    fn t07s4b2c_a_tap_needs_a_pane() {
        let at = Path::new("s3.tap");
        for mouse in [false, true] {
            for kind in [Kind::Tmux { mouse }, Kind::SshTmux { mouse }] {
                assert_eq!(pane_tap(kind, Some(at)).ok(), Some(Some(at)));
            }
        }
        for kind in [Kind::Direct, Kind::Ssh] {
            let refused = pane_tap(kind, Some(at)).expect_err("a tap without a pane");
            assert!(refused.to_string().contains("needs a tmux path"));
            assert_eq!(pane_tap(kind, None).ok(), Some(None));
        }
    }

    /// S3-4 (T07S3-R-153): one field of the path's record that is not this machine's, and no clause runs with its table.
    #[test]
    fn t07s4b2c_a_clause_takes_only_this_machine_s_table() -> R {
        let committed = manifest_path(&platform_id()?);
        let doc: Value = serde_json::from_slice(&fs::read(&committed)?)?;
        let dir = tempfile::tempdir()?;
        let copy = dir.path().join("manifest.json");
        let of = |doc: &Value, kind: Kind| -> R<_> {
            fs::write(&copy, doc.to_string())?;
            committed_table(&copy, kind)
        };
        let mouse = false;
        for (kind, fields) in [
            (Kind::Direct, &["term", "terminal"][..]),
            (Kind::Ssh, &["term", "sshd", "wrapper"]),
            (Kind::Tmux { mouse }, &["terminal", "tmux_config_sha256"]),
            (
                Kind::SshTmux { mouse },
                &["terminal", "sshd", "wrapper", "tmux_config_sha256"],
            ),
        ] {
            assert!(!of(&doc, kind)?.is_empty());
            for field in fields {
                let mut other = doc.clone();
                let entry = &mut other["paths"][kind.id()][*field];
                match entry.get("version").is_some() {
                    true => entry["version"] = json!("another"),
                    false => *entry = json!("another"),
                }
                let refused = of(&other, kind).expect_err(field).to_string();
                assert!(refused.contains(&format!("{field} is ")), "{refused}");
            }
        }
        // And the table of the variant asked for.
        let mut other = doc;
        other["paths"]["tmux"]["mouse_on_delivery"] = json!([{"sent": "0d", "received": "0a"}]);
        let on = of(&other, Kind::Tmux { mouse: true })?;
        assert_eq!(on, [(vec![0x0d], vec![0x0a])]);
        assert_ne!(of(&other, Kind::Tmux { mouse })?, on);
        Ok(())
    }

    #[test]
    fn t07s4b2c_a_key_that_ends_the_application_is_delivered_when_it_is_gone() -> R {
        let mut child = Command::new("/bin/sleep")
            .arg("30")
            .stdin(Stdio::null())
            .spawn()?;
        let pid = child.id();
        let start = hoh_agents::identity::start_id(pid)?.ok_or("start time")?;
        child.kill()?;
        child.wait()?;
        let short = Duration::from_millis(200);
        let other = wait_app_queue_empty(pid, short).err().ok_or("no process")?;
        assert!(other.to_string().contains("fd/0"), "{other}");
        wait_app_left(pid, &start, short)
    }

    /// S3-20 (T07S3-R-208). A stat file of each kind, and one that is there and cannot be read: that is no answer, and the
    /// wait for the key that ends the application does not take it for one.
    #[test]
    fn t07s4b2c_a_process_that_cannot_be_looked_at_has_not_left() -> R {
        let proc = tempfile::tempdir()?;
        let dir = proc.path().join("77");
        fs::create_dir(&dir)?;
        let stat = |state: &str, start: &str| {
            format!("77 (a) b) {state} 1{} {start} 0\n", " 0".repeat(17))
        };
        let short = Duration::from_millis(30);
        for (text, due, left) in [
            (Some(stat("S", "9000")), Standing::There, false),
            (Some(stat("Z", "9000")), Standing::Zombie, true),
            (Some(stat("S", "9001")), Standing::Another, true),
            (None, Standing::Gone, true),
            (Some(String::new()), Standing::Unread(String::new()), false),
            (
                Some("77 (a) S 1".to_owned()),
                Standing::Unread(String::new()),
                false,
            ),
        ] {
            let at = dir.join("stat");
            match &text {
                Some(text) => fs::write(&at, text)?,
                None => fs::remove_file(&at)?,
            }
            let now = || standing(proc.path(), 77, "9000");
            let got = now();
            let same = std::mem::discriminant(&got) == std::mem::discriminant(&due);
            assert!(same, "{text:?}: {got:?}, {due:?} is due");
            // An end is looked for as long as it takes; only what never comes ends at a short limit.
            let limit = if left { WAIT } else { short };
            let held = || Err("no queue".into());
            let ended = left_by(&held, &now, limit).map_err(|e| e.to_string());
            assert_eq!(ended.is_ok(), left, "{text:?}: {ended:?}");
            if let (Standing::Unread(why), Err(said)) = (&got, &ended) {
                assert!(said.contains(why.as_str()), "{said}");
            }
            left_by(&|| Ok(0), &now, WAIT)?;
        }
        Ok(())
    }

    /// S3-19 (T07S3-R-207). A command that does not end by the clause's limit is ended and reaped, and is an error.
    #[test]
    fn t07s4b2c_a_command_ends_within_the_clause_s_limit() -> R {
        let began = Instant::now();
        let mut slow = Command::new("/bin/sleep");
        let late = output_by(slow.arg("30"), began + Duration::from_millis(100));
        let said = late.err().ok_or("a command that hangs")?.to_string();
        assert!(began.elapsed() < Duration::from_secs(5), "{said}");
        let pid = said.split(' ').nth(1).ok_or("the pid")?;
        assert!(!Path::new("/proc").join(pid).exists(), "{said}");
        // More than a pipe holds, and both streams.
        let mut much = Command::new("/bin/sh");
        much.args(["-c", "head -c 300000 /dev/zero; echo why >&2; exit 3"]);
        let out = output_by(&mut much, Instant::now() + WAIT)?;
        assert_eq!((out.stdout.len(), out.status.code()), (300_000, Some(3)));
        assert_eq!(out.stderr, b"why\n");
        Ok(())
    }

    /// S3-29 (T07S3-R-305). A command that has ended, looked at only behind the limit, is reaped, and is an error all the same;
    /// so is an application that has left.
    #[test]
    fn t07s4b2c_an_end_seen_behind_the_limit_is_late() -> R {
        let child = Command::new("/bin/true").spawn()?;
        let pid = child.id();
        let start = hoh_agents::identity::start_id(pid)?.ok_or("start time")?;
        let end = Instant::now() + WAIT;
        while standing(Path::new("/proc"), pid, &start) != Standing::Zombie {
            assert!(Instant::now() < end, "the child does not end");
            std::thread::sleep(Duration::from_millis(1));
        }
        let status = reaped_by(child, Instant::now());
        assert_eq!(standing(Path::new("/proc"), pid, &start), Standing::Gone);
        let slow = || {
            std::thread::sleep(Duration::from_millis(30));
            Standing::Gone
        };
        let left = left_by(&|| Ok(0), &slow, Duration::from_millis(10));
        let late = [status.map(drop), left].map(|said| said.err().map(|e| e.to_string()));
        assert!(late.iter().all(Option::is_some), "accepted: {late:?}");
        Ok(())
    }

    /// S3-22 (T07S3-R-251). The test's stat file cannot be read for a while, once under the foreman and once under the shell
    /// that waits for `release`: nothing ends of it, and the application is started once.
    #[test]
    fn t07s4b2c_an_owner_that_cannot_be_looked_at_ends_nothing() -> R {
        let world = tempfile::Builder::new().prefix("t07s3-world-").tempdir()?;
        let retain = world.path().join("retain");
        let me = std::process::id();
        let proc = world.path().join("proc").join(me.to_string());
        fs::create_dir(&retain)?;
        fs::create_dir_all(&proc)?;
        let there = fs::read(format!("/proc/{me}/stat"))?;
        let show = |stat: &[u8]| -> R {
            fs::write(world.path().join("stat"), stat)?;
            Ok(fs::rename(world.path().join("stat"), proc.join("stat"))?)
        };
        show(&there)?;
        let mut sup = Supervision {
            temp: OwnedTemp::new()?,
            sshd: None,
            sshd_start: None,
            tmux_socket: None,
            tmux_server: None,
        };
        let dir = sup.temp.path.clone();
        let app = world.path().join("app.sh");
        let at = world.path().display();
        let body =
            format!("echo x >> {at}/starts\nwhile [ ! -f {at}/end ]; do sleep 0.02; done\nexit 7");
        fs::write(&app, body)?;
        let app = ["/bin/sh", &app.display().to_string()];
        let env = [("HOH_PROC".to_owned(), format!("{at}/proc"))];
        let script = retained_script(&sup, world.path(), &retain, &app, None, &env)?;
        fs::write(dir.join("pane.sh"), script)?;
        // The shell is dropped before the directory it works in.
        sup.temp.foreman = true;
        let mut shell = Hoh(Command::new("/bin/sh")
            .arg(dir.join("pane.sh"))
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?);
        let starts = || fs::read_to_string(world.path().join("starts")).unwrap_or_default();
        let unread = |what: &str, shell: &mut Hoh| -> R {
            // Nothing in it, then no file, and the process's directory is there all along.
            show(b"")?;
            std::thread::sleep(Duration::from_millis(300));
            assert!(proc.is_dir(), "{what}: the living test's directory is gone");
            fs::remove_file(proc.join("stat"))?;
            std::thread::sleep(Duration::from_millis(300));
            show(&there)?;
            std::thread::sleep(Duration::from_millis(200));
            assert_eq!(starts(), "x\n", "{what}: the application is started once");
            assert!(shell.0.try_wait()?.is_none(), "{what}: the shell waits");
            Ok(())
        };
        wait("the application", WAIT, || Ok(starts() == "x\n"))?;
        unread("under the foreman", &mut shell)?;
        assert!(
            !dir.join("app.status").exists(),
            "the application was ended"
        );
        fs::write(world.path().join("end"), b"")?;
        let ready = retain.join("shell-ready");
        wait("shell-ready", WAIT, || Ok(ready.exists()))?;
        unread("under the shell", &mut shell)?;
        fs::write(retain.join("release"), b"")?;
        wait("the shell", WAIT, || Ok(shell.0.try_wait()?.is_some()))?;
        assert_eq!(shell.0.wait()?.code(), Some(7));
        assert!(world.path().exists() && dir.exists(), "the test is there");
        // A foreman after the end starts nothing, whoever starts it: the status is there.
        let again = Command::new("/bin/sh")
            .arg("-c")
            .arg(format!(
                "{}exec /usr/bin/python3 {}",
                foreman_exports(&sup, &app, &dir.join("app.pid"), &dir.join("app.status"))?,
                sh_quote(&dir.join("foreman.py").display().to_string())
            ))
            .status()?;
        assert!(again.success());
        assert_eq!(starts(), "x\n", "a second foreman");
        Ok(())
    }

    /// S3-22 (T07S3-R-251). A launch that fails between the shell's start and the word to start hoh (`pipe-pane` refuses a
    /// command this long) ends its shell at once, starts nothing and leaves no directory.
    #[test]
    fn t07s4b2c_a_launch_that_fails_ends_its_shell() -> R {
        let _scope = PathScope::enter();
        enforce();
        let own = || -> R<Vec<PathBuf>> {
            let mut dirs = Vec::new();
            for entry in fs::read_dir(std::env::temp_dir())? {
                let at = entry?.path();
                let owner = fs::read(at.join("owner.json")).unwrap_or_default();
                let owner: Value = serde_json::from_slice(&owner).unwrap_or_default();
                if owner["pid"] == json!(std::process::id()) {
                    dirs.push(at);
                }
            }
            Ok(dirs)
        };
        for kind in [Kind::Tmux { mouse: false }, Kind::SshTmux { mouse: false }] {
            activate_committed(kind)?;
            let fixture = super::super::Fixture::start("", false)?;
            let retain = fixture.world.root().join("retain");
            fs::create_dir(&retain)?;
            let tap = fixture.world.root().join("x".repeat(20_000));
            let guard = RetainGuard::enter(&retain);
            let before = own()?;
            let began = Instant::now();
            let made = super::super::Client::launch_client(
                &fixture.world,
                &fixture.run,
                "s3-fails",
                Some(&tap),
                super::super::ROWS,
                super::super::COLS,
                &[],
            );
            let took = began.elapsed();
            drop(guard);
            let said = made.err().ok_or("a tap nobody can make")?.to_string();
            assert!(said.contains("pipe-pane"), "{said}");
            assert_eq!(own()?, before, "{}: a directory is left", kind.id());
            assert!(took < Duration::from_secs(4), "{}: {took:?}", kind.id());
            assert!(!retain.join("shell-status").exists(), "hoh was started");
            let left = belonging(std::process::id(), fixture.world.root())?;
            let shell = |p: &&Noted| p.command.contains("pane.sh") || p.command.contains("foreman");
            let left: Vec<_> = left.iter().filter(shell).collect();
            assert!(left.is_empty(), "{}: {left:#?}", kind.id());
        }
        Ok(())
    }

    /// S3-1 (T07S3-R-150). The shell above hoh waits twice, for the tap (`HOH_GO`) and for `release`. In each wait it ends
    /// with the test it belongs to, and both directories of that test go. The test here is a `sleep` of this one's.
    #[test]
    fn t07s4b2c_the_shell_ends_with_its_test_in_each_wait() -> R {
        for waiting in ["go", "release"] {
            let mut owner = Hoh(Command::new("/bin/sleep").arg("60").spawn()?);
            let pid = owner.0.id();
            let start = hoh_agents::identity::start_id(pid)?.ok_or("start time")?;
            let world = tempfile::Builder::new().prefix("t07s3-world-").tempdir()?;
            let retain = world.path().join("retain");
            fs::create_dir(&retain)?;
            let sup = Supervision {
                temp: OwnedTemp::new()?,
                sshd: None,
                sshd_start: None,
                tmux_socket: None,
                tmux_server: None,
            };
            let dir = sup.temp.path.clone();
            let go = dir.join("go");
            if waiting == "release" {
                fs::write(&go, b"")?;
            }
            let app = ["/bin/sh", "-c", "exit 7"];
            // The exports of `env` come last: this shell belongs to `owner`.
            let env = [
                ("HOH_OWNER_PID".to_owned(), pid.to_string()),
                ("HOH_OWNER_START".to_owned(), start),
            ];
            let script = retained_script(&sup, world.path(), &retain, &app, Some(&go), &env)?;
            fs::write(dir.join("pane.sh"), script)?;
            let mut shell = Hoh(Command::new("/bin/sh")
                .arg(dir.join("pane.sh"))
                .env_clear()
                .env("PATH", "/usr/bin:/bin")
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()?);
            if waiting == "release" {
                wait("shell-ready", WAIT, || {
                    Ok(retain.join("shell-ready").exists())
                })?;
                assert_eq!(fs::read_to_string(retain.join("shell-status"))?, "7\n");
            }
            std::thread::sleep(Duration::from_millis(200));
            assert!(shell.0.try_wait()?.is_none(), "{waiting}: the shell waits");
            owner.0.kill()?;
            owner.0.wait()?;
            wait(waiting, Duration::from_secs(5), || {
                Ok(shell.0.try_wait()?.is_some())
            })?;
            assert!(!dir.exists(), "{waiting}: {} is left", dir.display());
            assert!(
                !world.path().exists(),
                "{waiting}: the test's world is left"
            );
        }
        Ok(())
    }
}
