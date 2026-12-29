//! The client side of `hoh -p` and `hoh attach` (REQ-005, docs/adr/ADR-021.md decisions 1-6, docs/adr/ADR-031.md
//! decisions 9-12): find the project's host or start one in its own session and wait for it, then talk HTTP/1.1 to it
//! over its Unix socket.

use hoh_core::persistence::BlockDescriptor;
use rustix::{io::Errno, net};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read, Write as _};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError, Weak};
use std::time::{Duration, Instant};

/// How long a client waits for a host to answer, or for one it starts to be ready (REQ-005 decision 1: 10 s).
pub const WAIT: Duration = Duration::from_secs(10);

/// How often it looks again meanwhile.
const POLL: Duration = Duration::from_millis(20);
/// How often a client starting a host as its unit asks the manager whether the unit ended.
const LOOK: Duration = Duration::from_millis(200);
/// How long a client waits before it submits a command again ([`submit_with`]).
const RETRY_PAUSE: Duration = Duration::from_millis(200);
/// What must be left of the window for another attempt to start, a resend to a host found again too ([`submit_with`]). An
/// engineering policy that keeps a submission short, since every attempt is then awaited for up to [`WAIT`]; it says
/// nothing of how soon the host answers (DC-FLAKE71B E1).
const RETRY_FLOOR: Duration = Duration::from_secs(1);

/// What a client needs of a running host (its `host.json`).
#[derive(Clone, PartialEq, Eq)]
pub struct HostInfo {
    pub pid: u32,
    pub socket: PathBuf,
    pub token: String,
}

impl HostInfo {
    /// [`WAIT`], the bound of one request and of the window a submission's attempts start in, for the integration tests
    /// that wait for a client's requests to end: they can name this type, this module they cannot, and a bound of their
    /// own guess was shorter than the product's (FLAKE-71a).
    pub const WAIT: Duration = WAIT;
}

/// Debug without the bearer token (M4T05S3-203): other types print a `HostInfo` in their own Debug.
impl std::fmt::Debug for HostInfo {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HostInfo")
            .field("pid", &self.pid)
            .field("socket", &self.socket)
            .field("token", &"<redacted>")
            .finish()
    }
}

/// The blocks the shell may have to bring back, of one Run, each with the newest version that the readers saw
/// (DC-T04-PRE Amendment 4). Every reader of a Run's events or Timeline raises it ([`saw`]) before it hands its answer
/// on: what becomes of that answer does not matter. The socket is the project's, the same for each of its hosts.
#[derive(Debug, Default)]
pub(crate) struct Note {
    socket: PathBuf,
    held: Mutex<(String, BTreeMap<String, i64>)>,
}

/// The notes of this process, looked at by every reader.
static NOTES: Mutex<Vec<Weak<Note>>> = Mutex::new(Vec::new());

impl Note {
    pub(crate) fn open(host: &HostInfo) -> Arc<Note> {
        let (socket, held) = (host.socket.clone(), Mutex::default());
        let note = Arc::new(Note { socket, held });
        let mut notes = NOTES.lock().unwrap_or_else(PoisonError::into_inner);
        notes.push(Arc::downgrade(&note));
        note
    }

    /// It holds these `blocks` of `run` from now on, no others: each at the version given, or the newer one seen.
    pub(crate) fn hold(
        &self,
        run: &str,
        blocks: impl Iterator<Item = (String, i64)>,
    ) -> BTreeMap<String, i64> {
        let mut held = self.held.lock().unwrap_or_else(PoisonError::into_inner);
        let before = std::mem::replace(&mut *held, (run.to_owned(), blocks.collect()));
        for (id, seq) in held.1.iter_mut().filter(|_| before.0 == run) {
            *seq = before.1.get(id).map_or(*seq, |seen| *seen.max(seq));
        }
        held.1.clone()
    }
}

/// A version of a block: its Run, the block's id, the seq.
type Version<'a> = (Option<&'a str>, String, i64);

/// An answer of `host` that passed its reader's checks names these `versions`.
pub(crate) fn saw<'a>(host: &HostInfo, versions: impl Iterator<Item = Version<'a>>) {
    let notes = NOTES.lock().unwrap_or_else(PoisonError::into_inner);
    let mut open = notes.iter().filter_map(Weak::upgrade);
    let Some(note) = open.find(|note| note.socket == host.socket) else {
        return;
    };
    let mut held = note.held.lock().unwrap_or_else(PoisonError::into_inner);
    let (of, newest) = &mut *held;
    for (run, id, seq) in versions {
        if let Some(seen) = newest.get_mut(&id).filter(|_| run == Some(of)) {
            *seen = seq.max(*seen);
        }
    }
}

/// The versions of blocks that `events` are.
pub(crate) fn versions<'a>(
    events: impl IntoIterator<Item = &'a Value>,
) -> impl Iterator<Item = Version<'a>> {
    events.into_iter().flat_map(|event| {
        let text = |key: &str| event[key].as_str().unwrap_or_default();
        let seq = event["seq"].as_i64().unwrap_or_default();
        let (project, kind) = (text("project_id"), text("kind"));
        let blocks = crate::block_kinds::blocks_of(project, seq, kind, &event["payload"]);
        let run = event["run_id"].as_str();
        blocks.into_iter().map(move |(_, id)| (run, id, seq))
    })
}

/// Those that a list names. An event that is no block may carry the id of one (`public.gap`): no version of it.
pub(crate) fn listed<'a>(
    rows: impl IntoIterator<Item = &'a BlockDescriptor>,
) -> impl Iterator<Item = Version<'a>> {
    rows.into_iter()
        .filter(|row| crate::block_kinds::classify(&row.kind, &Value::Null).is_some())
        .map(|row| (row.run_id.as_deref(), row.block_id.clone(), row.seq))
}

/// Why a client could not do what it was asked, with the exit code it ends with: a refused command's code, message and
/// `details` as the host gave them (openapi Error), the status it answered with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failure {
    pub code: String,
    pub message: String,
    pub exit: u8,
    pub status: Option<u16>,
    pub details: Value,
    /// Top-level `snapshot_watermark` on a 410 `CURSOR_EXPIRED` body. Absent on other errors.
    pub snapshot_watermark: Option<i64>,
}

impl Failure {
    pub fn new(code: &str, message: impl Into<String>, exit: u8) -> Failure {
        Failure {
            code: code.to_owned(),
            message: message.into(),
            exit,
            status: None,
            details: Value::Null,
            snapshot_watermark: None,
        }
    }

    /// No host can be reached or started (69, `GONE`).
    pub fn unreachable(message: impl Into<String>) -> Failure {
        Failure::new("GONE", message, 69)
    }

    /// The last attempt of a command had no answer (`error` says why) and the host had answered an earlier one
    /// (`answered`): the result is unknown, said in the words of ADR-041 decision 41 (DC-FLAKE71B E3). The code and the
    /// exit are those of a host that does not answer. The earlier answer is kept as a diagnostic: its status, code and
    /// details, not its message, which may say that nothing was written and means that attempt only.
    fn unknown(answered: &Failure, error: &std::io::Error) -> Failure {
        let why = match error.kind() {
            std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut => {
                format!(" {} s 内没有回答", WAIT.as_secs())
            }
            _ => format!("没有回答（{error}）"),
        };
        let status = answered.status.unwrap_or_default();
        Failure {
            details: json!({"status": status, "code": answered.code, "details": answered.details}),
            ..Failure::unreachable(format!(
                "结果未知：最后一次重试{why}，未确认受理；此前 host 答 {status} {}",
                answered.code
            ))
        }
    }

    /// Whether the command's result is unknown ([`Failure::unknown`]): no answer, and the earlier one kept.
    pub(crate) fn is_unknown(&self) -> bool {
        self.status.is_none() && self.details["code"].is_string()
    }
}

/// A response: its status and body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reply {
    pub status: u16,
    pub body: Vec<u8>,
}

impl Reply {
    pub fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap_or(Value::Null)
    }
}

/// The project's `host.json`, if it names a host.
fn host_json(project: &Path) -> Option<HostInfo> {
    let text = std::fs::read_to_string(project.join(".hoh/host.json")).ok()?;
    let value: Value = serde_json::from_str(&text).ok()?;
    Some(HostInfo {
        pid: u32::try_from(value["pid"].as_u64()?).ok()?,
        socket: PathBuf::from(value["socket"].as_str()?),
        token: value["token"].as_str()?.to_owned(),
    })
}

/// Open a connection to `host` within `timeout`, with read and write timeouts of as much.
///
/// A connect waits while the listener's backlog is full (FLB-R-102). The kernel ends that wait by the socket's send
/// timeout (socket(7), `SO_SNDTIMEO`), which std cannot set before it connects: the socket is made here. With a timeout
/// set a signal ends the wait too, whatever its handler's flags (signal(7)), and leaves the socket unconnected: the
/// connect is made again for what is left of the time. Like a read's or a write's, such a wait ends up to an eighth
/// late: the kernel rounds long ones up. That is at most about 0.5 s after E2's deadline of [`WAIT`], and counts as
/// E4's scheduling (DC-FLAKE71B).
fn connect(host: &HostInfo, timeout: Duration) -> std::io::Result<UnixStream> {
    let deadline = Instant::now() + timeout;
    let address = net::SocketAddrUnix::new(&host.socket)?;
    let stream = UnixStream::from(net::socket_with(
        net::AddressFamily::UNIX,
        net::SocketType::STREAM,
        net::SocketFlags::CLOEXEC,
        None,
    )?);
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(std::io::ErrorKind::TimedOut.into());
        }
        stream.set_write_timeout(Some(left.max(Duration::from_millis(1))))?;
        match net::connect(&stream, &address) {
            Ok(()) => break,
            // The send timeout or a signal: the deadline says which.
            Err(Errno::AGAIN | Errno::INTR) => {}
            Err(e) => return Err(e.into()),
        }
    }
    stream.set_read_timeout(Some(timeout))?;
    stream.set_write_timeout(Some(timeout))?;
    Ok(stream)
}

/// Write all of `bytes` to `stream`, every blocking write ending by `deadline`: the socket's own timeout bounds one
/// write only, so a host that reads a part of a large body and stops would get it once more for the rest.
fn write_by(stream: &mut UnixStream, mut bytes: &[u8], deadline: Instant) -> std::io::Result<()> {
    while !bytes.is_empty() {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(std::io::ErrorKind::TimedOut.into());
        }
        stream.set_write_timeout(Some(left.max(Duration::from_millis(1))))?;
        match stream.write(bytes) {
            Ok(0) => return Err(std::io::ErrorKind::WriteZero.into()),
            Ok(n) => bytes = &bytes[n..],
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

/// The request's bytes: HTTP/1.1, the token, `Connection: close`, then `extra` headers.
fn request(
    host: &HostInfo,
    method: &str,
    path: &str,
    body: Option<&[u8]>,
    last_id: Option<i64>,
    extra: &[(&str, &str)],
) -> Vec<u8> {
    let mut head = format!(
        "{method} {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\nX-HoH-Token: {}\r\n",
        host.token
    );
    if let Some(id) = last_id {
        head.push_str(&format!("Last-Event-ID: {id}\r\n"));
    }
    for (name, value) in extra {
        head.push_str(name);
        head.push_str(": ");
        head.push_str(value);
        head.push_str("\r\n");
    }
    if let Some(body) = body {
        head.push_str(&format!(
            "Content-Type: application/json\r\nContent-Length: {}\r\n",
            body.len()
        ));
    }
    head.push_str("\r\n");
    let mut bytes = head.into_bytes();
    bytes.extend_from_slice(body.unwrap_or_default());
    bytes
}

/// A parsed response head: status, framing, and header names and values.
#[derive(Debug, PartialEq, Eq)]
struct ResponseHead {
    status: u16,
    chunked: bool,
    length: Option<usize>,
    headers: Vec<(String, String)>,
}

/// Read a response's head from `reader`: its status, whether its body is chunked, its length
/// otherwise, and the header names and values.
fn head(reader: &mut impl BufRead) -> std::io::Result<ResponseHead> {
    let mut raw = Vec::new();
    loop {
        let mut line = Vec::new();
        if reader.read_until(b'\n', &mut line)? == 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                "the host closed the connection",
            ));
        }
        raw.extend_from_slice(&line);
        if line == b"\r\n" || line == b"\n" {
            break;
        }
        if raw.len() > 64 * 1024 {
            return Err(std::io::Error::other("a response head over 64 KiB"));
        }
    }
    let mut headers = [httparse::EMPTY_HEADER; 32];
    let mut response = httparse::Response::new(&mut headers);
    match response.parse(&raw) {
        Ok(httparse::Status::Complete(_)) => {}
        _ => return Err(std::io::Error::other("an unreadable response head")),
    }
    let status = response.code.unwrap_or(0);
    let mut chunked = false;
    let mut length = None;
    let mut headers = Vec::new();
    for header in response.headers.iter() {
        let value = String::from_utf8_lossy(header.value);
        let value = value.trim();
        headers.push((header.name.to_owned(), value.to_owned()));
        if header.name.eq_ignore_ascii_case("transfer-encoding") && value.contains("chunked") {
            chunked = true;
        }
        if header.name.eq_ignore_ascii_case("content-length") {
            length = value.parse().ok();
        }
    }
    Ok(ResponseHead {
        status,
        chunked,
        length,
        headers,
    })
}

/// The body that follows a parsed head.
fn read_body(
    reader: &mut impl BufRead,
    chunked: bool,
    length: Option<usize>,
) -> std::io::Result<Vec<u8>> {
    let mut body = Vec::new();
    if chunked {
        loop {
            let data = chunk(reader)?;
            if data.is_empty() {
                break;
            }
            body.extend_from_slice(&data);
        }
    } else if let Some(length) = length {
        body.resize(length, 0);
        reader.read_exact(&mut body)?;
    } else {
        reader.read_to_end(&mut body)?;
    }
    Ok(body)
}

/// A response including its headers (Range needs ETag and Content-Range).
pub(crate) struct Exchange {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

/// One request with `extra` headers and its whole response. No body is sent.
pub(crate) fn exchange(
    host: &HostInfo,
    method: &str,
    path: &str,
    extra: &[(&str, &str)],
) -> std::io::Result<Exchange> {
    let deadline = Instant::now() + WAIT;
    let page = crate::connection::page(host, deadline)?;
    let mut stream = connect(host, WAIT)?;
    stream.write_all(&request(host, method, path, None, None, extra))?;
    let mut reader = BufReader::new(stream);
    let head = head(&mut reader)?;
    crate::connection::answered(host, head.status);
    let body = if let Some(page) = page {
        let data = read_body(
            &mut ByDeadline {
                reader: &mut reader,
                deadline,
            },
            head.chunked,
            head.length,
        )?;
        page.validate(head.status)?;
        data
    } else {
        read_body(&mut reader, head.chunked, head.length)?
    };
    Ok(Exchange {
        status: head.status,
        headers: head.headers,
        body,
    })
}

/// The next chunk of a chunked body; empty at its end.
fn chunk(reader: &mut impl BufRead) -> std::io::Result<Vec<u8>> {
    let mut line = String::new();
    reader.read_line(&mut line)?;
    let size = usize::from_str_radix(line.trim().split(';').next().unwrap_or("0"), 16)
        .map_err(|_| std::io::Error::other("an unreadable chunk size"))?;
    let mut data = vec![0; size];
    reader.read_exact(&mut data)?;
    let mut end = [0; 2];
    reader.read_exact(&mut end)?;
    Ok(data)
}

/// A stream reader whose every blocking read ends by `deadline` (M4-T05 S5a DC-T05S5A-COPY C6, S5AF2-R-102): before a
/// read that reaches the socket, the socket's read timeout is set to the time left (at least 1 ms: a zero timeout is
/// refused), and a read once the deadline passed is `TimedOut` at once. Bytes already buffered are read as they are.
struct ByDeadline<'a> {
    reader: &'a mut BufReader<UnixStream>,
    deadline: Instant,
}

impl ByDeadline<'_> {
    fn arm(&mut self) -> std::io::Result<()> {
        if !self.reader.buffer().is_empty() {
            return Ok(());
        }
        let left = self.deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                "the read's deadline passed",
            ));
        }
        self.reader
            .get_ref()
            .set_read_timeout(Some(left.max(Duration::from_millis(1))))
    }
}

impl Read for ByDeadline<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.arm()?;
        self.reader.read(buf)
    }
}

impl BufRead for ByDeadline<'_> {
    fn fill_buf(&mut self) -> std::io::Result<&[u8]> {
        self.arm()?;
        self.reader.fill_buf()
    }

    fn consume(&mut self, amount: usize) {
        self.reader.consume(amount);
    }
}

/// `text` as one path segment or query value: every byte but the unreserved ones percent-encoded (RFC 3986), so a
/// run id the user typed names that run and nothing else (M2T06R-54).
pub fn encode(text: &str) -> String {
    text.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                char::from(b).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// A debug transport observer. Log paths and sequence numbers only, never request headers or bodies.
pub(crate) fn transport(line: &str) {
    #[cfg(debug_assertions)]
    if let Some(path) = std::env::var_os("HOH_DEBUG_TUI_TRANSPORT")
        && let Ok(mut trace) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
    {
        let _ = trace.write_all(format!("{line}\n").as_bytes());
    }
    let _ = line;
}

/// One request and its whole response.
pub fn call(
    host: &HostInfo,
    method: &str,
    path: &str,
    body: Option<&[u8]>,
) -> std::io::Result<Reply> {
    request_until(host, method, path, body, Instant::now() + WAIT)
}

fn request_until(
    host: &HostInfo,
    method: &str,
    path: &str,
    body: Option<&[u8]>,
    deadline: Instant,
) -> std::io::Result<Reply> {
    let page = if method == "GET" {
        crate::connection::page(host, deadline)?
    } else {
        crate::connection::admit(host)?;
        None
    };
    let mut stream = connect(
        host,
        deadline
            .saturating_duration_since(Instant::now())
            .max(Duration::from_millis(1)),
    )?;
    if method == "GET" {
        transport(&format!("GET {path}"));
    }
    let bytes = request(host, method, path, body, None, &[]);
    #[cfg(debug_assertions)]
    let began = Instant::now();
    let written = write_by(&mut stream, &bytes, deadline);
    // When a command's bytes went out, taken here where they do (AC-010-03).
    #[cfg(debug_assertions)]
    if method == "POST" && path == "/v1/commands" {
        let out = Instant::now();
        crate::debug_hold::timed(|us| {
            let command: Value =
                serde_json::from_slice(body.unwrap_or_default()).unwrap_or_default();
            json!({"post": command["command_id"], "out": [us(began), us(out)]})
        });
    }
    written?;
    let mut reader = BufReader::new(stream);
    let mut bounded = ByDeadline {
        reader: &mut reader,
        deadline,
    };
    // A command's answer and a health check's are read by the deadline too, with a registered Connection or without:
    // they bound a submission (DC-FLAKE71B E2).
    let reader: &mut dyn BufRead =
        if page.is_some() || path.contains("/events?") || method != "GET" || path == "/healthz" {
            &mut bounded
        } else {
            bounded.reader
        };
    let mut source = reader;
    let head = head(&mut source)?;
    crate::connection::answered(host, head.status);
    let body = read_body(&mut source, head.chunked, head.length)?;
    if let Some(page) = page {
        page.validate(head.status)?;
    }
    #[cfg(debug_assertions)]
    if method == "GET"
        && head.status == 200
        && std::env::var_os("HOH_DEBUG_TUI_TRANSPORT").is_some()
        && let Ok(doc) = serde_json::from_slice::<Value>(&body)
        && let Some(items) = doc["items"].as_array()
    {
        transport(&format!("page {} {}", items.len(), body.len()));
    }
    Ok(Reply {
        status: head.status,
        body,
    })
}

/// Whether `host` answers its health check.
fn healthy(host: &HostInfo) -> bool {
    healthy_by(host, Instant::now() + WAIT)
}

/// Whether `host` answers its health check by `deadline`.
fn healthy_by(host: &HostInfo, deadline: Instant) -> bool {
    request_until(host, "GET", "/healthz", None, deadline).is_ok_and(|r| r.status == 200)
}

/// The host of `project` if one answers.
pub fn running(project: &Path) -> Option<HostInfo> {
    host_json(project).filter(healthy)
}

/// The host of `project` if one answers by `deadline`.
fn running_by(project: &Path, deadline: Instant) -> Option<HostInfo> {
    host_json(project).filter(|host| healthy_by(host, deadline))
}

/// The project's host: the one that answers, or one started now in its own session and waited for (REQ-005
/// behaviour 4, failure mode 4; ADR-021 decision 2). Concurrent clients take turns on a lock on the project directory,
/// so after the first ready there is exactly one host. A location the host would refuse creates nothing (78). Each
/// step has its own bound: a probe one request's [`WAIT`], the wait for the lock [`WAIT`], the start [`WAIT`] for the
/// host it starts (FL79-R-102).
pub fn ensure(project: &Path) -> Result<HostInfo, Failure> {
    if let Some(host) = running(project) {
        return Ok(host);
    }
    let mountinfo = std::fs::read_to_string("/proc/self/mountinfo")
        .map_err(|e| Failure::unreachable(format!("cannot read /proc/self/mountinfo: {e}")))?;
    let existing = hoh_core::persistence::location::existing_ancestor(&project.join(".hoh"))
        .map_err(|e| Failure::unreachable(e.to_string()))?;
    if let Err(fstype) = hoh_core::persistence::location::check(&existing, &mountinfo) {
        return Err(Failure::new(
            "DB_ON_NETWORK_FS",
            format!(
                "{} is on {fstype}: the database needs a local file system",
                existing.display()
            ),
            78,
        ));
    }
    let directory = std::fs::File::open(project)
        .map_err(|e| Failure::unreachable(format!("cannot open {}: {e}", project.display())))?;
    under_start_lock(project, &directory, start)
}

/// [`ensure`] from the start lock on: the lock on `directory` (`project` itself), the probe under it, then `start`
/// with its deadline. `start` is [`start`]; the unit tests give one that starts no host.
fn under_start_lock(
    project: &Path,
    directory: &std::fs::File,
    start: impl FnOnce(&Path, Instant) -> Result<HostInfo, Failure>,
) -> Result<HostInfo, Failure> {
    let end = Instant::now() + WAIT;
    while rustix::fs::flock(
        directory,
        rustix::fs::FlockOperation::NonBlockingLockExclusive,
    )
    .is_err()
    {
        if Instant::now() >= end {
            return Err(Failure::unreachable(
                "another client is starting the host and it did not become ready",
            ));
        }
        std::thread::sleep(POLL);
    }
    // Under the lock: a host another client started meanwhile is the one.
    if let Some(host) = running(project) {
        let _ = rustix::fs::flock(directory, rustix::fs::FlockOperation::Unlock);
        return Ok(host);
    }
    // The start waits its own WAIT for the host it starts, the 10 s its failures name, from now: `end` bounds the
    // wait for the lock (ADR-021 decision 2 step 3), and the probe above may have used it up (FL79-R-102).
    let started = start(project, Instant::now() + WAIT);
    let _ = rustix::fs::flock(directory, rustix::fs::FlockOperation::Unlock);
    started
}

/// The code of a refusal whose body names none, by its status: one of openapi Error's codes (M2T06R-61).
fn status_code(status: u16) -> &'static str {
    match status {
        400 => "BAD_REQUEST",
        403 => "FORBIDDEN",
        404 => "NOT_FOUND",
        409 => "CONFLICT",
        422 => "UNPROCESSABLE",
        _ => "GONE",
    }
}

/// The code a host's refused start names in its last line (its location or its database), else GONE.
fn refused_code(line: &str) -> &'static str {
    const CODES: [&str; 4] = [
        "DB_ON_NETWORK_FS",
        "DB_WAL_UNSUPPORTED",
        "DB_FULL",
        "DB_BUSY",
    ];
    CODES
        .into_iter()
        .find(|code| {
            line.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                .any(|w| w == *code)
        })
        .unwrap_or("GONE")
}

/// How a host can be started in a delegated scope of the user's systemd manager.
#[derive(Debug, Clone)]
pub struct Scope {
    systemd_run: std::path::PathBuf,
    /// `--expand-environment=no` (systemd 254 and later; older ones do not expand a scope's command).
    no_expansion: bool,
}

/// Whether `name` can name a user's file: not empty, no `/`, not `.` or `..` (M2T06R-556).
fn plain_name(name: &str) -> bool {
    !name.is_empty() && !name.contains('/') && name != "." && name != ".."
}

/// Whether user `name` lingers by the records in `dir` (`/var/lib/systemd/linger`): a file named after it.
fn lingers_in(dir: &Path, name: &str) -> bool {
    plain_name(name) && dir.join(name).is_file()
}

/// The user this process runs as, by name (`$USER` when it is a plain name, else `/etc/passwd` by uid).
fn user_name() -> Option<String> {
    if let Some(name) = std::env::var_os("USER")
        .and_then(|n| n.into_string().ok())
        .filter(|n| plain_name(n))
    {
        return Some(name);
    }
    let uid = rustix::process::getuid().as_raw().to_string();
    std::fs::read_to_string("/etc/passwd")
        .ok()?
        .lines()
        .find_map(|line| {
            let fields: Vec<&str> = line.split(':').collect();
            (fields.get(2) == Some(&uid.as_str())).then(|| fields[0].to_owned())
        })
}

/// Whether the user's systemd manager can keep a host running after the user's last session: it answers on
/// `$XDG_RUNTIME_DIR/systemd/private` and the user lingers (else it stops soon after the last session ends, and a host
/// it runs with it, which would end accepted work at an SSH disconnect, REQ-005 behaviour 2; M2T06R-453). Why not.
pub fn manager_that_lingers() -> Result<(), String> {
    let runtime = std::env::var_os("XDG_RUNTIME_DIR")
        .ok_or_else(|| "XDG_RUNTIME_DIR is not set: no user systemd manager to ask".to_owned())?;
    if !Path::new(&runtime).join("systemd/private").exists() {
        return Err(
            "the user's systemd manager does not answer ($XDG_RUNTIME_DIR/systemd/private)"
                .to_owned(),
        );
    }
    let name = user_name().ok_or_else(|| "this user's name is not known".to_owned())?;
    if !lingers_in(Path::new("/var/lib/systemd/linger"), &name) {
        return Err(format!(
            "user {name} does not linger: a host in the user's systemd manager would stop after the last session \
             (enable it with `loginctl enable-linger {name}`)"
        ));
    }
    Ok(())
}

/// How long `systemd-run --version` may take (M2T06R-553): it runs in a process group of its own, through the probe
/// runner, which ends the group at this limit or at `env`'s deadline, whichever comes first.
const SCOPE_PROBE_LIMIT: Duration = Duration::from_secs(2);

/// Whether a host started now can run in a delegated cgroup v2 (docs/adr/ADR-021.md decisions 2 and 8d, CR-011):
/// cgroup v2 is mounted, the user's systemd manager answers on `$XDG_RUNTIME_DIR/systemd/private`, the user lingers
/// (else that manager, and a host in one of its scopes, stops soon after the user's last session ends, which would end
/// accepted work at an SSH disconnect, REQ-005 behaviour 2; M2T06R-453) and `systemd-run` is on PATH. How, or why not
/// (then attempts are tracked by the /proc scan, degraded).
pub fn delegated_scope(env: &hoh_agents::probe::ProbeEnv) -> Result<Scope, String> {
    if !Path::new("/sys/fs/cgroup/cgroup.controllers").exists() {
        return Err("cgroup v2 is not mounted at /sys/fs/cgroup".to_owned());
    }
    manager_that_lingers()?;
    scope_on(env)
}

/// `systemd-run` on `env`'s PATH and the version it gives, bounded by [`SCOPE_PROBE_LIMIT`] and `env`'s deadline: the
/// scope it starts a host in, or why not.
fn scope_on(env: &hoh_agents::probe::ProbeEnv) -> Result<Scope, String> {
    let systemd_run = std::env::split_paths(&env.path)
        .map(|dir| dir.join("systemd-run"))
        .find(|candidate| candidate.is_file())
        .ok_or_else(|| "systemd-run is not on PATH".to_owned())?;
    // `systemd-run --version` says `systemd <n> (...)` (M2T06R-455); bounded, and in doctor's probes (M2T06R-553).
    let bounded = hoh_agents::probe::ProbeEnv {
        timeout: env.timeout.min(SCOPE_PROBE_LIMIT),
        ..env.clone()
    };
    // Why there is no version names its cause (package G2): not started, timed out or failed, each with what it was.
    let said = |why: String| format!("systemd-run --version {why} ({})", systemd_run.display());
    let version = match hoh_agents::probe::run_status(
        &systemd_run,
        &["--version"],
        &bounded,
        hoh_agents::process::InheritedHoh::PlainInheritUnchanged,
    ) {
        Err(hoh_agents::probe::ProbeError::NotStarted { .. }) => {
            return Err(said(
                "was not started: the shared time limit of the checks was already used up"
                    .to_owned(),
            ));
        }
        Err(e @ hoh_agents::probe::ProbeError::Failed { .. }) if !e.started() => {
            return Err(said(format!("was not started: {e}")));
        }
        Err(hoh_agents::probe::ProbeError::TimedOut {
            after,
            cut_by_deadline,
            ..
        }) => {
            return Err(said(if cut_by_deadline {
                format!(
                    "timed out after the {:.1} s left of the shared time limit and was ended",
                    after.as_secs_f64()
                )
            } else {
                format!(
                    "timed out at its {} s bound and was ended",
                    bounded.timeout.as_secs()
                )
            }));
        }
        Err(e) => return Err(said(format!("failed: {e}"))),
        Ok(out) if !out.status.success() => {
            return Err(said(format!(
                "failed: it ended with {}; stderr: {}",
                out.status,
                excerpt(&out.stderr)
            )));
        }
        Ok(out) => String::from_utf8_lossy(&out.stdout)
            .split_whitespace()
            .nth(1)
            .and_then(|v| v.parse::<u32>().ok())
            .ok_or_else(|| {
                said(format!(
                    "failed: it ended well but gave no version; stdout: {}",
                    excerpt(&out.stdout)
                ))
            })?,
    };
    Ok(Scope {
        systemd_run,
        no_expansion: version >= 254,
    })
}

/// What a command wrote, for a reason: its lines joined, at most 200 characters, `(nothing)` for none.
fn excerpt(bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(bytes);
    let joined = text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join(" / ");
    match joined.char_indices().nth(200) {
        _ if joined.is_empty() => "(nothing)".to_owned(),
        Some((cut, _)) => format!("{}…", &joined[..cut]),
        None => joined,
    }
}

/// How the installed hoh starts a project's host as its systemd unit (docs/adr/ADR-023.md decision 6).
#[derive(Debug, Clone)]
pub struct Unit {
    systemctl: PathBuf,
    /// `hoh-host@<instance>.service`.
    pub name: String,
    /// The instance's environment file, where the manager reads it.
    file: PathBuf,
    /// What it is to hold: the project and this client's PATH.
    text: String,
}

/// `$HOME/.local/bin/hoh`, the installed command.
fn installed_command() -> Option<PathBuf> {
    std::env::var_os("HOME").map(|home| Path::new(&home).join(".local/bin/hoh"))
}

/// Whether `project`'s host can be started as its unit (decision 6), asking the manager nothing that changes it:
/// cgroup v2, a lingering user manager, `systemctl` on PATH, this process the installed hoh, the instance loaded with
/// the installed hoh's ExecStart and an environment file of its own, and the project and PATH such that systemd takes
/// them. How, or why not.
pub fn unit_for(project: &Path, env: &hoh_agents::probe::ProbeEnv) -> Result<Unit, String> {
    if !Path::new("/sys/fs/cgroup/cgroup.controllers").exists() {
        return Err("cgroup v2 is not mounted at /sys/fs/cgroup".to_owned());
    }
    manager_that_lingers()?;
    let systemctl = std::env::split_paths(&env.path)
        .map(|dir| dir.join("systemctl"))
        .find(|candidate| candidate.is_file())
        .ok_or_else(|| "systemctl is not on PATH".to_owned())?;
    let command = installed_command().ok_or_else(|| "HOME is not set".to_owned())?;
    let this = std::env::current_exe().and_then(std::fs::canonicalize);
    if this.is_err() || this.as_ref().ok() != std::fs::canonicalize(&command).ok().as_ref() {
        return Err(format!(
            "this is not the installed hoh ({}), so its unit would run another",
            command.display()
        ));
    }
    // The instance's file is the installation's, found from where this binary is (ADR-023 design correction 1).
    let root = this
        .ok()
        .and_then(|exe| hoh_core::unit::installation_root(&exe))
        .ok_or_else(|| format!("{} is not in an installation's version", command.display()))?;
    let instance = hoh_core::unit::instance(project);
    let file = hoh_core::unit::instance_file(&root, &instance);
    let name = hoh_core::unit::unit_name(&instance);
    let bounded = hoh_agents::probe::ProbeEnv {
        timeout: env.timeout.min(SCOPE_PROBE_LIMIT),
        ..env.clone()
    };
    let shown = hoh_agents::probe::run_status(
        &systemctl,
        &[
            "--user",
            "show",
            "-p",
            "LoadState,ExecStart,EnvironmentFiles",
            &name,
        ],
        &bounded,
        hoh_agents::process::InheritedHoh::PlainInheritUnchanged,
    )
    .map_err(|e| format!("systemctl --user show {name}: {e}"))?;
    let text = String::from_utf8_lossy(&shown.stdout).into_owned();
    let listed = hoh_core::unit::lists_environment_file(&text, &file);
    let shown = hoh_core::unit::show(&text);
    let get = |key: &str| shown.get(key).map(String::as_str).unwrap_or_default();
    if get("LoadState") != "loaded" {
        return Err(format!(
            "the user's systemd manager does not load {name} (LoadState={})",
            get("LoadState")
        ));
    }
    if !hoh_core::unit::runs(get("ExecStart"), &command) {
        return Err(format!(
            "{name} does not run {} __host (a drop-in changed it?)",
            command.display()
        ));
    }
    // Only the installation's own file is ever written; a drop-in may add others (read too) or replace it (then the
    // unit is not used, M2T14R-02).
    if !listed {
        return Err(format!(
            "{name} does not read {} (a drop-in replaced its EnvironmentFile=?)",
            file.display()
        ));
    }
    let text = hoh_core::unit::environment(project, &env.path).map_err(|e| e.to_string())?;
    Ok(Unit {
        systemctl,
        name,
        file,
        text,
    })
}

/// Start `project`'s host and wait until it is ready, until `end`: as its systemd unit when this is the installed hoh
/// and the unit is there (docs/adr/ADR-023.md decision 6), so systemd restarts it after a crash; else in a delegated
/// scope of the user's systemd manager when there is one, so its attempts are tracked by cgroups of their own; directly
/// otherwise, or when the scope cannot be had (ADR-021 decision 2). A host not started as its unit is told why.
fn start(project: &Path, end: Instant) -> Result<HostInfo, Failure> {
    // Its probes and the host are started through the client's start gate: once a signal's stop began, nothing more is
    // started, and the probes are killed and reaped (docs/adr/ADR-031.md, 设计修正 2, A).
    let env = hoh_agents::probe::ProbeEnv {
        path: std::env::var_os("PATH").unwrap_or_default(),
        fixture_root: None,
        timeout: SCOPE_PROBE_LIMIT,
        log: None,
        deadline: Some(end),
        cancel: None,
        spawner: crate::signals::spawner(),
    };
    let unsupervised = match unit_for(project, &env) {
        // Under the project's lock, with no host running: the file the manager reads before it starts the host.
        Ok(unit) => match hoh_core::unit::write_environment(&unit.file, project, &unit.text) {
            Ok(()) => return supervised(project, end, &unit, &env),
            Err(e) => format!("its unit's environment file was not written ({e})"),
        },
        Err(why) => why,
    };
    let why = match delegated_scope(&env) {
        Ok(scope) => match launch(project, end, Some(&scope), None, &unsupervised) {
            Err(failure) if failure.exit != 78 && Instant::now() < end => {
                // The scope was refused (or the host ended for another reason): once more, directly.
                format!(
                    "systemd-run did not start it in a delegated scope ({})",
                    failure.message
                )
            }
            other => return other,
        },
        Err(why) => why,
    };
    launch(project, end, None, Some(&why), &unsupervised)
}

/// What a host that ended before it was ready means (`code`, its exit; `line`, the last it said): another host holds
/// the project (69), which is then the one if it answers; its location or database refused (78), the code its line
/// names (M2T06R-60); else the host is unreachable, with its line.
fn ended_before_ready(
    project: &Path,
    code: Option<i32>,
    line: String,
) -> Result<HostInfo, Failure> {
    match code {
        Some(69) => running(project).ok_or_else(|| Failure::unreachable(line)),
        Some(78) => Err(Failure::new(refused_code(&line), line, 78)),
        _ => Err(Failure::unreachable(line)),
    }
}

/// The last line with text in `file` after its first `from` bytes.
fn last_line_after(file: &Path, from: u64) -> Option<String> {
    let bytes = std::fs::read(file).ok()?;
    let after = bytes.get(usize::try_from(from).ok()?..)?;
    String::from_utf8_lossy(after)
        .lines()
        .rfind(|line| !line.trim().is_empty())
        .map(str::to_owned)
}

/// Start `project`'s host as `unit` and wait until it is ready, until `end` (decision 6): ready when host.json names
/// the unit's main process and it answers. A start systemd refuses (its start limit hit, an environment file it cannot
/// read) ends the client with 69, not another way round the limit; a host that ends before it is ready, with the unit
/// not restarting it, is judged by its exit and the last line it wrote to `$XDG_RUNTIME_DIR/hoh-host@<h>.stderr`;
/// one the unit restarts is followed until `end`.
fn supervised(
    project: &Path,
    end: Instant,
    unit: &Unit,
    env: &hoh_agents::probe::ProbeEnv,
) -> Result<HostInfo, Failure> {
    let stderr = std::env::var_os("XDG_RUNTIME_DIR")
        .map(|runtime| {
            Path::new(&runtime).join(format!("{}.stderr", unit.name.trim_end_matches(".service")))
        })
        .unwrap_or_default();
    let from = std::fs::metadata(&stderr).map_or(0, |m| m.len());
    let left = || end.saturating_duration_since(Instant::now());
    let systemctl = |args: &[&str]| {
        let bounded = hoh_agents::probe::ProbeEnv {
            timeout: left()
                .min(SCOPE_PROBE_LIMIT)
                .max(Duration::from_millis(100)),
            ..env.clone()
        };
        let mut argv = vec!["--user"];
        argv.extend_from_slice(args);
        hoh_agents::probe::run_status(
            &unit.systemctl,
            &argv,
            &bounded,
            hoh_agents::process::InheritedHoh::PlainInheritUnchanged,
        )
    };
    let show = |props: &str| {
        systemctl(&["show", "-p", props, &unit.name])
            .map(|out| hoh_core::unit::show(&String::from_utf8_lossy(&out.stdout)))
            .unwrap_or_default()
    };
    // A stop that begins while the start runs says it was interrupted, its result unknown (设计修正 2, A and D).
    let starting = crate::signals::current().map(|state| state.unit_starting(&unit.name));
    let started = hoh_agents::probe::run_status(
        &unit.systemctl,
        &["--user", "start", &unit.name],
        &hoh_agents::probe::ProbeEnv {
            timeout: left().max(Duration::from_millis(100)),
            ..env.clone()
        },
        hoh_agents::process::InheritedHoh::PlainInheritUnchanged,
    );
    drop(starting);
    let refused = match started {
        Ok(out) if out.status.success() => None,
        Ok(out) => Some(String::from_utf8_lossy(&out.stderr).trim().to_owned()),
        // Not refused: the start job runs on in the manager, which may first be stopping what the previous host left
        // (up to TimeoutStopSec, 15 s) after a crash; the host comes up when it is done (M2T14R-52).
        // Not finished is not a refusal; whether the manager has the start is asked of it, not assumed (M2T14R-102).
        Err(hoh_agents::probe::ProbeError::TimedOut { .. }) => {
            let asked = hoh_agents::probe::ProbeEnv {
                timeout: Duration::from_secs(1),
                deadline: None,
                ..env.clone()
            };
            // Only the manager's answer is reported (ADR-023 design correction 4, M2T14R-251): none (a failure, a
            // limit, a non-zero exit, no ActiveState line) is said as none, not read as "no start".
            let answer = hoh_agents::probe::run_status(
                &unit.systemctl,
                &["--user", "show", "-p", "Job,ActiveState", &unit.name],
                &asked,
                hoh_agents::process::InheritedHoh::PlainInheritUnchanged,
            )
            .ok()
            .filter(|out| out.status.success())
            .map(|out| hoh_core::unit::show(&String::from_utf8_lossy(&out.stdout)))
            .filter(|state| state.contains_key("ActiveState"));
            let found = match answer {
                Some(state) => {
                    let job = state.get("Job").map(String::as_str).unwrap_or_default();
                    let active = state
                        .get("ActiveState")
                        .map(String::as_str)
                        .unwrap_or_default();
                    if !job.is_empty()
                        || matches!(active, "activating" | "deactivating" | "reloading")
                    {
                        format!(
                            "the start goes on in the user's systemd manager (Job={job}, ActiveState={active}; after a \
                             crash systemd first stops what the previous host left, up to 15 s): run hoh again shortly"
                        )
                    } else {
                        format!(
                            "the user's systemd manager shows no start of it (Job={job}, ActiveState={active}): run \
                             hoh again"
                        )
                    }
                }
                None => "the user's systemd manager did not answer whether the start goes on: run hoh again shortly"
                    .to_owned(),
            };
            return Err(Failure::unreachable(format!(
                "{} did not finish starting within {} s; {found}, or see systemctl --user status {}",
                unit.name,
                WAIT.as_secs(),
                unit.name
            )));
        }
        Err(e) => Some(e.to_string()),
    };
    if let Some(said) = refused {
        let result = show("Result").remove("Result").unwrap_or_default();
        let host = last_line_after(&stderr, from)
            .map(|line| format!("; the host said: {line}"))
            .unwrap_or_default();
        return Err(Failure::unreachable(format!(
            "systemctl --user start {} failed (Result={result}): {said}{host}; see systemctl --user status {}",
            unit.name, unit.name
        )));
    }
    let mut looked = Instant::now();
    loop {
        if let Some(host) = host_json(project).filter(healthy)
            && show("MainPID")
                .get("MainPID")
                .and_then(|pid| pid.parse::<u32>().ok())
                == Some(host.pid)
        {
            return Ok(host);
        }
        if looked.elapsed() >= LOOK {
            looked = Instant::now();
            let state = show("ActiveState,ExecMainStatus");
            let active = state
                .get("ActiveState")
                .map(String::as_str)
                .unwrap_or_default();
            // "activating" covers the wait before an automatic restart: the restarted host is followed.
            if matches!(active, "failed" | "inactive") {
                let code = state
                    .get("ExecMainStatus")
                    .and_then(|c| c.parse::<i32>().ok());
                let line = last_line_after(&stderr, from)
                    .unwrap_or_else(|| format!("{} ended ({active})", unit.name));
                return ended_before_ready(project, code, line);
            }
        }
        if Instant::now() >= end {
            let said = last_line_after(&stderr, from)
                .map(|line| format!(": {line}"))
                .unwrap_or_default();
            return Err(Failure::unreachable(format!(
                "the host {} started did not become ready in 10 s{said}; see systemctl --user status {}",
                unit.name, unit.name
            )));
        }
        std::thread::sleep(POLL);
    }
}

/// Start `hoh __host <project>`, in `scope` if given, and wait until it is ready, until `end`. A host started
/// directly is told why (`unscoped`), which it records for `hoh doctor` (CR-012, CR12-03), and so is one not started as
/// its unit (`unsupervised`, ADR-023 decision 7).
fn launch(
    project: &Path,
    end: Instant,
    scope: Option<&Scope>,
    unscoped: Option<&str>,
    unsupervised: &str,
) -> Result<HostInfo, Failure> {
    launch_with(project, end, scope, unscoped, unsupervised, &thread)
}

/// A thread named `name` running `work`, or why it could not be made.
type Spawn<'a> =
    &'a dyn Fn(&'static str, Box<dyn FnOnce() + Send + 'static>) -> std::io::Result<()>;

/// [`Spawn`] by `std::thread::Builder`.
fn thread(name: &'static str, work: Box<dyn FnOnce() + Send + 'static>) -> std::io::Result<()> {
    std::thread::Builder::new()
        .name(name.to_owned())
        .spawn(work)
        .map(drop)
}

/// [`launch`], its threads made by `spawn`. The two a host's start needs are made before the host is (CLT-02): one
/// reads its stderr until it closes (its start errors), one waits for it once it is handed over, so that it is reaped as
/// soon as it ends however long the client lives (a TUI, an attach), never left a zombie. A thread that cannot be made
/// ends the start before anything is started; a host started always has its waiter. Only this client's own child, by
/// its handle: no signal, nothing about SIGCHLD changed.
fn launch_with(
    project: &Path,
    end: Instant,
    scope: Option<&Scope>,
    unscoped: Option<&str>,
    unsupervised: &str,
    spawn: Spawn<'_>,
) -> Result<HostInfo, Failure> {
    let program = std::env::current_exe()
        .map_err(|e| Failure::unreachable(format!("cannot find the hoh program: {e}")))?;
    let (give_stderr, take_stderr) = std::sync::mpsc::channel::<std::process::ChildStderr>();
    let (tell, said) = std::sync::mpsc::channel::<String>();
    spawn(
        "hoh-host-stderr",
        Box::new(move || {
            let mut text = String::new();
            if let Ok(mut stderr) = take_stderr.recv() {
                let _ = stderr.read_to_string(&mut text);
            }
            let _ = tell.send(text);
        }),
    )
    .map_err(|e| {
        Failure::unreachable(format!(
            "cannot start the host: no thread to read its start errors: {e}"
        ))
    })?;
    let (give_child, take_child) = std::sync::mpsc::channel::<hoh_core::spawn::WaitOnly>();
    spawn(
        "hoh-reap",
        Box::new(move || {
            if let Ok(mut child) = take_child.recv() {
                let _ = child.wait();
            }
        }),
    )
    .map_err(|e| {
        Failure::unreachable(format!(
            "cannot start the host: no thread to wait for it: {e}"
        ))
    })?;
    let mut command = match scope {
        // `--scope` runs the command itself (the pid stays the child's); `$` in the path is not expanded.
        Some(scope) => {
            let mut command = std::process::Command::new(&scope.systemd_run);
            command.args([
                "--user",
                "--scope",
                "-p",
                "Delegate=yes",
                "--quiet",
                "--collect",
            ]);
            if scope.no_expansion {
                command.arg("--expand-environment=no");
            }
            command.arg("--").arg(&program);
            command
        }
        None => std::process::Command::new(&program),
    };
    match unscoped {
        Some(why) => command.env(hoh_core::layout::UNSCOPED_ENV, why),
        None => command.env_remove(hoh_core::layout::UNSCOPED_ENV),
    };
    command.env(hoh_core::layout::UNSUPERVISED_ENV, unsupervised);
    // Where a test holds the start just before the host is spawned, and sees what came of it (debug builds only).
    crate::debug_hold::at("before-launch");
    // A host is wait-only from its spawn: nothing of this client ever signals it; its start takes a ticket at the
    // client's start gate, refused once a signal's stop began (docs/adr/ADR-031.md, 设计修正 2, A).
    let started = crate::signals::spawner().host(
        command
            .arg("__host")
            .arg(project)
            .current_dir(project)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::piped()),
    );
    crate::debug_hold::mark(
        "launch-tried",
        &match &started {
            Ok(child) => format!("launched {}", child.id()),
            Err(e) => format!("refused: {e}"),
        },
    );
    let mut child =
        started.map_err(|e| Failure::unreachable(format!("cannot start the host: {e}")))?;
    let pid = child.id();
    // Its start errors come on its stderr until it is ready (then it writes .hoh/host.log).
    if let Some(stderr) = child.take_stderr() {
        let _ = give_stderr.send(stderr);
    }
    // The waiter takes it: it receives until it gets one, so it is there for the send.
    let hand_over = |child: hoh_core::spawn::WaitOnly| {
        let _ = give_child.send(child);
    };
    loop {
        if let Some(host) = host_json(project).filter(|h| h.pid == pid && healthy(h)) {
            // The host runs on in its own session; its pipe closes when it moves stderr to its log. It stays this
            // client's child, reaped by the waiter whenever it ends.
            hand_over(child);
            return Ok(host);
        }
        if let Ok(Some(status)) = child.try_wait() {
            let text = said.recv().unwrap_or_default();
            let line = text.lines().last().unwrap_or("the host ended").to_owned();
            return ended_before_ready(project, status.code(), line);
        }
        if Instant::now() >= end {
            // Not ready yet, and not stopped: it may still be, and is reaped whenever it ends.
            hand_over(child);
            return Err(Failure::unreachable(
                "the host did not become ready in 10 s",
            ));
        }
        std::thread::sleep(POLL);
    }
}

/// A fresh id for a command and its idempotency key.
pub fn new_id() -> String {
    let mut bytes = [0u8; 16];
    let _ = rustix::rand::getrandom(&mut bytes, rustix::rand::GetRandomFlags::empty());
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    format!(
        "{}-{}-{}-{}-{}",
        &hex[0..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..32]
    )
}

/// The exit code a command the host refused ends a client with (docs/adr/ADR-031.md decision 9): by the response's
/// status, its error code and its `details`, never by its message's text (M2T13D-54).
pub fn refusal_exit(status: u16, code: &str, details: &Value) -> u8 {
    use crate::exit::{ClientEvent, client_code};
    match (status, code) {
        (400, "INVALID_TEAM_CONFIG") => client_code(ClientEvent::Config),
        (404 | 409, "RUN_NOT_FOUND") => client_code(ClientEvent::Usage),
        // The run ended between the client's read and its command (decision 7's `details.state`).
        (409, "ILLEGAL_TRANSITION")
            if details["state"]
                .as_str()
                .is_some_and(|state| crate::follow::TERMINAL.contains(&state)) =>
        {
            client_code(ClientEvent::Usage)
        }
        (503, _) => client_code(ClientEvent::HostUnavailable),
        _ => 1,
    }
}

/// Submit a command (its body with a fresh id and key) and retry the very same bytes while the host is unreachable,
/// answers a retryable 503 or no longer knows the token (a host started again), within 10 s (ADR-021 decision 4): the
/// accepted body, or why not.
///
/// The 10 s ([`WAIT`]) are when attempts start (DC-FLAKE71B). Each one, its connect, its body's write and its whole
/// answer, is awaited for up to 10 s from its own start, past the window's end too: a command the host has may still be
/// accepted. The health check between two attempts ends with the window. What came of the last attempt is the outcome:
/// the acceptance; the refusal, a retryable 503 once no other attempt may start; a result unknown when it had no answer
/// and the host had answered an earlier one ([`Failure::unknown`]); `GONE` when the host never answered.
pub fn submit(project: &Path, host: &HostInfo, command: Value) -> Result<Value, Failure> {
    submit_with(project, host, command, true)
}

/// [`submit`] for the shell's connection (M4-T05 S5a-2, lead ruling Q2): a 403 is the answer (the connection is stale
/// now), never sent again to a host found again; a request its stale connection stopped is said, not retried. A host
/// that did not answer is still found again.
pub(crate) fn submit_on_connection(
    project: &Path,
    host: &HostInfo,
    command: Value,
) -> Result<Value, Failure> {
    submit_with(project, host, command, false)
}

fn submit_with(
    project: &Path,
    host: &HostInfo,
    mut command: Value,
    again_after_403: bool,
) -> Result<Value, Failure> {
    // A draw thread may bind an id before enqueue so the acceptance echo finds that
    // exchange. A command without one still gets a fresh id. The key matches the id.
    // One call keeps this body for every retry; `fresh` builds a new command per attempt.
    let id = command["command_id"]
        .as_str()
        .filter(|id| !id.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(new_id);
    command["command_id"] = json!(id);
    command["idempotency_key"] = json!(id);
    command["schema_version"] = json!("1.0");
    let body = command.to_string().into_bytes();
    let start = Instant::now();
    let end = start + WAIT;
    let left = || end.saturating_duration_since(Instant::now());
    #[cfg(debug_assertions)]
    crate::debug_hold::timed(|us| json!({"window": [us(start), us(end)]}));
    let mut host = host.clone();
    // What the host answered last, for a last attempt without an answer.
    let mut answered: Option<Failure> = None;
    loop {
        let refused = match call(&host, "POST", "/v1/commands", Some(&body)) {
            Ok(reply) if reply.status == 202 => {
                debug_log_command(&command, &body, Some(202), None, None);
                return Ok(reply.json());
            }
            Ok(reply) => {
                let error = reply.json();
                let code = error["code"]
                    .as_str()
                    .unwrap_or_else(|| status_code(reply.status));
                debug_log_command(
                    &command,
                    &body,
                    Some(reply.status),
                    Some(code),
                    error.get("retryable").and_then(Value::as_bool),
                );
                let failure = Failure {
                    status: Some(reply.status),
                    details: error["details"].clone(),
                    snapshot_watermark: error["snapshot_watermark"].as_i64(),
                    ..Failure::new(
                        code,
                        error["message"].as_str().unwrap_or("refused"),
                        refusal_exit(reply.status, code, &error["details"]),
                    )
                };
                // A host started again meanwhile does not know the token this client read: the very same bytes go to
                // the one that answers now (M2T06R-04).
                if reply.status == 403 && again_after_403 {
                    match running_by(project, end) {
                        Some(again) if again != host && left() >= RETRY_FLOOR => {
                            host = again;
                            answered = Some(failure);
                            continue;
                        }
                        _ => return Err(failure),
                    }
                }
                if code == "STORAGE_LOW_SPACE"
                    || !(reply.status == 503 && error["retryable"] == json!(true))
                {
                    return Err(failure);
                }
                answered = Some(failure.clone());
                failure
            }
            Err(e) if crate::connection::is_stale(&e) => {
                debug_log_command(&command, &body, None, None, None);
                return Err(crate::connection::stale_failure(&e));
            }
            Err(e) => {
                debug_log_command(&command, &body, None, None, None);
                match &answered {
                    Some(answered) => Failure::unknown(answered, &e),
                    None => Failure::unreachable(format!("the host did not answer: {e}")),
                }
            }
        };
        std::thread::sleep(RETRY_PAUSE.min(left()));
        if left() >= RETRY_FLOOR
            && let Some(again) = running_by(project, end)
        {
            host = again;
        }
        // The health check may have taken the rest of the window.
        if left() < RETRY_FLOOR {
            std::thread::sleep(left());
            return Err(refused);
        }
    }
}

/// One line of the debug command log (FLAKE7R-101): `kind`, `command_id`, `expected_revision`,
/// the answer's `status` and `code` (null when the host did not answer), whether the answer said
/// it may be retried (`retryable`, null when it did not say), and `body_sha256`, the sha256 of the
/// exact bytes POSTed. A retry of the very same bytes repeats the digest; a rebuilt body with the
/// same command id does not.
#[cfg(debug_assertions)]
fn command_log_entry(
    command: &Value,
    body: &[u8],
    status: Option<u16>,
    code: Option<&str>,
    retryable: Option<bool>,
) -> Value {
    use sha2::{Digest, Sha256};
    let digest: String = Sha256::digest(body)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    json!({
        "kind": command["kind"],
        "command_id": command["command_id"],
        "expected_revision": command["expected_revision"],
        "status": status,
        "code": code,
        "retryable": retryable,
        "body_sha256": digest,
    })
}

/// Debug builds only: `HOH_DEBUG_TUI_COMMAND_LOG=<path>` appends one JSON line per HTTP command
/// submission ([`command_log_entry`]), so AC-010-02 PTY tests can verify single-submit SetMode 409
/// vs fresh-UUID SendInput 409 retry (Q4) and AC-010-03 ones a same-bytes retry (FLAKE7R-101).
/// The line is published whole: the draw thread writes `{"bound"}` to the same file (FLAKE-8).
/// Release builds compile no such trace.
fn debug_log_command(
    command: &Value,
    body: &[u8],
    status: Option<u16>,
    code: Option<&str>,
    retryable: Option<bool>,
) {
    #[cfg(debug_assertions)]
    if let Some(path) = std::env::var_os("HOH_DEBUG_TUI_COMMAND_LOG") {
        let entry = command_log_entry(command, body, status, code, retryable);
        crate::debug_hold::append_line(Path::new(&path), &entry.to_string());
    }
    #[cfg(not(debug_assertions))]
    let _ = (command, body, status, code, retryable);
}

/// Run `run_id` as the host shows it (getRun): `None` when it has no such run.
pub fn get_run(host: &HostInfo, run_id: &str) -> Result<Option<Value>, Failure> {
    match call(host, "GET", &format!("/v1/runs/{}", encode(run_id)), None) {
        Ok(reply) if reply.status == 200 => Ok(Some(reply.json())),
        Ok(reply) if reply.status == 404 => Ok(None),
        Ok(reply) => Err(Failure::unreachable(format!(
            "the host answered {}: {}",
            reply.status,
            reply.json()["message"].as_str().unwrap_or_default()
        ))),
        Err(e) => Err(Failure::unreachable(format!(
            "the host did not answer: {e}"
        ))),
    }
}

/// One page of persisted input states at watermark `H` (`GET /v1/runs/{run_id}/inputs`, CR-028 C3).
/// Omits `watermark` and `cursor` query parameters when `None`.
pub fn inputs_page(
    host: &HostInfo,
    run_id: &str,
    watermark: Option<i64>,
    limit: usize,
    cursor: Option<&str>,
) -> Result<hoh_core::persistence::InputsPage, Failure> {
    input_states(host, run_id, watermark, limit, cursor, None)
}

pub(crate) fn input_states(
    host: &HostInfo,
    run_id: &str,
    watermark: Option<i64>,
    limit: usize,
    cursor: Option<&str>,
    input_id: Option<&str>,
) -> Result<hoh_core::persistence::InputsPage, Failure> {
    read_inputs(
        |path| {
            call(host, "GET", path, None)
                .map_err(|e| Failure::unreachable(format!("the host did not answer: {e}")))
        },
        run_id,
        watermark,
        limit,
        cursor,
        input_id,
    )
}

/// Decode a pinned page the same way for both a plain host and a link that can rediscover it.
pub(crate) fn read_inputs(
    get: impl FnOnce(&str) -> Result<Reply, Failure>,
    run_id: &str,
    watermark: Option<i64>,
    limit: usize,
    cursor: Option<&str>,
    input_id: Option<&str>,
) -> Result<hoh_core::persistence::InputsPage, Failure> {
    let mut path = format!("/v1/runs/{}/inputs?limit={limit}", encode(run_id));
    if let Some(id) = input_id {
        path.push_str(&format!("&input_id={}", encode(id)));
    }
    if let Some(h) = watermark {
        path.push_str(&format!("&watermark={h}"));
    }
    if let Some(cursor) = cursor {
        path.push_str(&format!("&cursor={}", encode(cursor)));
    }
    match get(&path)? {
        reply if reply.status == 200 => serde_json::from_slice(&reply.body)
            .map_err(|e| Failure::unreachable(format!("invalid inputs page json: {e}"))),
        reply => {
            let error = reply.json();
            let code = error["code"]
                .as_str()
                .unwrap_or_else(|| status_code(reply.status));
            Err(Failure {
                status: Some(reply.status),
                details: error["details"].clone(),
                snapshot_watermark: error["snapshot_watermark"].as_i64(),
                ..Failure::new(
                    code,
                    error["message"].as_str().unwrap_or("refused"),
                    refusal_exit(reply.status, code, &error["details"]),
                )
            })
        }
    }
}

#[derive(Debug)]
pub(crate) struct RunsPage {
    pub(crate) items: Vec<Value>,
    pub(crate) cursor: Option<String>,
}

pub(crate) fn runs_page(host: &HostInfo, cursor: Option<&str>) -> Result<RunsPage, Failure> {
    let path = match cursor {
        Some(cursor) => format!("/v1/runs?limit=500&cursor={}", encode(cursor)),
        None => "/v1/runs?limit=500".to_owned(),
    };
    let page = match call(host, "GET", &path, None) {
        Ok(reply) if reply.status == 200 => reply.json(),
        Ok(reply) => {
            return Err(Failure::unreachable(format!(
                "the host answered {}",
                reply.status
            )));
        }
        Err(e) => {
            return Err(Failure::unreachable(format!(
                "the host did not answer: {e}"
            )));
        }
    };

    let next = page["next_cursor"]
        .as_str()
        .filter(|c| Some(*c) != cursor)
        .map(str::to_owned);
    Ok(RunsPage {
        items: page["items"].as_array().cloned().unwrap_or_default(),
        cursor: next,
    })
}

/// Every run of the host (listRuns, every page; ADR-021 decision 6), newest first: one not ended on a later page counts
/// as much as one on the first (M2T06R-05).
pub fn runs(host: &HostInfo) -> Result<Vec<Value>, Failure> {
    let mut all = Vec::new();
    let mut cursor: Option<String> = None;
    loop {
        let page = runs_page(host, cursor.as_deref())?;
        all.extend(page.items);
        cursor = page.cursor;
        if cursor.is_none() {
            return Ok(all);
        }
    }
}

/// Submit the command `build` makes for run `run_id`'s revision, reading the run again (`read`, getRun) and submitting
/// anew while the host says the revision is stale, within [`WAIT`] (docs/adr/ADR-031.md decision 9). A run found gone
/// or ended meanwhile is refused as 64.
pub fn fresh(
    submit: impl Fn(Value) -> Result<Value, Failure>,
    read: impl Fn() -> Result<Option<Value>, Failure>,
    run_id: &str,
    revision: i64,
    build: impl Fn(i64) -> Value,
) -> Result<Value, Failure> {
    use crate::exit::{ClientEvent, client_code};
    let end = Instant::now() + WAIT;
    let mut revision = revision;
    loop {
        match submit(build(revision)) {
            Err(failure) if failure.code == "STALE_REVISION" && Instant::now() < end => {
                match read()? {
                    None => {
                        return Err(Failure::new(
                            "RUN_NOT_FOUND",
                            format!("没有 Run {run_id}"),
                            client_code(ClientEvent::Usage),
                        ));
                    }
                    Some(run) => {
                        let state = run["state"].as_str().unwrap_or_default();
                        if crate::follow::TERMINAL.contains(&state) {
                            return Err(Failure::new(
                                "ILLEGAL_TRANSITION",
                                format!(
                                    "Run {run_id} 已结束（{state}），不能重开；请用 hoh -p '<文本>' 新建 Run"
                                ),
                                client_code(ClientEvent::Usage),
                            ));
                        }
                        revision = run["revision"].as_i64().unwrap_or(revision);
                    }
                }
            }
            other => return other,
        }
    }
}

/// Why opening an event stream failed. A 409 `CONFLICT` is the real SSE disagreement.
/// A 410 body is parsed for tests; v1 does not produce SSE expiry.
#[derive(Debug)]
pub struct StreamOpenError {
    pub status: u16,
    pub code: String,
    pub message: String,
    pub snapshot_watermark: Option<i64>,
}

impl StreamOpenError {
    fn io(error: std::io::Error) -> StreamOpenError {
        StreamOpenError {
            status: 0,
            code: "IO".to_owned(),
            message: error.to_string(),
            snapshot_watermark: None,
        }
    }
}

/// Parse a non-200 SSE open body. `snapshot_watermark` is the top-level field when present.
pub fn parse_stream_open(status: u16, body: &[u8]) -> StreamOpenError {
    let value: Value = serde_json::from_slice(body).unwrap_or(Value::Null);
    let code = value["code"]
        .as_str()
        .filter(|code| !code.is_empty())
        .unwrap_or(match status {
            409 => "CONFLICT",
            410 => "CURSOR_EXPIRED",
            _ => "ERROR",
        })
        .to_owned();
    StreamOpenError {
        status,
        code,
        message: value["message"].as_str().unwrap_or("").to_owned(),
        snapshot_watermark: value["snapshot_watermark"].as_i64(),
    }
}

/// Debug builds only: `HOH_DEBUG_TUI_SSE_LAST_EVENT_ID` forces `Last-Event-ID` so it can disagree
/// with `after`. Release builds send no such header from this hook.
fn debug_sse_last_event_id() -> Option<i64> {
    #[cfg(debug_assertions)]
    if let Ok(raw) = std::env::var("HOH_DEBUG_TUI_SSE_LAST_EVENT_ID")
        && let Ok(id) = raw.trim().parse()
    {
        return Some(id);
    }
    None
}

/// R7: re-read only the selected committed Events. A range is exclusive on
/// both sides and is pinned at the requested identity, even on sparse Runs.
/// Every read shares the original body job's absolute deadline.
pub(crate) fn exact_events(
    host: &HostInfo,
    run_id: Option<&str>,
    seqs: &[u64],
    deadline: Instant,
    take: &mut dyn FnMut(&Value) -> Result<(), crate::block_cache::ReaderError>,
) -> Result<(), crate::block_cache::ReaderError> {
    use crate::block_cache::{ReaderError, ReaderErrorKind};
    let route = run_id.map_or_else(
        || "/v1/project/events".to_owned(),
        |run| format!("/v1/runs/{}/events", encode(run)),
    );
    for &seq in seqs {
        let fail = |kind| ReaderError {
            kind,
            detail: format!("event {seq} on the exact page"),
        };
        if seq == 0 || seq > i64::MAX as u64 {
            return Err(fail(ReaderErrorKind::UnexpectedResponse));
        }
        let mut path = format!("{route}?limit=1&watermark={seq}&after_seq={}", seq - 1);
        if seq < i64::MAX as u64 {
            path.push_str(&format!("&before_seq={}", seq + 1));
        }
        if Instant::now() >= deadline {
            return Err(fail(ReaderErrorKind::Timeout));
        }
        let reply = request_until(host, "GET", &path, None, deadline)
            .map_err(|e| crate::artifact::fail_io(e).reader())?;
        if reply.status != 200 {
            return Err(crate::artifact::failure_status(reply.status, &reply.body, false).reader());
        }
        let page = reply.json();
        if page["watermark"] != seq
            || !page["next_cursor"].is_null()
            || (reply.body.len() > 256 * 1024 && page["oversize"] != true)
        {
            return Err(fail(ReaderErrorKind::UnexpectedResponse));
        }
        let items = page["items"]
            .as_array()
            .ok_or_else(|| fail(ReaderErrorKind::UnexpectedResponse))?;
        let [event] = items.as_slice() else {
            return Err(fail(ReaderErrorKind::NotFound));
        };
        if event["seq"] != seq || event["run_id"].as_str() != run_id {
            return Err(fail(ReaderErrorKind::NotFound));
        }
        if Instant::now() >= deadline {
            return Err(fail(ReaderErrorKind::Timeout));
        }
        saw(host, versions(items));
        take(event)?;
    }
    Ok(())
}

/// Why an event stream did not open: an I/O failure, or the host's status and body.
enum OpenFailure {
    Io(std::io::Error),
    Status { status: u16, body: Vec<u8> },
}

/// One frame of an event stream: an event, or the host's replay boundary.
#[derive(Debug, PartialEq)]
pub enum Frame {
    Event(Value),
    /// `: upto H`. Everything of this stream up to seq H has been sent.
    Upto(i64),
}

/// An open event stream of the host (`/v1/events`), read event by event.
#[derive(Debug)]
pub struct Events {
    reader: BufReader<UnixStream>,
    pending: Vec<u8>,
}

impl Events {
    /// Subscribe to `run_id`'s events after `after`.
    pub fn open(host: &HostInfo, run_id: &str, after: i64) -> Result<Events, StreamOpenError> {
        Self::open_scope(host, Some(run_id), after)
    }

    /// The existing reader can subscribe to the project without adding another SSE loop.
    pub(crate) fn open_scope(
        host: &HostInfo,
        run_id: Option<&str>,
        after: i64,
    ) -> Result<Events, StreamOpenError> {
        Self::open_with(host, run_id, after, debug_sse_last_event_id(), WAIT).map_err(|failure| {
            match failure {
                OpenFailure::Io(e) => StreamOpenError::io(e),
                OpenFailure::Status { status, body } => parse_stream_open(status, &body),
            }
        })
    }

    /// Opens `/v1/events` of `run_id` (the project's for None) after `after`, sending `last_event_id` when given and
    /// waiting at most `head_wait` for the response head.
    fn open_with(
        host: &HostInfo,
        run_id: Option<&str>,
        after: i64,
        last_event_id: Option<i64>,
        head_wait: Duration,
    ) -> Result<Events, OpenFailure> {
        crate::connection::admit(host).map_err(OpenFailure::Io)?;
        let mut stream = connect(host, Duration::from_secs(1)).map_err(OpenFailure::Io)?;
        stream
            .set_read_timeout(Some(Duration::from_millis(200)))
            .map_err(OpenFailure::Io)?;
        let path = match run_id {
            Some(run_id) => format!("/v1/events?run_id={}&after={after}", encode(run_id)),
            None => format!("/v1/events?after={after}"),
        };
        transport(&format!("GET {path}"));
        stream
            .write_all(&request(host, "GET", &path, None, last_event_id, &[]))
            .map_err(OpenFailure::Io)?;
        stream
            .set_read_timeout(Some(head_wait.max(Duration::from_millis(1))))
            .map_err(OpenFailure::Io)?;
        let mut reader = BufReader::new(stream);
        let head = head(&mut reader).map_err(OpenFailure::Io)?;
        crate::connection::answered(host, head.status);
        if head.status != 200 {
            let body = refusal_body(&mut reader, &head).map_err(OpenFailure::Io)?;
            return Err(OpenFailure::Status {
                status: head.status,
                body,
            });
        }
        reader
            .get_ref()
            .set_read_timeout(Some(Duration::from_millis(200)))
            .map_err(OpenFailure::Io)?;
        Ok(Events {
            reader,
            pending: Vec::new(),
        })
    }

    /// The next event, `Ok(None)` when none came within the read timeout (the caller looks at its signals and asks
    /// again); an error when the stream ended, and an `InvalidData` one naming its SSE id when an event's data cannot
    /// be read (dropping it would leave a gap, docs/adr/ADR-031.md decision 10).
    pub fn next(&mut self) -> std::io::Result<Option<Value>> {
        loop {
            match self.next_frame()? {
                Some(Frame::Event(event)) => return Ok(Some(event)),
                Some(Frame::Upto(_)) => {}
                None => return Ok(None),
            }
        }
    }

    /// Like [`Self::next`], but also returns the host's `: upto H` comment: the replay of
    /// (after, H] is complete, so every event of the subscribed run up to H has been delivered
    /// before it (ADR-041 S4, decision 31). Other comments are skipped.
    pub fn next_frame(&mut self) -> std::io::Result<Option<Frame>> {
        loop {
            if let Some(end) = self.pending.windows(2).position(|w| w == b"\n\n") {
                let block: Vec<u8> = self.pending.drain(..end + 2).collect();
                // A single oversize frame is delivered intact. Do not keep its allocation
                // for the lifetime of this subscription.
                if self.pending.capacity() > 256 * 1024 && self.pending.len() < 64 * 1024 {
                    self.pending.shrink_to_fit();
                }
                let text = String::from_utf8_lossy(&block);
                let data: String = text
                    .lines()
                    .filter_map(|l| l.strip_prefix("data:"))
                    .map(str::trim_start)
                    .collect::<Vec<_>>()
                    .join("\n");
                if data.is_empty() {
                    if let Some(upto) = text.lines().find_map(|l| {
                        l.strip_prefix(':')
                            .and_then(|c| c.trim().strip_prefix("upto "))
                            .and_then(|n| n.trim().parse::<i64>().ok())
                    }) {
                        return Ok(Some(Frame::Upto(upto)));
                    }
                    continue;
                }
                return match serde_json::from_str(&data) {
                    Ok(event) => Ok(Some(Frame::Event(event))),
                    Err(e) => {
                        let id = text
                            .lines()
                            .find_map(|l| l.strip_prefix("id:"))
                            .map_or("（无 id）", str::trim);
                        Err(std::io::Error::new(
                            std::io::ErrorKind::InvalidData,
                            format!("事件 {id} 的数据无法解析：{e}"),
                        ))
                    }
                };
            }
            match chunk(&mut self.reader) {
                Ok(data) if data.is_empty() => {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::UnexpectedEof,
                        "the event stream ended",
                    ));
                }
                Ok(data) => self.pending.extend_from_slice(&data),
                Err(e)
                    if matches!(
                        e.kind(),
                        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                    ) =>
                {
                    return Ok(None);
                }
                Err(e) => return Err(e),
            }
        }
    }
}

/// The body of a refused stream open: chunked, by its length, or to its end; read errors reach the caller.
fn refusal_body(reader: &mut impl BufRead, head: &ResponseHead) -> std::io::Result<Vec<u8>> {
    let mut body = Vec::new();
    if head.chunked {
        loop {
            let data = chunk(reader)?;
            if data.is_empty() {
                break;
            }
            body.extend_from_slice(&data);
        }
    } else if let Some(length) = head.length {
        body.resize(length, 0);
        reader.read_exact(&mut body)?;
    } else {
        reader.read_to_end(&mut body)?;
    }
    Ok(body)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use hoh_core::persistence::selftest::ProbeCommand;

    pub(crate) type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

    #[test]
    fn host_info_debug_hides_the_bearer_token() {
        // M4T05S3-203: HostInfo is exported (lib.rs) and other types print it in their Debug; its bearer token never
        // appears in a Debug rendering, while pid and socket still do.
        let host = HostInfo {
            pid: 4242,
            socket: PathBuf::from("/run/hoh-debug-probe.sock"),
            token: "secret-bearer-7f3a".to_owned(),
        };
        for shown in [format!("{host:?}"), format!("{host:#?}")] {
            assert!(!shown.contains("secret-bearer-7f3a"), "{shown}");
            assert!(
                shown.contains("4242") && shown.contains("hoh-debug-probe.sock"),
                "{shown}"
            );
            assert!(shown.contains("token"), "{shown}");
        }
    }

    #[test]
    fn fl79_r_102_a_start_after_a_hung_probe_under_the_lock_still_gets_its_own_wait() -> R {
        // FL79-R-102 (ADR-021 decision 2, steps 3 to 6): host.json names a host that accepts and never answers, so the
        // probe under the start lock takes a whole WAIT. The start after it still waits WAIT for the host it starts:
        // its failure says "did not become ready in 10 s", and a host that ends first (69: another host holds the
        // project) is seen and probed again, which a start left with nothing of its time never does.
        let dir = tempfile::tempdir()?;
        std::fs::create_dir(dir.path().join(".hoh"))?;
        let socket = dir.path().join(".hoh/host.sock");
        // Connections wait in its backlog; nothing ever answers them.
        let _hung = std::os::unix::net::UnixListener::bind(&socket)?;
        std::fs::write(
            dir.path().join(".hoh/host.json"),
            serde_json::to_vec(
                &json!({"pid": std::process::id(), "socket": socket, "token": "fl79"}),
            )?,
        )?;
        let directory = std::fs::File::open(dir.path())?;
        let mut given = None;
        let started = under_start_lock(dir.path(), &directory, |_, end| {
            given = Some(end.saturating_duration_since(Instant::now()));
            Err(Failure::unreachable("this test starts no host"))
        });
        assert!(started.is_err(), "the hung host was taken as running");
        let given = given.ok_or("the start was never reached")?;
        assert!(
            given >= WAIT - Duration::from_secs(1),
            "the start was given {given:?} of its {WAIT:?}: the probe under the lock used them up, and a failure then \
             says the host did not become ready in 10 s"
        );
        Ok(())
    }

    #[test]
    fn pk9_r_151_a_host_found_running_under_the_start_lock_unlocks_it() -> R {
        // PK9-R-151: a host another client started while this one waited for the start lock is taken as it is; the
        // lock is given back there too, as after a start, not left to the caller closing the project directory.
        let dir = tempfile::tempdir()?;
        std::fs::create_dir(dir.path().join(".hoh"))?;
        let (host, served) = scripted(dir.path(), vec![(200, json!({}))])?;
        std::fs::write(
            dir.path().join(".hoh/host.json"),
            serde_json::to_vec(
                &json!({"pid": host.pid, "socket": host.socket, "token": host.token}),
            )?,
        )?;
        let directory = std::fs::File::open(dir.path())?;
        let found = under_start_lock(dir.path(), &directory, |_, _| {
            Err(Failure::unreachable("this test starts no host"))
        });
        assert!(found.is_ok(), "the answering host was not taken as running");
        let other = std::fs::File::open(dir.path())?;
        assert!(
            rustix::fs::flock(&other, rustix::fs::FlockOperation::NonBlockingLockExclusive).is_ok(),
            "the start lock is still held after under_start_lock returned the running host"
        );
        served.join().map_err(|_| "the scripted host panicked")?;
        Ok(())
    }

    #[test]
    fn a_start_whose_helper_thread_cannot_be_made_starts_no_host() {
        // CLT-02: the stderr reader and the waiter are made before the host is; when either cannot be (EAGAIN), the
        // start ends with why and nothing is started, so no host is ever left without its waiter. The project does
        // not exist: a start that went on to spawn the host would fail there instead, saying so.
        let project = Path::new("/nonexistent/hoh-clt-02");
        for (failing, why) in [
            (1, "no thread to read its start errors"),
            (2, "no thread to wait for it"),
        ] {
            let made = std::sync::atomic::AtomicUsize::new(0);
            let spawn = |name: &'static str, work: Box<dyn FnOnce() + Send + 'static>| {
                if made.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1 == failing {
                    return Err(std::io::Error::from_raw_os_error(11));
                }
                thread(name, work)
            };
            let started = launch_with(
                project,
                Instant::now() + Duration::from_secs(1),
                None,
                None,
                "test",
                &spawn,
            );
            let failure = started
                .err()
                .unwrap_or_else(|| Failure::unreachable("started"));
            assert!(
                failure.message.contains(why),
                "{failing}: {}",
                failure.message
            );
            assert_eq!(made.load(std::sync::atomic::Ordering::SeqCst), failing);
        }
    }

    #[test]
    fn only_a_plain_user_name_with_a_linger_file_lingers() -> R {
        // M2T06R-556: an empty name (or `.`, `..`, one with `/`) named the linger directory itself, which exists, so
        // a user who does not linger got a host in a scope of a manager that stops after the last session.
        let dir = tempfile::tempdir()?;
        std::fs::write(dir.path().join("ai"), b"")?;
        std::fs::create_dir(dir.path().join("dir"))?;
        // A path that names an existing file through a directory is still no user name (M2T06R-653).
        std::fs::write(dir.path().join("dir").join("ai"), b"")?;
        assert!(lingers_in(dir.path(), "ai"));
        for name in ["", ".", "..", "ai/", "dir/ai", "./ai", "dir", "nobody"] {
            assert!(!lingers_in(dir.path(), name), "{name:?}");
        }
        Ok(())
    }

    /// Set for the probe process of the hosts these tests start.
    const PROBE_ENV: &str = "HOH_CLIENT_TESTS_PROBE";

    /// The WAL self-test's probe process of the hosts these tests start; does nothing unless started by them.
    #[test]
    #[ignore = "helper process of the WAL self-test of the hosts these tests start"]
    fn probe_helper() {
        if std::env::var_os(PROBE_ENV).is_some() {
            std::process::exit(hoh_core::persistence::selftest::probe_main());
        }
    }

    /// Start a host in a project another host of this process just let go. A process that spawns children (a parallel
    /// test's agents, or the WAL self-test's probe) shares every open file with each child until it execs, so a lock just
    /// released can still be held for that instant: a refusal (69) is tried again for a moment (as tests/host.rs does).
    pub(crate) async fn start_when_free(
        config: hoh_app::host::HostConfig,
    ) -> Result<hoh_app::host::Host, hoh_app::host::StartError> {
        let end = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            match hoh_app::host::Host::start(config.clone()).await {
                Err(e) if e.exit_code == 69 && std::time::Instant::now() < end => {
                    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                }
                other => return other,
            }
        }
    }

    /// An in-process host's configuration for `project` (the WAL probe is this test binary's helper).
    pub(crate) fn config(project: &Path) -> R<hoh_app::host::HostConfig> {
        let mut config = hoh_app::host::HostConfig::new(project);
        config.port = 0;
        config.store.wal_probe = Some(ProbeCommand {
            program: std::env::current_exe()?,
            args: [
                "client::tests::probe_helper",
                "--exact",
                "--ignored",
                "--nocapture",
                "--test-threads=1",
            ]
            .map(std::ffi::OsString::from)
            .to_vec(),
            env: vec![(PROBE_ENV.into(), "1".into())],
            answer_timeout: Duration::from_secs(10),
        });
        Ok(config)
    }

    /// A reader over a socket whose other end has had `bytes` written and is then closed (or kept open with
    /// `keep`), so a read past them ends (or times out).
    fn fed(bytes: &[u8], keep: bool) -> R<(BufReader<UnixStream>, Option<UnixStream>)> {
        let (ours, mut theirs) = UnixStream::pair()?;
        theirs.write_all(bytes)?;
        ours.set_read_timeout(Some(Duration::from_millis(50)))?;
        Ok((BufReader::new(ours), keep.then_some(theirs)))
    }

    #[test]
    fn a_response_head_gives_its_status_and_how_its_body_is_framed() -> R {
        // ADR-021 decision 4: httparse reads the head; chunked or a Content-Length, the head over at the blank line.
        let (mut r, _) = fed(
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\nrest",
            false,
        )?;
        let parsed = head(&mut r)?;
        assert_eq!(
            (parsed.status, parsed.chunked, parsed.length),
            (200, true, None)
        );
        let mut rest = String::new();
        r.read_to_string(&mut rest)?;
        assert_eq!(rest, "rest", "the body is left unread");
        let (mut r, _) = fed(
            b"HTTP/1.1 404 Not Found\r\ncontent-length: 12\r\n\r\n",
            false,
        )?;
        let parsed = head(&mut r)?;
        assert_eq!(
            (parsed.status, parsed.chunked, parsed.length),
            (404, false, Some(12))
        );
        let (mut r, _) = fed(b"HTTP/1.1 200 OK\r\n", false)?;
        assert_eq!(
            head(&mut r).map_err(|e| e.kind()),
            Err(std::io::ErrorKind::UnexpectedEof)
        );
        let (mut r, _) = fed(b"not http at all\r\n\r\n", false)?;
        assert!(head(&mut r).is_err());
        Ok(())
    }

    #[test]
    fn a_chunked_body_is_read_chunk_by_chunk_to_its_empty_end() -> R {
        let (mut r, _) = fed(b"5\r\nhello\r\n3;x=1\r\nabc\r\n0\r\n\r\n", false)?;
        assert_eq!(chunk(&mut r)?, b"hello");
        assert_eq!(chunk(&mut r)?, b"abc", "a chunk extension is ignored");
        assert_eq!(chunk(&mut r)?, b"");
        let (mut r, _) = fed(b"zz\r\nhello\r\n", false)?;
        assert!(chunk(&mut r).is_err());
        Ok(())
    }

    /// ADR-041 S4 decision 31 (M4T02S4-101). The host's `: upto H` comment is a frame; a
    /// keep-alive comment is not, and `next` still skips both.
    #[test]
    fn the_event_stream_gives_the_hosts_upto_comment_as_a_frame() -> R {
        let frames: &[&[u8]] = &[
            b"id: 5\ndata: {\"seq\":5}\n\n",
            b":\n\n",
            b": upto 111\n\n",
            b"id: 112\ndata: {\"seq\":112}\n\n",
            b": upto 113\n\n",
        ];
        let mut body = Vec::new();
        for frame in frames {
            body.extend_from_slice(format!("{:x}\r\n", frame.len()).as_bytes());
            body.extend_from_slice(frame);
            body.extend_from_slice(b"\r\n");
        }
        let (reader, _theirs) = fed(&body, true)?;
        let mut events = Events {
            reader,
            pending: Vec::new(),
        };
        assert_eq!(events.next_frame()?, Some(Frame::Event(json!({"seq": 5}))));
        assert_eq!(events.next_frame()?, Some(Frame::Upto(111)));
        assert_eq!(events.next()?, Some(json!({"seq": 112})));
        assert_eq!(events.next()?, None, "next skips the upto comment");
        Ok(())
    }

    #[test]
    fn the_event_stream_gives_each_events_data_and_nothing_for_a_comment() -> R {
        // An event split over two chunks, a keep-alive comment, an event whose data spans two lines; then nothing for
        // a while (None), then the stream's end (an error, so the caller resubscribes after its last seq).
        let frames: &[&[u8]] = &[
            b"id: 3\ndata: {\"seq\":",
            b"3}\n\n",
            b": keep-alive\n\n",
            b"id: 4\ndata: {\"seq\":\ndata: 4}\n\n",
        ];
        let mut body = Vec::new();
        for frame in frames {
            body.extend_from_slice(format!("{:x}\r\n", frame.len()).as_bytes());
            body.extend_from_slice(frame);
            body.extend_from_slice(b"\r\n");
        }
        let (reader, theirs) = fed(&body, true)?;
        let mut events = Events {
            reader,
            pending: Vec::new(),
        };
        assert_eq!(events.next()?, Some(json!({"seq": 3})));
        assert_eq!(events.next()?, Some(json!({"seq": 4})));
        assert_eq!(events.next()?, None, "nothing new yet");
        let mut theirs = theirs.ok_or("no writer")?;
        theirs.write_all(b"0\r\n\r\n")?;
        assert_eq!(
            events.next().map_err(|e| e.kind()),
            Err(std::io::ErrorKind::UnexpectedEof)
        );
        Ok(())
    }

    #[test]
    fn an_event_whose_data_cannot_be_read_is_an_error_naming_its_id() -> R {
        // Decision 10: dropping it would leave a gap in what the client shows (REQ-004 behaviour 3).
        let frames: &[&[u8]] = &[
            b"id: 6\ndata: {\"seq\":6}\n\n",
            b"id: 7\ndata: {\"seq\": 7,\n\n",
        ];
        let mut body = Vec::new();
        for frame in frames {
            body.extend_from_slice(format!("{:x}\r\n", frame.len()).as_bytes());
            body.extend_from_slice(frame);
            body.extend_from_slice(b"\r\n");
        }
        let (reader, _theirs) = fed(&body, true)?;
        let mut events = Events {
            reader,
            pending: Vec::new(),
        };
        assert_eq!(events.next()?, Some(json!({"seq": 6})));
        let error = events
            .next()
            .err()
            .ok_or("an unreadable event was not an error")?;
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
        assert!(error.to_string().contains("7"), "{error}");
        Ok(())
    }

    #[test]
    fn a_refused_command_ends_the_client_by_its_status_code_and_details() {
        // Decision 9 and M2T13D-54.
        let state = |s: &str| json!({"state": s});
        for ended in ["COMPLETED", "FAILED", "CANCELLED"] {
            assert_eq!(
                refusal_exit(409, "ILLEGAL_TRANSITION", &state(ended)),
                64,
                "{ended}"
            );
        }
        for (details, why) in [
            (json!({}), "no state"),
            (json!(null), "no details"),
            (state("RUNNING"), "a state not ended"),
            (state("INCOMPLETE"), "INCOMPLETE is not ended"),
            (
                json!({"question_id": "q1", "precondition": "handoff", "detail": "x"}),
                "an answer's precondition",
            ),
        ] {
            assert_eq!(
                refusal_exit(409, "ILLEGAL_TRANSITION", &details),
                1,
                "{why}"
            );
        }
        assert_eq!(
            refusal_exit(400, "INVALID_TEAM_CONFIG", &json!({"key_path": "team"})),
            78
        );
        assert_eq!(refusal_exit(400, "BAD_REQUEST", &json!(null)), 1);
        assert_eq!(refusal_exit(404, "RUN_NOT_FOUND", &json!(null)), 64);
        assert_eq!(refusal_exit(409, "RUN_NOT_FOUND", &json!(null)), 64);
        assert_eq!(refusal_exit(409, "STALE_REVISION", &json!(null)), 1);
        assert_eq!(refusal_exit(422, "CAPABILITY_UNSUPPORTED", &json!(null)), 1);
        assert_eq!(refusal_exit(503, "UNPROCESSABLE", &json!(null)), 69);
        assert_eq!(
            refusal_exit(503, "SPEC_SOURCE_UNAVAILABLE", &json!(null)),
            69
        );
    }

    /// A host on a socket of `dir` that answers each request with the next of `replies` (status, body), then closes.
    fn scripted(
        dir: &Path,
        replies: Vec<(u16, Value)>,
    ) -> R<(HostInfo, std::thread::JoinHandle<()>)> {
        let socket = dir.join("s");
        let listener = std::os::unix::net::UnixListener::bind(&socket)?;
        let served = std::thread::spawn(move || {
            for (status, body) in replies {
                let Ok((mut stream, _)) = listener.accept() else {
                    return;
                };
                let mut reader = BufReader::new(stream.try_clone().expect("a socket clone"));
                let mut length = 0;
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                        break;
                    }
                    if let Some(n) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                        length = n.trim().parse().unwrap_or(0);
                    }
                }
                let mut request = vec![0; length];
                let _ = reader.read_exact(&mut request);
                let body = body.to_string();
                let _ = write!(
                    stream,
                    "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
            }
        });
        Ok((
            HostInfo {
                pid: 1,
                socket,
                token: "t".to_owned(),
            },
            served,
        ))
    }

    #[test]
    fn test_034_03_m3b07_client_retries_spec_source_unavailable() -> R {
        // Mock HTTP transport, product client retry loop: a retryable source failure uses the existing 503 path.
        let dir = tempfile::tempdir()?;
        let accepted = json!({"command_id":"C","run_id":"R","revision":2,"status":"ACCEPTED"});
        let (host, served) = scripted(
            dir.path(),
            vec![
                (
                    503,
                    json!({"code":"SPEC_SOURCE_UNAVAILABLE","message":"source read failed",
                "retryable":true,"current_revision":1}),
                ),
                (202, accepted.clone()),
            ],
        )?;
        let result = submit(
            dir.path(),
            &host,
            json!({"kind":"ApproveSpec","run_id":"R"}),
        );
        served.join().map_err(|_| "the scripted host panicked")?;
        assert_eq!(result, Ok(accepted));
        Ok(())
    }

    #[test]
    fn two_refusals_with_the_same_message_and_other_details_end_differently() -> R {
        // M2T13D-54: "the run has ended" for a run in T is 64; the same text for an answer's precondition is 1.
        let dir = tempfile::Builder::new().prefix("hoh").tempdir_in("/tmp")?;
        let message = "Run 已结束";
        let mut got = Vec::new();
        for details in [
            json!({"state": "CANCELLED"}),
            json!({"question_id": "q1", "precondition": "p"}),
        ] {
            let sub = tempfile::Builder::new()
                .prefix("s")
                .tempdir_in(dir.path())?;
            let (host, served) = scripted(
                sub.path(),
                vec![(
                    409,
                    json!({"code": "ILLEGAL_TRANSITION", "message": message, "retryable": false,
                    "current_revision": 3, "details": details}),
                )],
            )?;
            let failure = submit(
                dir.path(),
                &host,
                json!({"kind": "SendInput", "run_id": "K"}),
            )
            .err()
            .ok_or("not refused")?;
            served.join().map_err(|_| "the scripted host panicked")?;
            assert_eq!((failure.status, &failure.details), (Some(409), &details));
            got.push((failure.code, failure.message, failure.exit));
        }
        assert_eq!(
            got,
            vec![
                ("ILLEGAL_TRANSITION".to_owned(), message.to_owned(), 64),
                ("ILLEGAL_TRANSITION".to_owned(), message.to_owned(), 1),
            ]
        );
        Ok(())
    }

    #[test]
    fn a_refusal_is_named_by_a_code_of_the_contract() {
        // M2T06R-60, -61: a refused start by the code its line names; a body with no code by its status.
        assert_eq!(
            refused_code("hoh host: DB_WAL_UNSUPPORTED: the probe saw no lock"),
            "DB_WAL_UNSUPPORTED"
        );
        assert_eq!(refused_code("hoh host: the schema is too new"), "GONE");
        assert_eq!(status_code(404), "NOT_FOUND");
        assert_eq!(status_code(500), "GONE");
    }

    #[test]
    fn a_path_segment_keeps_only_unreserved_bytes() {
        assert_eq!(encode("R-1_a.b~"), "R-1_a.b~");
        assert_eq!(encode("R1?x"), "R1%3Fx");
        assert_eq!(encode("a b/c#%"), "a%20b%2Fc%23%25");
        assert_eq!(encode("é"), "%C3%A9");
    }

    #[test]
    fn a_command_given_a_host_started_again_since_goes_to_the_new_one() -> R {
        // M2T06R-04: the client read a host's token, that host stopped normally and another started (another token);
        // the command is accepted by the new host.
        let dir = tempfile::Builder::new().prefix("hoh").tempdir_in("/tmp")?;
        let project = dir.path().join("p");
        std::fs::create_dir_all(&project)?;
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()?;
        let first = runtime.block_on(hoh_app::host::Host::start(config(&project)?))?;
        let stale = running(&project).ok_or("no host")?;
        runtime.block_on(first.shutdown());
        let second = runtime.block_on(start_when_free(config(&project)?))?;
        let now = running(&project).ok_or("no second host")?;
        assert_ne!(now.token, stale.token);
        let accepted = submit(
            &project,
            &stale,
            json!({
                "expected_revision": 0,
                "kind": "StartRun",
                "run_id": null,
                "payload": {"goal": "x", "mode": "AUTO", "interactive": false},
            }),
        )
        .map_err(|f| format!("{}: {}", f.code, f.message))?;
        assert_eq!(accepted["status"], "ACCEPTED");
        let run_id = accepted["run_id"].as_str().ok_or("no run_id")?;
        let run = call(&now, "GET", &format!("/v1/runs/{run_id}"), None)?;
        assert_eq!(run.status, 200);
        runtime.block_on(second.shutdown());
        Ok(())
    }

    /// A stand-in `systemd-run` running the shell `body`, with `mode`, alone in a directory of its own: that directory
    /// (the PATH to give), kept alive by the returned guard.
    fn stand_in(body: &str, mode: u32) -> R<(tempfile::TempDir, std::ffi::OsString)> {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir()?;
        let fake = dir.path().join("systemd-run");
        std::fs::write(&fake, format!("#!/bin/sh\n{body}"))?;
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(mode))?;
        let path = dir.path().as_os_str().to_owned();
        Ok((dir, path))
    }

    /// The scope check's probe environment on `path`, with the shared `deadline` and a log of its commands.
    fn scope_env(
        path: std::ffi::OsString,
        deadline: Option<Instant>,
    ) -> (hoh_agents::probe::ProbeEnv, hoh_agents::probe::RunLog) {
        let log = hoh_agents::probe::RunLog::default();
        let env = hoh_agents::probe::ProbeEnv {
            path,
            fixture_root: None,
            timeout: Duration::from_secs(20),
            log: Some(log.clone()),
            deadline,
            cancel: None,
            spawner: crate::signals::spawner(),
        };
        (env, log)
    }

    /// Why the scope check gave no scope.
    fn refused(env: &hoh_agents::probe::ProbeEnv) -> R<String> {
        match scope_on(env) {
            Ok(_) => Err("a scope".into()),
            Err(why) => Ok(why),
        }
    }

    #[test]
    fn a_scope_check_without_systemd_run_says_it_is_not_on_path() -> R {
        // Package G2 (docs/adr/ADR-015.md note, CR-011): the cause "not started" because there is no systemd-run.
        let empty = tempfile::tempdir()?;
        let (env, _) = scope_env(empty.path().as_os_str().to_owned(), None);
        assert_eq!(refused(&env)?, "systemd-run is not on PATH");
        Ok(())
    }

    #[test]
    fn a_scope_probe_with_none_of_the_shared_limit_left_says_it_was_not_started() -> R {
        // Package G2: the shared limit (doctor's 20 s, a start's end) used up before `systemd-run --version` is not
        // "no version within 2 s": it was never started, and the reason says why (item 21: 5 of 5 doctor failures).
        let (_dir, path) = stand_in("echo 'systemd 255 (255.4-1)'\n", 0o755)?;
        let spent = Instant::now()
            .checked_sub(Duration::from_millis(1))
            .ok_or("no instant before now")?;
        let (env, _) = scope_env(path, Some(spent));
        let why = refused(&env)?;
        assert!(
            why.starts_with("systemd-run --version was not started: ")
                && why.contains("time limit")
                && why.contains("used up"),
            "{why}"
        );
        Ok(())
    }

    #[test]
    fn a_scope_probe_that_cannot_be_run_says_it_was_not_started_and_the_error() -> R {
        // Package G2: a systemd-run that cannot be executed (here not executable) was not started either; the reason
        // gives the error, and doctor's record of the command says it did not start.
        let (_dir, path) = stand_in("echo 'systemd 255'\n", 0o644)?;
        let (env, log) = scope_env(path, None);
        let why = refused(&env)?;
        assert!(
            why.starts_with("systemd-run --version was not started: ")
                && why.contains("Permission denied"),
            "{why}"
        );
        let records = log.lock().map_err(|_| "poisoned")?.clone();
        assert!(
            records.runs.iter().all(|run| !run.started),
            "{:?}",
            records.runs
        );
        Ok(())
    }

    #[test]
    fn a_scope_probe_that_does_not_answer_says_it_timed_out_at_its_bound() -> R {
        // Package G2: one that never answers timed out, at its own 2 s bound or at what was left of the shared limit,
        // and the reason says which.
        let (_dir, path) = stand_in("exec /bin/sleep 30\n", 0o755)?;
        let (env, _) = scope_env(path.clone(), None);
        let why = refused(&env)?;
        assert!(
            why.starts_with("systemd-run --version timed out ") && why.contains("its 2 s bound"),
            "{why}"
        );
        let (env, _) = scope_env(path, Some(Instant::now() + Duration::from_millis(300)));
        let why = refused(&env)?;
        assert!(
            why.starts_with("systemd-run --version timed out ")
                && why.contains("left of the shared time limit"),
            "{why}"
        );
        Ok(())
    }

    #[test]
    fn a_scope_probe_that_fails_says_its_exit_and_what_it_wrote() -> R {
        // Package G2: one that ends with an error says its exit status and an excerpt of its stderr; one that ends
        // well without a version says what it answered instead.
        let (_dir, path) = stand_in(
            "echo 'Failed to connect to bus: No medium found' >&2\nexit 1\n",
            0o755,
        )?;
        let (env, _) = scope_env(path, None);
        let why = refused(&env)?;
        assert!(
            why.starts_with("systemd-run --version failed: ")
                && why.contains("exit status: 1")
                && why.contains("Failed to connect to bus: No medium found"),
            "{why}"
        );
        let (_dir, path) = stand_in("echo 'no version here'\n", 0o755)?;
        let (env, _) = scope_env(path, None);
        let why = refused(&env)?;
        assert!(
            why.starts_with("systemd-run --version failed: ")
                && why.contains("no version")
                && why.contains("no version here"),
            "{why}"
        );
        Ok(())
    }

    #[test]
    fn storage_low_space_is_never_auto_retried_even_if_retryable_true() -> R {
        // M4A-2003 / CR-028 §5: STORAGE_LOW_SPACE must never auto-retry even if a host sets retryable=true,
        // and must return exit 69 with code and details intact.
        use std::os::unix::net::UnixListener;
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
        let dir = tempfile::Builder::new().prefix("hoh").tempdir_in("/tmp")?;
        let socket = dir.path().join("s.sock");
        let listener = UnixListener::bind(&socket)?;
        listener.set_nonblocking(true)?;
        let posts = Arc::new(AtomicUsize::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let (posts_srv, stop_srv) = (Arc::clone(&posts), Arc::clone(&stop));
        let details = json!({
            "reason": "STORAGE_LOW_SPACE",
            "available_bytes": 1_000_000u64,
            "required_bytes": 33_587_200u64,
            "min_free_bytes": 33_554_432u64,
        });
        let body = json!({
            "code": "STORAGE_LOW_SPACE",
            "message": "input not accepted: storage space is insufficient",
            "retryable": true,
            "current_revision": 1,
            "details": details,
        })
        .to_string();
        let served = std::thread::spawn(move || {
            while !stop_srv.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let _ = stream.set_nonblocking(false);
                        let mut reader = BufReader::new(stream.try_clone().expect("clone"));
                        let mut length = 0usize;
                        loop {
                            let mut line = String::new();
                            if reader.read_line(&mut line).unwrap_or(0) == 0
                                || line == "\r\n"
                                || line == "\n"
                            {
                                break;
                            }
                            if let Some(n) =
                                line.to_ascii_lowercase().strip_prefix("content-length:")
                            {
                                length = n.trim().parse().unwrap_or(0);
                            }
                        }
                        let mut req = vec![0; length];
                        let _ = reader.read_exact(&mut req);
                        posts_srv.fetch_add(1, Ordering::SeqCst);
                        let _ = write!(
                            stream,
                            "HTTP/1.1 503 Service Unavailable\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        );
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });
        let host = HostInfo {
            pid: 1,
            socket,
            token: "t".to_owned(),
        };
        let failure = submit(
            dir.path(),
            &host,
            json!({"kind": "SendInput", "run_id": "R", "expected_revision": 1, "payload": {"text": "x"}}),
        )
        .err()
        .ok_or("expected STORAGE_LOW_SPACE refusal")?;
        stop.store(true, Ordering::SeqCst);
        served.join().map_err(|_| "server panicked")?;
        assert_eq!(posts.load(Ordering::SeqCst), 1, "must not auto-retry");
        assert_eq!(failure.code, "STORAGE_LOW_SPACE");
        assert_eq!(failure.status, Some(503));
        assert_eq!(failure.exit, 69);
        assert_eq!(failure.details, details);
        Ok(())
    }

    /// ADR-021 decision 4 / ADR-041 S4 decision 35. A retryable 503 `DB_FULL` is retried with the
    /// same command bytes inside the 10 s window. Mock socket, not a live host and not fault injection.
    #[test]
    fn db_full_retries_the_same_bytes_inside_the_ten_second_window() -> R {
        use std::os::unix::net::UnixListener;
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::{Arc, Mutex};
        let dir = tempfile::Builder::new().prefix("s4-dbfull").tempdir()?;
        let socket = dir.path().join("s.sock");
        let listener = UnixListener::bind(&socket)?;
        listener.set_nonblocking(true)?;
        let bodies = Arc::new(Mutex::new(Vec::<Vec<u8>>::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let (bodies_srv, stop_srv) = (Arc::clone(&bodies), Arc::clone(&stop));
        let body = json!({
            "code": "DB_FULL",
            "message": "the database's file system is full; nothing was written",
            "retryable": true,
            "current_revision": 1,
            "details": {"reason": "DB_FULL"},
        })
        .to_string();
        let served = std::thread::spawn(move || {
            while !stop_srv.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let _ = stream.set_nonblocking(false);
                        let mut reader = BufReader::new(stream.try_clone().expect("clone"));
                        let mut length = 0usize;
                        loop {
                            let mut line = String::new();
                            if reader.read_line(&mut line).unwrap_or(0) == 0
                                || line == "\r\n"
                                || line == "\n"
                            {
                                break;
                            }
                            if let Some(n) =
                                line.to_ascii_lowercase().strip_prefix("content-length:")
                            {
                                length = n.trim().parse().unwrap_or(0);
                            }
                        }
                        let mut req = vec![0; length];
                        let _ = reader.read_exact(&mut req);
                        if let Ok(mut got) = bodies_srv.lock() {
                            got.push(req);
                        }
                        let _ = write!(
                            stream,
                            "HTTP/1.1 503 Service Unavailable\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        );
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });
        let host = HostInfo {
            pid: 1,
            socket,
            token: "t".to_owned(),
        };
        let started = Instant::now();
        let failure = submit(
            dir.path(),
            &host,
            json!({"kind": "SendInput", "run_id": "R", "expected_revision": 1, "payload": {"text": "same"}}),
        )
        .err()
        .ok_or("expected DB_FULL refusal")?;
        let elapsed = started.elapsed();
        stop.store(true, Ordering::SeqCst);
        served.join().map_err(|_| "server panicked")?;
        let got = bodies.lock().map_err(|_| "poisoned")?.clone();
        assert!(
            got.len() > 1,
            "DB_FULL must be retried inside the window, posts={}",
            got.len()
        );
        assert!(
            got.windows(2).all(|pair| pair[0] == pair[1]),
            "retries must resend the same bytes"
        );
        assert!(
            elapsed >= Duration::from_secs(10) && elapsed < Duration::from_secs(13),
            "the same-bytes window is 10 s, elapsed {elapsed:?}"
        );
        assert_eq!(failure.code, "DB_FULL");
        assert_eq!(failure.status, Some(503));
        Ok(())
    }

    /// What the mock host of [`submitted_to`] does with one request.
    #[derive(Clone, Copy)]
    enum Mock {
        /// The whole request read, then this status's answer ([`mock_body`]): its head so many milliseconds later, its
        /// body so many after the head.
        Says(u16, u64, u64),
        /// The whole request read, then this status's answer, and the host is gone: its socket refuses the next one.
        Leaves(u16),
        /// The whole request read, then nothing: the connection stays open.
        Silent,
        /// The request's head read and no more of its body than came with it, then nothing.
        Deaf,
        /// The whole request read, then the first 100 bytes of an answer, one every 100 ms, then nothing.
        Trickling,
    }

    /// The mock host's 503 `DB_FULL` in no time.
    const FULL: Mock = Mock::Says(503, 0, 0);

    /// One request as the mock host's script sees it: whether it is a POST (else the health check), how many POSTs came
    /// before it, and when it came, since the submission began.
    #[derive(Clone, Copy)]
    struct Asked {
        post: bool,
        nth: usize,
        at: Duration,
    }

    /// How the client of [`submitted_to`] knows the mock host.
    #[derive(Debug, Clone, Copy, PartialEq)]
    enum Knows {
        /// A client without a shell.
        Plain,
        /// The shell, whose Connection is registered.
        Shell,
        /// A client without a shell that read the credentials of the host before this one.
        TheOneBefore,
    }

    /// What came of one submission to a mock host: its result, how long it took, and of every POST when it came and its
    /// body, when the host read it whole.
    struct Submitted {
        got: Result<Value, Failure>,
        elapsed: Duration,
        posts: Vec<(Duration, Option<Vec<u8>>)>,
    }

    fn mock_body(status: u16) -> String {
        let refusal = |code: &str, message: &str, retryable: bool, details: Value| json!({"code": code, "message": message, "retryable": retryable, "current_revision": 1, "details": details});
        match status {
            200 => json!({}),
            202 => json!({"status": "ACCEPTED"}),
            403 => refusal(
                "FORBIDDEN",
                "missing or wrong X-HoH-Token",
                false,
                Value::Null,
            ),
            422 => refusal("UNPROCESSABLE", "no such role", false, Value::Null),
            _ => refusal(
                "DB_FULL",
                "the database's file system is full; nothing was written",
                true,
                json!({"reason": "DB_FULL"}),
            ),
        }
        .to_string()
    }

    /// A project whose `host.json` names a mock host on a Unix socket, the listener of that socket, and the host as a
    /// client that `knows` it does.
    fn mock_host(
        knows: Knows,
    ) -> std::io::Result<(
        tempfile::TempDir,
        std::os::unix::net::UnixListener,
        HostInfo,
    )> {
        let dir = tempfile::Builder::new().prefix("flake71b-").tempdir()?;
        let socket = dir.path().join("s.sock");
        let listener = std::os::unix::net::UnixListener::bind(&socket)?;
        std::fs::create_dir(dir.path().join(".hoh"))?;
        std::fs::write(
            dir.path().join(".hoh/host.json"),
            json!({"pid": 1, "socket": &socket, "token": "t"}).to_string(),
        )?;
        let host = HostInfo {
            pid: if knows == Knows::TheOneBefore { 2 } else { 1 },
            socket,
            token: "t".to_owned(),
        };
        Ok((dir, listener, host))
    }

    /// One SendInput of `text` submitted as a client that `knows` the host submits it.
    fn submit_text(
        project: &Path,
        host: &HostInfo,
        knows: Knows,
        text: &str,
    ) -> Result<Value, Failure> {
        let command = json!({"kind": "SendInput", "run_id": "R", "expected_revision": 1, "payload": {"text": text}});
        if knows == Knows::Shell {
            let _shell = crate::connection::Connection::open(project, host.clone());
            submit_on_connection(project, host, command)
        } else {
            submit(project, host, command)
        }
    }

    /// One SendInput of `text` submitted to a mock host that does with each request what `script` says.
    fn submitted_to(
        text: &str,
        knows: Knows,
        script: impl Fn(Asked) -> Mock + Send + 'static,
    ) -> std::io::Result<Submitted> {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, Ordering};
        let (dir, listener, host) = mock_host(knows)?;
        listener.set_nonblocking(true)?;
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = Arc::clone(&stop);
        let started = Instant::now();
        let served = std::thread::spawn(move || {
            let mut listener = Some(listener);
            let mut posts = Vec::new();
            let mut open = Vec::new();
            while !stopped.load(Ordering::SeqCst) {
                let Some(Ok((mut stream, _))) = listener.as_ref().map(|l| l.accept()) else {
                    std::thread::sleep(Duration::from_millis(5));
                    continue;
                };
                let at = started.elapsed();
                let Ok(reading) = stream
                    .set_nonblocking(false)
                    .and_then(|()| stream.try_clone())
                else {
                    break;
                };
                let mut reader = BufReader::new(reading);
                let mut lines = Vec::new();
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap_or(0) == 0 || line.trim().is_empty() {
                        break;
                    }
                    lines.push(line.to_ascii_lowercase());
                }
                let post = lines.first().is_some_and(|line| line.starts_with("post "));
                let does = script(Asked {
                    post,
                    nth: posts.len(),
                    at,
                });
                if matches!(does, Mock::Deaf) {
                    if post {
                        posts.push((at, None));
                    }
                    open.push(stream);
                    continue;
                }
                let length = lines
                    .iter()
                    .find_map(|line| line.strip_prefix("content-length:"))
                    .and_then(|n| n.trim().parse().ok())
                    .unwrap_or(0usize);
                let mut body = vec![0; length];
                let whole = reader.read_exact(&mut body).is_ok();
                if post {
                    posts.push((at, whole.then_some(body)));
                }
                let (status, before_head, before_body) = match does {
                    Mock::Says(status, head, body) => (status, head, body),
                    Mock::Leaves(status) => {
                        listener = None;
                        (status, 0, 0)
                    }
                    Mock::Trickling => (503, 0, 0),
                    Mock::Silent | Mock::Deaf => {
                        open.push(stream);
                        continue;
                    }
                };
                let answer = mock_body(status);
                let head = format!(
                    "HTTP/1.1 {status} Answer\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    answer.len()
                );
                if matches!(does, Mock::Trickling) {
                    for byte in head.as_bytes().chunks(1).take(100) {
                        if stream.write_all(byte).is_err() {
                            break;
                        }
                        std::thread::sleep(Duration::from_millis(100));
                    }
                    open.push(stream);
                    continue;
                }
                std::thread::sleep(Duration::from_millis(before_head));
                let _ = stream.write_all(head.as_bytes());
                std::thread::sleep(Duration::from_millis(before_body));
                let _ = stream.write_all(answer.as_bytes());
            }
            posts
        });
        let got = submit_text(dir.path(), &host, knows, text);
        let elapsed = started.elapsed();
        stop.store(true, Ordering::SeqCst);
        let posts = served
            .join()
            .map_err(|_| std::io::Error::other("the mock host panicked"))?;
        Ok(Submitted {
            got,
            elapsed,
            posts,
        })
    }

    /// What the mock hosts' clients may take beyond the bound a case names, for a loaded machine's scheduling. It is a
    /// tolerance, not derived; a step with another clock than its own adds at least twice as much in every case.
    const MARGIN: Duration = Duration::from_secs(2);

    /// When a mock host starts to do something else than refuse the command for now.
    const LATE: Duration = Duration::from_secs(4);

    /// TEST-010-03, FLAKE-71b (DC-FLAKE71B E1 to E4; ADR-021 decision 4: the same key and bytes again "within 10 s" is
    /// when a retry starts; AC-010-03: the refusal is seen after the window). The outcome is the last attempt's, each
    /// attempt awaited to its own start + 10 s: an answer that comes by then, after the window too, is the host's answer,
    /// whatever it is; no answer by then, after the host answered an earlier attempt, is an unknown result that names
    /// that answer and never says that nothing was written; a host that never answered is `GONE`. Every attempt carries
    /// the same key and the same bytes. Mock sockets, not a live host and not fault injection.
    #[test]
    fn flake71b_test_010_03_the_last_attempt_is_awaited_to_its_own_deadline_and_its_outcome_stands()
    {
        enum Want {
            Accepted,
            /// The host's own refusal: its code, status and message.
            Refused(&'static str, u16, &'static str),
            /// No answer, the host's earlier one kept: its code, status and details, and why there was none.
            Unknown(&'static str, u16, Value, &'static str),
            Gone(&'static str),
        }
        enum Ends {
            /// With the window.
            Window,
            /// So long after the last attempt came to the host.
            AfterTheLast(Duration),
        }
        fn late(then: Mock) -> impl Fn(Asked) -> Mock + Send + 'static {
            move |asked| match (asked.post, asked.at < LATE) {
                (true, true) => FULL,
                (true, false) => then,
                (false, _) => Mock::Says(200, 0, 0),
            }
        }
        fn found_again(then: Mock) -> impl Fn(Asked) -> Mock + Send + 'static {
            move |asked| match (asked.post, asked.nth) {
                (true, 0) => Mock::Says(403, 0, 0),
                (true, _) => then,
                (false, _) => Mock::Says(200, 0, 0),
            }
        }
        const SAID: &str = "the database's file system is full; nothing was written";
        const UNANSWERED: &str = "10 s 内没有回答";
        let full = || json!({"reason": "DB_FULL"});
        let secs = Duration::from_secs;
        type Ran = std::thread::JoinHandle<std::io::Result<Submitted>>;
        fn plain(text: String, script: impl Fn(Asked) -> Mock + Send + 'static) -> Ran {
            std::thread::spawn(move || submitted_to(&text, Knows::Plain, script))
        }
        fn same(script: impl Fn(Asked) -> Mock + Send + 'static) -> Ran {
            plain("same".to_owned(), script)
        }
        fn before(script: impl Fn(Asked) -> Mock + Send + 'static) -> Ran {
            std::thread::spawn(move || submitted_to("same", Knows::TheOneBefore, script))
        }
        let cases: Vec<(&'static str, Want, Ends, Ran)> = vec![
            (
                "every attempt is refused for now",
                Want::Refused("DB_FULL", 503, SAID),
                Ends::Window,
                same(late(FULL)),
            ),
            (
                "a late retry is accepted",
                Want::Accepted,
                Ends::AfterTheLast(secs(0)),
                same(late(Mock::Says(202, 0, 0))),
            ),
            (
                "a late retry is refused for good",
                Want::Refused("UNPROCESSABLE", 422, "no such role"),
                Ends::AfterTheLast(secs(0)),
                same(late(Mock::Says(422, 0, 0))),
            ),
            (
                "a late retry is accepted after the window",
                Want::Accepted,
                Ends::AfterTheLast(secs(8)),
                same(late(Mock::Says(202, 8_000, 0))),
            ),
            (
                "a late retry's 202 ends after the window",
                Want::Accepted,
                Ends::AfterTheLast(secs(8)),
                same(late(Mock::Says(202, 0, 8_000))),
            ),
            (
                "a late retry is refused for now after the window",
                Want::Refused("DB_FULL", 503, SAID),
                Ends::AfterTheLast(secs(8)),
                same(late(Mock::Says(503, 8_000, 0))),
            ),
            (
                "a late retry is not answered",
                Want::Unknown("DB_FULL", 503, full(), UNANSWERED),
                Ends::AfterTheLast(WAIT),
                same(late(Mock::Silent)),
            ),
            (
                "a late retry of 1 MiB is not read",
                Want::Unknown("DB_FULL", 503, full(), UNANSWERED),
                Ends::AfterTheLast(WAIT),
                plain("k".repeat(1 << 20), late(Mock::Deaf)),
            ),
            (
                "a late retry is answered a byte at a time",
                Want::Unknown("DB_FULL", 503, full(), UNANSWERED),
                Ends::AfterTheLast(WAIT),
                same(late(Mock::Trickling)),
            ),
            (
                "the host is gone after it refused",
                Want::Unknown("DB_FULL", 503, full(), "Connection refused"),
                Ends::Window,
                same(late(Mock::Leaves(503))),
            ),
            (
                "a late health check is not answered",
                Want::Refused("DB_FULL", 503, SAID),
                Ends::Window,
                same(|asked| match (asked.post, asked.at < LATE) {
                    (true, _) => FULL,
                    (false, true) => Mock::Says(200, 0, 0),
                    (false, false) => Mock::Silent,
                }),
            ),
            (
                "nothing is ever answered",
                Want::Gone(
                    "the host did not answer: Resource temporarily unavailable (os error 11)",
                ),
                Ends::Window,
                same(|_| Mock::Silent),
            ),
            (
                "the host found again accepts",
                Want::Accepted,
                Ends::AfterTheLast(secs(0)),
                before(found_again(Mock::Says(202, 0, 0))),
            ),
            (
                "the host found again does not answer",
                Want::Unknown("FORBIDDEN", 403, Value::Null, UNANSWERED),
                Ends::AfterTheLast(WAIT),
                before(found_again(Mock::Silent)),
            ),
        ];
        let mut problems = Vec::new();
        for (name, want, ends, case) in cases {
            let Submitted {
                got,
                elapsed,
                posts,
            } = match case.join() {
                Ok(Ok(ran)) => ran,
                other => {
                    problems.push(format!("{name}: no result: {:?}", other.map(|r| r.err())));
                    continue;
                }
            };
            let last = posts.last().map(|(at, _)| *at).unwrap_or_default();
            println!(
                "{name}: {elapsed:.2?} in all, {} attempts, the last at {last:.2?}: {}",
                posts.len(),
                match &got {
                    Ok(accepted) => accepted.to_string(),
                    Err(f) => format!("{} {:?}: {} {}", f.code, f.status, f.message, f.details),
                }
            );
            let due = match ends {
                Ends::Window => WAIT,
                Ends::AfterTheLast(wait) => last + wait,
            };
            if elapsed + MARGIN < due || elapsed >= due + MARGIN {
                problems.push(format!("{name}: it took {elapsed:?}, not {due:?}"));
            }
            if elapsed >= WAIT + WAIT + MARGIN {
                problems.push(format!(
                    "{name}: {elapsed:?} is past the window's end + {WAIT:?}"
                ));
            }
            match (&got, &want) {
                (Ok(accepted), Want::Accepted) if accepted["status"] == "ACCEPTED" => {}
                (Err(f), Want::Refused(code, status, message))
                    if (f.code.as_str(), f.status, f.message.as_str())
                        == (*code, Some(*status), *message) => {}
                (Err(f), Want::Gone(message))
                    if (f.code.as_str(), f.status, f.message.as_str(), f.exit)
                        == ("GONE", None, *message, 69)
                        && f.details.is_null() => {}
                (Err(f), Want::Unknown(code, status, details, why))
                    if (f.code.as_str(), f.status, f.exit) == ("GONE", None, 69) =>
                {
                    let kept = format!("{status} {code}");
                    for part in ["结果未知", "未确认受理", kept.as_str(), *why] {
                        if !f.message.contains(part) {
                            problems.push(format!("{name}: no {part:?} in {:?}", f.message));
                        }
                    }
                    if f.message.contains("nothing was written") {
                        problems.push(format!("{name}: an unknown result says {:?}", f.message));
                    }
                    let kept = json!({"status": status, "code": code, "details": details});
                    if f.details != kept {
                        problems.push(format!("{name}: kept {}, not {kept}", f.details));
                    }
                }
                (other, _) => problems.push(format!("{name}: {other:?}")),
            }
            let retried = !matches!(want, Want::Gone(_));
            if posts.len() < if retried { 2 } else { 1 } {
                problems.push(format!("{name}: {} attempts", posts.len()));
            }
            let bodies: Vec<&Vec<u8>> =
                posts.iter().filter_map(|(_, body)| body.as_ref()).collect();
            if bodies.windows(2).any(|pair| pair[0] != pair[1]) {
                problems.push(format!("{name}: a retry sent other bytes"));
            }
            for body in &bodies {
                let sent: Value = serde_json::from_slice(body).unwrap_or(Value::Null);
                if sent["idempotency_key"].as_str().is_none_or(str::is_empty)
                    || sent["idempotency_key"] != sent["command_id"]
                {
                    problems.push(format!("{name}: an attempt without its key"));
                }
            }
        }
        assert!(problems.is_empty(), "{problems:#?}");
    }

    /// TEST-010-03, FLAKE-71b: the window's end cuts off no attempt of a host that answers as usual, here in 500 ms: each
    /// attempt is answered and the refusal comes as the host said it.
    #[test]
    fn flake71b_test_010_03_a_host_that_answers_slowly_is_not_cut_off_by_the_window() -> R {
        let Submitted {
            got,
            elapsed,
            posts,
        } = submitted_to("same", Knows::Plain, |asked| {
            if asked.post {
                Mock::Says(503, 500, 0)
            } else {
                Mock::Says(200, 0, 0)
            }
        })?;
        let failure = got.err().ok_or("expected the DB_FULL refusal")?;
        assert_eq!(
            (failure.code.as_str(), failure.message.as_str()),
            (
                "DB_FULL",
                "the database's file system is full; nothing was written"
            )
        );
        assert!(
            elapsed >= WAIT,
            "refused before the window ended: {elapsed:?}"
        );
        assert!(posts.len() >= 2, "{} attempts", posts.len());
        Ok(())
    }

    /// TEST-010-03, FLB-R-101 (DC-FLAKE71B E2): a health check between two attempts ends with the window however its
    /// answer comes, here its head 5 s after the request and its body 5.5 s after the head, each inside what one read may
    /// take; for a client without a registered Connection as for the shell.
    #[test]
    fn flbr101_test_010_03_a_health_check_answered_in_parts_ends_with_the_window() {
        let cases = [Knows::Plain, Knows::Shell].map(|knows| {
            let ran = std::thread::spawn(move || {
                submitted_to("same", knows, |asked| match (asked.post, asked.at < LATE) {
                    (true, _) => FULL,
                    (false, true) => Mock::Says(200, 0, 0),
                    (false, false) => Mock::Says(200, 5_000, 5_500),
                })
            });
            (knows, ran)
        });
        let mut problems = Vec::new();
        for (knows, ran) in cases {
            match ran.join() {
                Ok(Ok(Submitted { got, elapsed, .. })) => {
                    println!("{knows:?}: {elapsed:.2?}");
                    if elapsed < WAIT || elapsed >= WAIT + MARGIN {
                        problems.push(format!(
                            "{knows:?}: it took {elapsed:?}, the window is {WAIT:?}"
                        ));
                    }
                    if !matches!(&got, Err(f) if f.code == "DB_FULL" && f.status == Some(503)) {
                        problems.push(format!("{knows:?}: {got:?}"));
                    }
                }
                other => problems.push(format!("{knows:?}: {:?}", other.map(|r| r.err()))),
            }
        }
        assert!(problems.is_empty(), "{problems:#?}");
    }

    /// TEST-010-03, FLB-R-102 (DC-FLAKE71B E2): the connect is a part of the attempt its deadline bounds. The host listens
    /// and its backlog is full, so a connect waits for it, here until the listener is gone 5 s after the attempt's
    /// deadline.
    #[test]
    fn flbr102_test_010_03_a_full_listen_backlog_holds_a_connect_no_longer_than_its_attempt() -> R {
        let mut problems = Vec::new();
        let cases = [Knows::Plain, Knows::Shell].map(|knows| {
            let ran = std::thread::spawn(move || -> std::io::Result<_> {
                let (dir, listener, host) = mock_host(knows)?;
                // One connection waits to be accepted: the backlog of 0 is full.
                rustix::net::listen(&listener, 0)?;
                let waiting = UnixStream::connect(&host.socket)?;
                let started = Instant::now();
                let (done, stop) = std::sync::mpsc::channel::<()>();
                let gone = std::thread::spawn(move || {
                    let _ = stop.recv_timeout(WAIT + Duration::from_secs(5));
                    drop((listener, waiting));
                });
                let got = submit_text(dir.path(), &host, knows, "same");
                let elapsed = started.elapsed();
                drop(done);
                let _ = gone.join();
                Ok((got, elapsed))
            });
            (knows, ran)
        });
        for (knows, ran) in cases {
            match ran.join() {
                Ok(Ok((got, elapsed))) => {
                    println!("{knows:?}: {elapsed:.2?}");
                    if elapsed < WAIT || elapsed >= WAIT + MARGIN {
                        problems.push(format!(
                            "{knows:?}: the connect took {elapsed:?}, its attempt has {WAIT:?}"
                        ));
                    }
                    if !matches!(&got, Err(f) if f.code == "GONE" && f.details.is_null()) {
                        problems.push(format!("{knows:?}: {got:?}"));
                    }
                }
                other => problems.push(format!("{knows:?}: {:?}", other.map(|r| r.err()))),
            }
        }
        assert!(problems.is_empty(), "{problems:#?}");
        Ok(())
    }

    /// Set in the process of its own that [`alone`] starts, to the case it runs.
    const ALONE: &str = "HOH_CLIENT_TESTS_ALONE";

    /// This test binary running `test` alone, for `case`: the other tests make and end threads beside a test, and a
    /// process that is stopped stops them all.
    fn alone(test: &str, case: &str) -> std::io::Result<std::process::Child> {
        std::process::Command::new(std::env::current_exe()?)
            .args(["--exact", test, "--nocapture", "--test-threads=1"])
            .env(ALONE, case)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
    }

    /// The threads of this process by id, each with its name.
    fn threads() -> std::io::Result<std::collections::BTreeMap<String, String>> {
        std::fs::read_dir("/proc/self/task")?
            .map(|task| {
                let task = task?;
                let name = std::fs::read_to_string(task.path().join("comm"))?;
                let id = task.file_name().to_string_lossy().into_owned();
                Ok((id, name.trim_end().to_owned()))
            })
            .collect()
    }

    /// TEST-010-03, FLB-R-102 (DC-FLAKE71B E2): an attempt whose time ran out in its connect leaves nothing behind. The
    /// listener's backlog stays full and the listener stays there, so whatever waits for it goes on waiting; the attempt
    /// has returned within its bound, and the process has the threads it had before.
    #[test]
    fn flbr102_test_010_03_a_connect_out_of_time_leaves_no_thread_behind() -> R {
        let Ok(case) = std::env::var(ALONE) else {
            let test =
                "client::tests::flbr102_test_010_03_a_connect_out_of_time_leaves_no_thread_behind";
            let cases = ["Plain", "Shell"].map(|case| (case, alone(test, case)));
            let mut problems = Vec::new();
            for (case, child) in cases {
                let ran = child?.wait_with_output()?;
                let said = String::from_utf8_lossy(&ran.stdout);
                println!("{said}");
                if !ran.status.success() || !said.contains("1 passed") {
                    let why = String::from_utf8_lossy(&ran.stderr);
                    problems.push(format!("{case}: {}: {why}", ran.status));
                }
            }
            assert!(problems.is_empty(), "{}", problems.join("\n"));
            return Ok(());
        };
        let knows = if case == "Shell" {
            Knows::Shell
        } else {
            Knows::Plain
        };
        let (dir, listener, host) = mock_host(knows)?;
        rustix::net::listen(&listener, 0)?;
        let _waiting = UnixStream::connect(&host.socket)?;
        let before = threads()?;
        let started = Instant::now();
        let got = submit_text(dir.path(), &host, knows, "same");
        let elapsed = started.elapsed();
        let after = threads()?;
        println!("{knows:?}: {elapsed:.2?}, threads before {before:?}, after {after:?}");
        assert!(
            elapsed >= WAIT && elapsed < WAIT + MARGIN,
            "{knows:?}: the attempt took {elapsed:?}, it has {WAIT:?}"
        );
        assert!(
            matches!(&got, Err(f) if f.code == "GONE" && f.details.is_null()),
            "{knows:?}: {got:?}"
        );
        assert_eq!(
            after, before,
            "{knows:?}: the threads after the attempt are not those before it"
        );
        Ok(())
    }

    /// TEST-010-03, FLB-R-102 (DC-FLAKE71B E2): a signal does not end an attempt in its connect. A socket with a send
    /// timeout is not waited for again after one (signal(7)): a handler's, as of a terminal that is resized, or a stop and
    /// a continue, as here, which interrupts every thread. The connect goes on to its own deadline, and no further: it is
    /// interrupted until it returns, so one that waits its whole time again after each signal does not end in time
    /// (FLB-R-200).
    #[test]
    fn flbr102_test_010_03_a_connect_that_is_interrupted_keeps_its_deadline() -> R {
        // More than MARGIN: a connect that counts only half of the time it already took is out of time as well.
        const BOUND: Duration = Duration::from_secs(3);
        const CONNECTING: &str = "connecting to a listener whose backlog is full";
        if std::env::var_os(ALONE).is_some() {
            let (_dir, listener, host) = mock_host(Knows::Plain)?;
            rustix::net::listen(&listener, 0)?;
            let _waiting = UnixStream::connect(&host.socket)?;
            println!("{CONNECTING}");
            let started = Instant::now();
            let got = connect(&host, BOUND);
            let elapsed = started.elapsed();
            println!("{elapsed:.2?}: {got:?}");
            assert!(
                matches!(&got, Err(e) if e.kind() == std::io::ErrorKind::TimedOut),
                "after {elapsed:?}: {got:?}"
            );
            assert!(
                elapsed >= BOUND && elapsed < BOUND + MARGIN,
                "the connect took {elapsed:?}, it has {BOUND:?}"
            );
            return Ok(());
        }
        let mut child = alone(
            "client::tests::flbr102_test_010_03_a_connect_that_is_interrupted_keeps_its_deadline",
            "interrupted",
        )?;
        let pid = rustix::process::Pid::from_child(&child);
        let mut said = BufReader::new(child.stdout.take().ok_or("no stdout")?);
        let mut line = String::new();
        while !line.contains(CONNECTING) {
            line.clear();
            if said.read_line(&mut line)? == 0 {
                return Err(format!("the connect did not begin: {}", child.wait()?).into());
            }
        }
        // Until the child has ended. A connect that goes on after all it may take has failed: the signals stop, so that it
        // ends and says how long it took, and one that goes on for as long again is killed.
        let limit = BOUND + MARGIN + Duration::from_secs(1);
        let (began, mut interruptions) = (Instant::now(), 0);
        while child.try_wait()?.is_none() {
            // The child is not reaped, so its id is its own. A stop that could not be sent leaves nothing to continue.
            if began.elapsed() < limit {
                rustix::process::kill_process(pid, rustix::process::Signal::STOP)?;
                std::thread::sleep(Duration::from_millis(20));
                rustix::process::kill_process(pid, rustix::process::Signal::CONT)?;
                interruptions += 1;
            } else if began.elapsed() >= limit * 2 {
                child.kill()?;
            }
            std::thread::sleep(Duration::from_millis(200));
        }
        let mut rest = String::new();
        said.read_to_string(&mut rest)?;
        println!(
            "{interruptions} interruptions in {:.2?}: {rest}",
            began.elapsed()
        );
        let ran = child.wait_with_output()?;
        assert!(
            ran.status.success() && rest.contains("1 passed"),
            "{}: {}",
            ran.status,
            String::from_utf8_lossy(&ran.stderr)
        );
        Ok(())
    }

    /// TEST-010-03, FLB-R-104 (DC-FLAKE71B E1): the resend to a host found again after a 403 (ADR-021 decision 4) starts by
    /// the rule of every attempt. Here the 403 comes 9.3 s after the submission began: what is left of the window is less
    /// than an attempt may start with, so nothing is sent again and the 403 is the refusal.
    #[test]
    fn flbr104_test_010_03_no_resend_to_a_host_found_again_starts_in_the_windows_last_second() -> R
    {
        let Submitted {
            got,
            elapsed,
            posts,
        } = submitted_to("same", Knows::TheOneBefore, |asked| {
            match (asked.post, asked.nth) {
                (true, 0) => Mock::Says(403, 9_300, 0),
                (true, _) => Mock::Says(202, 0, 0),
                (false, _) => Mock::Says(200, 0, 0),
            }
        })?;
        println!("{elapsed:.2?}");
        assert!(
            posts.len() == 1
                && matches!(&got, Err(f) if f.code == "FORBIDDEN" && f.status == Some(403)),
            "{} attempts, the last at {:?}: {got:?}",
            posts.len(),
            posts.last().map(|(at, _)| *at)
        );
        assert!(elapsed < WAIT + MARGIN, "{elapsed:?}");
        Ok(())
    }

    #[test]
    fn s3_inputs_page_follows_page_ref_and_surfaces_index_rebuilding() -> R {
        use std::io::Write as _;
        use std::os::unix::net::UnixListener;
        use std::sync::{
            Arc, Mutex,
            atomic::{AtomicBool, Ordering},
        };
        let dir = tempfile::tempdir()?;
        let socket = dir.path().join("host.sock");
        let listener = UnixListener::bind(&socket)?;
        listener.set_nonblocking(true)?;
        let stop = Arc::new(AtomicBool::new(false));
        let seen_paths = Arc::new(Mutex::new(Vec::<String>::new()));
        let stop_srv = stop.clone();
        let paths_srv = seen_paths.clone();
        let served = std::thread::spawn(move || {
            let mut n = 0usize;
            while !stop_srv.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let _ = stream.set_nonblocking(false);
                        let mut reader = BufReader::new(stream.try_clone().expect("clone"));
                        let mut first = String::new();
                        let _ = reader.read_line(&mut first);
                        let target = first.split_whitespace().nth(1).unwrap_or("").to_owned();
                        paths_srv.lock().expect("lock").push(target);
                        loop {
                            let mut line = String::new();
                            if reader.read_line(&mut line).unwrap_or(0) == 0
                                || line == "\r\n"
                                || line == "\n"
                            {
                                break;
                            }
                        }
                        n += 1;
                        let (status, body) = match n {
                            1 => (
                                "200 OK",
                                json!({
                                    "items": [{
                                        "input_id": "in-1",
                                        "kind": "REPLY",
                                        "state": "APPLIED",
                                        "accept_seq": 2,
                                        "last_seq": 5,
                                        "role": "commander",
                                        "role_epoch": 1,
                                        "boundary": "turn",
                                        "attempt_id": "att-1",
                                        "rejection_reason": null,
                                        "rejection_source": null,
                                        "accept_source": {"event_seq": 2, "event_id": "e2", "kind": "input.accepted"},
                                        "state_source": {"event_seq": 5, "event_id": "e5", "kind": "input.applied"},
                                        "public_block_id": "in-1/public"
                                    }],
                                    "next_cursor": "cur-page-2",
                                    "watermark": 10
                                })
                                .to_string(),
                            ),
                            2 => (
                                "200 OK",
                                json!({
                                    "items": [],
                                    "next_cursor": null,
                                    "watermark": 10
                                })
                                .to_string(),
                            ),
                            _ => (
                                "503 Service Unavailable",
                                json!({
                                    "code": "DB_BUSY",
                                    "message": "index rebuilding",
                                    "retryable": true,
                                    "details": {"reason": "index_rebuilding"}
                                })
                                .to_string(),
                            ),
                        };
                        let _ = write!(
                            stream,
                            "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        );
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });
        let host = HostInfo {
            pid: 1,
            socket,
            token: "t".to_owned(),
        };
        let p1 = inputs_page(&host, "R-1", Some(10), 100, None)
            .map_err(|f| format!("{}: {}", f.code, f.message))?;
        assert_eq!(p1.watermark, 10);
        assert_eq!(p1.items.len(), 1);
        assert_eq!(p1.items[0].input_id, "in-1");
        assert_eq!(p1.next_cursor.as_deref(), Some("cur-page-2"));

        let p2 = inputs_page(&host, "R-1", Some(10), 100, p1.next_cursor.as_deref())
            .map_err(|f| format!("{}: {}", f.code, f.message))?;
        assert!(p2.items.is_empty());
        assert_eq!(p2.next_cursor, None);

        let err = inputs_page(&host, "R-1", Some(10), 100, None)
            .err()
            .ok_or("expected 503 index_rebuilding")?;
        assert_eq!(err.status, Some(503));
        assert_eq!(err.code, "DB_BUSY");
        assert_eq!(err.details["reason"], "index_rebuilding");

        stop.store(true, Ordering::SeqCst);
        served.join().map_err(|_| "server panicked")?;
        let paths = seen_paths.lock().expect("lock");
        assert_eq!(paths[0], "/v1/runs/R-1/inputs?limit=100&watermark=10");
        assert_eq!(
            paths[1],
            "/v1/runs/R-1/inputs?limit=100&watermark=10&cursor=cur-page-2"
        );
        Ok(())
    }

    #[test]
    fn s3_client_fresh_retries_sendinput_with_distinct_command_uuid() -> R {
        use std::io::Write as _;
        use std::os::unix::net::UnixListener;
        use std::sync::{
            Arc, Mutex,
            atomic::{AtomicBool, Ordering},
        };
        let dir = tempfile::tempdir()?;
        let socket = dir.path().join("host.sock");
        let listener = UnixListener::bind(&socket)?;
        listener.set_nonblocking(true)?;
        let stop = Arc::new(AtomicBool::new(false));
        let seen = Arc::new(Mutex::new(Vec::<Value>::new()));
        let stop_srv = stop.clone();
        let seen_srv = seen.clone();
        let served = std::thread::spawn(move || {
            let mut posts = 0usize;
            while !stop_srv.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let _ = stream.set_nonblocking(false);
                        let mut reader = BufReader::new(stream.try_clone().expect("clone"));
                        let mut first = String::new();
                        let _ = reader.read_line(&mut first);
                        let method = first.split_whitespace().next().unwrap_or("").to_owned();
                        let mut length = 0usize;
                        loop {
                            let mut line = String::new();
                            if reader.read_line(&mut line).unwrap_or(0) == 0
                                || line == "\r\n"
                                || line == "\n"
                            {
                                break;
                            }
                            if let Some(n) =
                                line.to_ascii_lowercase().strip_prefix("content-length:")
                            {
                                length = n.trim().parse().unwrap_or(0);
                            }
                        }
                        let mut req = vec![0; length];
                        if length > 0 {
                            let _ = reader.read_exact(&mut req);
                        }
                        let (status, body) = if method == "GET" {
                            (
                                "200 OK",
                                json!({"run_id": "R-1", "state": "RUNNING", "revision": 7})
                                    .to_string(),
                            )
                        } else {
                            posts += 1;
                            let parsed: Value = serde_json::from_slice(&req).unwrap_or(Value::Null);
                            seen_srv.lock().expect("lock").push(parsed.clone());
                            if posts == 1 {
                                (
                                    "409 Conflict",
                                    json!({
                                        "code": "STALE_REVISION",
                                        "message": "revision 0 is stale",
                                        "retryable": false,
                                        "current_revision": 7
                                    })
                                    .to_string(),
                                )
                            } else {
                                (
                                    "202 Accepted",
                                    json!({
                                        "command_id": parsed["command_id"],
                                        "run_id": "R-1",
                                        "revision": 8
                                    })
                                    .to_string(),
                                )
                            }
                        };
                        let _ = write!(
                            stream,
                            "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        );
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });
        let host = HostInfo {
            pid: 1,
            socket,
            token: "t".to_owned(),
        };
        let accepted = fresh(
            |cmd| submit(dir.path(), &host, cmd),
            || get_run(&host, "R-1"),
            "R-1",
            0,
            |rev| {
                json!({
                    "expected_revision": rev,
                    "kind": "SendInput",
                    "run_id": "R-1",
                    "payload": {"text": "retry me", "target_role": null, "input_kind": "REPLY"},
                })
            },
        )
        .map_err(|f| format!("{}: {}", f.code, f.message))?;
        stop.store(true, Ordering::SeqCst);
        served.join().map_err(|_| "server panicked")?;
        let sent = seen.lock().expect("lock");
        assert_eq!(
            sent.len(),
            2,
            "SendInput must retry once after 409: {sent:?}"
        );
        assert_eq!(sent[0]["expected_revision"], 0);
        assert_eq!(sent[1]["expected_revision"], 7);
        assert_ne!(
            sent[0]["command_id"], sent[1]["command_id"],
            "SendInput retry must generate a fresh command UUID"
        );
        assert_ne!(
            sent[0]["idempotency_key"], sent[1]["idempotency_key"],
            "SendInput retry must generate a fresh idempotency key"
        );
        assert_eq!(accepted["command_id"], sent[1]["command_id"]);
        Ok(())
    }

    /// FLAKE7R-101: a debug command-log line carries the sha256 of the exact bytes POSTed and
    /// whether the answer said it may be retried. The digest is the FIPS 180-2 vector for `abc`;
    /// the same command id over other bytes (a rebuilt body) has another digest.
    #[cfg(debug_assertions)]
    #[test]
    fn s5_command_log_entry_carries_retryable_and_the_body_digest() {
        let command = json!({"kind": "SendInput", "command_id": "c-1", "expected_revision": 4});
        let same = command_log_entry(&command, b"abc", Some(503), Some("DB_BUSY"), Some(true));
        assert_eq!(
            same,
            json!({"kind": "SendInput", "command_id": "c-1", "expected_revision": 4,
                "status": 503, "code": "DB_BUSY", "retryable": true,
                "body_sha256": "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"})
        );
        let accepted = command_log_entry(&command, b"abc", Some(202), None, None);
        assert_eq!(accepted["body_sha256"], same["body_sha256"]);
        assert_eq!(accepted["retryable"], Value::Null);
        let rebuilt = command_log_entry(&command, b"abd", None, None, None);
        assert_ne!(rebuilt["body_sha256"], same["body_sha256"]);
        assert_eq!(
            (rebuilt["status"].clone(), rebuilt["code"].clone()),
            (Value::Null, Value::Null)
        );
    }

    /// An Event page peer of the test's own: it writes down the request head it reads, answers with `frames` as one
    /// chunked JSON body, and keeps the stream open (silent) until the test ends.
    struct Replayer {
        _dir: tempfile::TempDir,
        socket: PathBuf,
        head: std::sync::Arc<std::sync::Mutex<String>>,
        stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
        thread: Option<std::thread::JoinHandle<()>>,
    }

    impl Replayer {
        fn start(frames: &[String]) -> R<Replayer> {
            let dir = tempfile::Builder::new()
                .prefix("s5a-fix2-replay-")
                .tempdir()?;
            let socket = dir.path().join("api.sock");
            let listener = std::os::unix::net::UnixListener::bind(&socket)?;
            listener.set_nonblocking(true)?;
            let head = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
            let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            let (head_in, stop_in) = (head.clone(), stop.clone());
            let frames = frames.to_vec();
            let thread = std::thread::spawn(move || {
                let mut held = Vec::new();
                while !stop_in.load(std::sync::atomic::Ordering::SeqCst) {
                    match listener.accept() {
                        Ok((mut stream, _)) => {
                            let _ = stream.set_nonblocking(false);
                            let mut buf = Vec::new();
                            let mut byte = [0u8; 1];
                            while !buf.ends_with(b"\r\n\r\n") {
                                match stream.read(&mut byte) {
                                    Ok(1) => buf.push(byte[0]),
                                    _ => break,
                                }
                            }
                            *head_in
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner) =
                                String::from_utf8_lossy(&buf).into_owned();
                            let line = String::from_utf8_lossy(&buf);
                            let h = line
                                .split("watermark=")
                                .nth(1)
                                .and_then(|s| s.split('&').next())
                                .and_then(|s| s.parse::<u64>().ok())
                                .unwrap_or(5);
                            let mut items = Vec::new();
                            let mut silent = frames.is_empty();
                            for frame in &frames {
                                if let Some(mark) = frame.strip_prefix(": upto ") {
                                    silent = mark.trim().parse::<u64>().is_ok_and(|n| n < h);
                                }
                                if let Some(data) =
                                    frame.lines().find_map(|line| line.strip_prefix("data: "))
                                    && let Ok(mut v) = serde_json::from_str::<Value>(data)
                                    && v["seq"] == h
                                {
                                    if line.starts_with("GET /v1/project/") {
                                        v["run_id"] = Value::Null;
                                    }
                                    items.push(v);
                                }
                            }
                            let _=stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nTransfer-Encoding: chunked\r\n\r\n");
                            if !silent {
                                let mut body =
                                    json!({"items":items,"watermark":h,"next_cursor":null})
                                        .to_string();
                                if frames.iter().map(String::len).sum::<usize>() > 256 * 1024 {
                                    body.push_str(&" ".repeat(256 * 1024));
                                }
                                let chunk = body.len().div_ceil(frames.len().max(1));
                                for part in body.as_bytes().chunks(chunk) {
                                    let _ = write!(stream, "{:x}\r\n", part.len());
                                    let _ = stream.write_all(part);
                                    let _ = stream.write_all(b"\r\n");
                                }
                                let _ = stream.write_all(b"0\r\n\r\n");
                            }
                            held.push(stream);
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                            std::thread::sleep(Duration::from_millis(5));
                        }
                        Err(_) => break,
                    }
                }
            });
            Ok(Replayer {
                _dir: dir,
                socket,
                head,
                stop,
                thread: Some(thread),
            })
        }

        fn host(&self) -> HostInfo {
            HostInfo {
                pid: std::process::id(),
                socket: self.socket.clone(),
                token: "t-replay".to_owned(),
            }
        }

        fn head(&self) -> String {
            self.head
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone()
        }
    }

    impl Drop for Replayer {
        fn drop(&mut self) {
            self.stop.store(true, std::sync::atomic::Ordering::SeqCst);
            if let Some(thread) = self.thread.take() {
                let _ = thread.join();
            }
        }
    }

    fn sse_event(seq: u64, text: &str) -> String {
        let event = json!({"seq": seq, "project_id": "p", "run_id": "R", "kind": "public.message",
            "payload": {"block_id": "b", "first_offset": 0, "text": text}});
        format!("id: {seq}\ndata: {event}\n\n")
    }

    #[test]
    fn s5a_fix2_mem3_an_event_reread_takes_seq_only_and_sends_no_debug_last_event_id() -> R {
        // DC-T05S5A-MEM MEM-3 (T7): a part read again is one events stream of its own Run after seq - 1 (the
        // project's scope for a run-less event), its own seq taken and the others skipped, and no debug
        // `Last-Event-ID` (the host would answer 409 when it disagrees with `after`).
        for (run, path) in [
            (
                Some("R"),
                "GET /v1/runs/R/events?limit=1&watermark=5&after_seq=4&before_seq=6 HTTP/1.1",
            ),
            (
                None,
                "GET /v1/project/events?limit=1&watermark=5&after_seq=4&before_seq=6 HTTP/1.1",
            ),
        ] {
            let stub = Replayer::start(&[sse_event(5, "five"), sse_event(6, "six")])?;
            let mut taken = Vec::new();
            let result = exact_events(
                &stub.host(),
                run,
                &[5],
                Instant::now() + Duration::from_secs(5),
                &mut |event: &Value| {
                    taken.push(
                        event["payload"]["text"]
                            .as_str()
                            .unwrap_or_default()
                            .to_owned(),
                    );
                    Ok(())
                },
            );
            assert_eq!(result, Ok(()), "{run:?}");
            assert_eq!(taken, ["five"], "{run:?}: only seq 5 is taken");
            let head = stub.head();
            assert!(head.starts_with(path), "{run:?}: {head}");
            assert!(
                !head.to_ascii_lowercase().contains("last-event-id"),
                "{run:?}: no Last-Event-ID: {head}"
            );
        }
        Ok(())
    }

    #[test]
    fn s5a_fix2_r108_a_reread_frame_above_the_replay_batch_is_refused() -> R {
        // S5AMEM-R-108 (c): one frame longer than the host's replay batch (1 MiB) is refused as UnexpectedResponse,
        // never buffered further, whether it comes as one chunk or as two chunks each within the bound.
        use crate::block_cache::ReaderErrorKind;
        let frame = sse_event(5, &"x".repeat((1 << 20) + 1024));
        let half = frame.len() / 2;
        for (case, frames) in [
            ("one chunk", vec![frame.clone()]),
            (
                "two chunks",
                vec![frame[..half].to_owned(), frame[half..].to_owned()],
            ),
        ] {
            let stub = Replayer::start(&frames)?;
            let mut taken = 0;
            let result = exact_events(
                &stub.host(),
                Some("R"),
                &[5],
                Instant::now() + Duration::from_secs(5),
                &mut |_: &Value| {
                    taken += 1;
                    Ok(())
                },
            );
            assert_eq!(
                result.map_err(|e| e.kind),
                Err(ReaderErrorKind::UnexpectedResponse),
                "{case}"
            );
            assert_eq!(taken, 0, "{case}: nothing taken");
        }
        Ok(())
    }

    #[test]
    fn s5a_fix2_mem3_a_reread_ends_by_upto_or_by_its_deadline() -> R {
        // S5AMEM-R-100 (T6b): a replay whose boundary `: upto H` has passed the needed seq without it fails NotFound;
        // an event past the needed seq fails NotFound; a boundary below the needed seq keeps reading, and a stream that
        // stays silent ends at the deadline as Timeout. None hangs.
        use crate::block_cache::ReaderErrorKind;
        let cases: [(&str, Vec<String>, ReaderErrorKind); 4] = [
            (
                "upto past the seq",
                vec![": upto 9\n\n".to_owned()],
                ReaderErrorKind::NotFound,
            ),
            (
                "an event past the seq",
                vec![sse_event(6, "six")],
                ReaderErrorKind::NotFound,
            ),
            (
                "upto below the seq, then silence",
                vec![": upto 3\n\n".to_owned()],
                ReaderErrorKind::Timeout,
            ),
            ("a silent stream", Vec::new(), ReaderErrorKind::Timeout),
        ];
        for (case, frames, want) in cases {
            let stub = Replayer::start(&frames)?;
            let started = Instant::now();
            let result = exact_events(
                &stub.host(),
                Some("R"),
                &[5],
                Instant::now() + Duration::from_millis(600),
                &mut |_: &Value| Ok(()),
            );
            assert_eq!(result.map_err(|e| e.kind), Err(want), "{case}");
            assert!(
                started.elapsed() < Duration::from_secs(5),
                "{case}: ended by its own rule, not a hang"
            );
        }
        Ok(())
    }

    /// Runs `replay` on a thread of its own and waits at most `budget` for it (DC-T05S5A-COPY MR-100b): a re-read that
    /// never ends fails its test in bounded time, not by the cell's timeout.
    fn within<T: Send + 'static>(
        budget: Duration,
        replay: impl FnOnce() -> T + Send + 'static,
    ) -> T {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(replay());
        });
        match rx.recv_timeout(budget) {
            Ok(answer) => answer,
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                panic!("the re-read did not end within {budget:?}")
            }
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                panic!("the re-read's thread ended without an answer")
            }
        }
    }

    #[test]
    fn s5a_fix3_r102_a_trickling_chunk_ends_at_the_deadline_as_timeout() -> R {
        // S5AF2-R-102 (Codex probe rv2_c03) and DC-T05S5A-COPY C6: the re-read's deadline bounds every socket read,
        // a chunk's body too. One event's chunk trickles in, 30 bytes every 80 ms (about 1.6 s); with a 300 ms
        // deadline the answer is Timeout within the deadline and one read quantum (the stream's 200 ms), never Ok.
        use crate::block_cache::ReaderErrorKind;
        let dir = tempfile::Builder::new().prefix("s5a-fix3-c6-").tempdir()?;
        let socket = dir.path().join("s.sock");
        let listener = std::os::unix::net::UnixListener::bind(&socket)?;
        let frame = sse_event(5, &"x".repeat(500));
        let server = std::thread::spawn(move || {
            let Ok((mut stream, _)) = listener.accept() else {
                return;
            };
            let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
            let mut buf = Vec::new();
            let mut byte = [0u8; 1];
            while !buf.ends_with(b"\r\n\r\n") {
                match stream.read(&mut byte) {
                    Ok(1) => buf.push(byte[0]),
                    _ => return,
                }
            }
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\n\r\n{:x}\r\n",
                frame.len()
            );
            if stream.write_all(head.as_bytes()).is_err() {
                return;
            }
            for slice in frame.as_bytes().chunks(30) {
                if stream.write_all(slice).is_err() {
                    return;
                }
                std::thread::sleep(Duration::from_millis(80));
            }
            let _ = stream.write_all(b"\r\n");
        });
        let host = HostInfo {
            pid: std::process::id(),
            socket,
            token: "t-replay".to_owned(),
        };
        let (result, elapsed) = within(Duration::from_secs(10), move || {
            let before = Instant::now();
            let result = exact_events(
                &host,
                None,
                &[5],
                before + Duration::from_millis(300),
                &mut |_: &Value| Ok(()),
            );
            (result.map_err(|e| e.kind), before.elapsed())
        });
        let _ = server.join();
        assert_eq!(
            result,
            Err(ReaderErrorKind::Timeout),
            "the deadline applies within a chunk ({elapsed:?})"
        );
        assert!(
            elapsed < Duration::from_millis(500),
            "within the deadline and one read quantum: {elapsed:?}"
        );
        Ok(())
    }

    #[test]
    fn s5a_fix4_r102_trickle_refusal_to_eof_answers_timeout() -> R {
        // Codex rv3_c04 / C6: a 503 with no length and no chunk framing trickles past the absolute deadline.
        // The watchdog is independent of the product deadline; even its removal fails in bounded time.
        use crate::block_cache::ReaderErrorKind;
        let dir = tempfile::Builder::new().prefix("t05s5af4-").tempdir()?;
        let socket = dir.path().join("s");
        let listener = std::os::unix::net::UnixListener::bind(&socket)?;
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept");
            stream
                .set_read_timeout(Some(Duration::from_secs(2)))
                .expect("read timeout");
            stream
                .set_write_timeout(Some(Duration::from_secs(2)))
                .expect("write timeout");
            let mut request = Vec::new();
            let mut byte = [0u8; 1];
            while !request.ends_with(b"\r\n\r\n") {
                if stream.read(&mut byte).ok() != Some(1) {
                    return;
                }
                request.push(byte[0]);
            }
            if stream
                .write_all(b"HTTP/1.1 503 Busy\r\nConnection: close\r\n\r\n")
                .is_err()
            {
                return;
            }
            for _ in 0..80 {
                std::thread::sleep(Duration::from_millis(25));
                if stream.write_all(b"x").is_err() {
                    return;
                }
            }
        });
        let host = HostInfo {
            pid: std::process::id(),
            socket,
            token: "scripted-fixture".to_owned(),
        };
        let (result, elapsed, delivered) = within(Duration::from_secs(5), move || {
            let before = Instant::now();
            let mut delivered = 0;
            let answer = exact_events(
                &host,
                None,
                &[5],
                before + Duration::from_millis(300),
                &mut |_| {
                    delivered += 1;
                    Ok(())
                },
            );
            (answer.map_err(|e| e.kind), before.elapsed(), delivered)
        });
        server.join().expect("server joined");
        assert_eq!(
            result,
            Err(ReaderErrorKind::Timeout),
            "EOF-delimited refusal must propagate its read timeout ({elapsed:?})"
        );
        assert!(
            elapsed < Duration::from_millis(550),
            "deadline plus one read quantum: {elapsed:?}"
        );
        assert_eq!(delivered, 0);
        Ok(())
    }

    #[test]
    fn s5a_fix3_mr100b_a_silent_reread_ends_by_its_deadline_within_a_watchdog() -> R {
        // MR-100b (DC-T05S5A-COPY test 7): a stream that stays silent ends at the re-read's deadline as Timeout; the
        // watchdog makes a re-read without its deadline fail this test in 10 s instead of hanging its cell.
        use crate::block_cache::ReaderErrorKind;
        let stub = Replayer::start(&[])?;
        let host = stub.host();
        let (result, elapsed) = within(Duration::from_secs(10), move || {
            let before = Instant::now();
            let result = exact_events(
                &host,
                Some("R"),
                &[5],
                before + Duration::from_millis(300),
                &mut |_: &Value| Ok(()),
            );
            (result.map_err(|e| e.kind), before.elapsed())
        });
        assert_eq!(result, Err(ReaderErrorKind::Timeout), "{elapsed:?}");
        assert!(elapsed < Duration::from_secs(2), "{elapsed:?}");
        drop(stub);
        Ok(())
    }

    #[test]
    fn s5a_fix3_m06_a_reread_takes_every_needed_seq_and_sends_its_token() -> R {
        // Codex M06 (the replay ends at the first needed event), killed until now only by probe rv2_c01: the re-read of
        // seqs 5 and 7 takes both (6 is skipped) and carries the host's token.
        let stub = Replayer::start(&[
            sse_event(5, "five"),
            sse_event(6, "skip"),
            sse_event(7, "seven"),
        ])?;
        let mut taken = Vec::new();
        let result = exact_events(
            &stub.host(),
            Some("R"),
            &[5, 7],
            Instant::now() + Duration::from_secs(5),
            &mut |event: &Value| {
                taken.push(event["seq"].as_u64().unwrap_or_default());
                Ok(())
            },
        );
        assert_eq!(result, Ok(()));
        assert_eq!(taken, [5, 7], "both needed seqs are taken");
        assert!(
            stub.head().contains("X-HoH-Token: t-replay\r\n"),
            "the token is sent"
        );
        Ok(())
    }
}
