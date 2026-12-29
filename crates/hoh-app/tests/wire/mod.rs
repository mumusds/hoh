//! What `hoh` really asks its host, for the clauses of AC-010-01, AC-010-02, AC-010-03 and AC-011-01 about requests: a
//! recorder at the host's socket path. Every request is written down as it is read (a refused POST as much as an
//! accepted one, which the store's rows cannot show) and its answer as the host gave it; the bytes are passed on
//! unchanged. It holds, adds and answers nothing of its own. The tests' own requests go to the host's port, not here.

use crate::pty::R;
use std::io::{Read as _, Write as _};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// One request of `hoh`, and the host's answer once it came.
#[derive(Debug, Clone)]
pub struct Exchange {
    pub method: String,
    pub path: String,
    pub body: Vec<u8>,
    /// The last look that found the request not yet whole: no connection waiting at the socket, or no more bytes on the
    /// connection. Bytes of it were sent after that, however long the recorder was held up since.
    #[cfg_attr(not(debug_assertions), expect(dead_code))]
    pub after: Instant,
    /// When the request had been read whole.
    pub asked: Instant,
    /// When the answer's head had been read, and its status.
    pub answered: Option<(Instant, u16)>,
    /// The answer's head as it was sent.
    pub head: Vec<u8>,
    /// The answer's body, once it ended; of an event stream only the head is kept.
    pub answer: Vec<u8>,
    /// How much the watched terminal ([`Wire::watch`]) had been written just before the answer was passed on: what was
    /// drawn before that cannot show it.
    pub drawn: Option<usize>,
}

impl Exchange {
    pub fn status(&self) -> Option<u16> {
        self.answered.map(|(_, status)| status)
    }

    pub fn is(&self, method: &str, path: &str) -> bool {
        self.method == method && self.path == path
    }

    /// The request's body as JSON (null when it is none).
    pub fn asks(&self) -> serde_json::Value {
        serde_json::from_slice(&self.body).unwrap_or_default()
    }

    /// The answer's body as JSON (null when it is none, or did not end yet).
    pub fn says(&self) -> serde_json::Value {
        serde_json::from_slice(&self.answer).unwrap_or_default()
    }
}

type Log = Arc<Mutex<Vec<Exchange>>>;
type Watched = Arc<Mutex<Option<Arc<AtomicUsize>>>>;

fn lock<T>(of: &Mutex<T>) -> MutexGuard<'_, T> {
    of.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The recorder: the host's socket moved aside, a listener of the test's in its place until this is dropped.
pub struct Wire {
    log: Log,
    watched: Watched,
    open: Arc<Mutex<Vec<UnixStream>>>,
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Wire {
    /// In front of the running host of `project`; `hoh` is started after this.
    pub fn front(project: &Path) -> R<Wire> {
        let socket = project.join(".hoh/host.sock");
        // No longer than the name it replaces: a socket's path has 107 bytes.
        let upstream = project.join(".hoh/wire.sock");
        std::fs::rename(&socket, &upstream)?;
        let listener = UnixListener::bind(&socket)?;
        listener.set_nonblocking(true)?;
        let (log, open, stop) = (
            Log::default(),
            Arc::new(Mutex::new(Vec::new())),
            Arc::new(AtomicBool::new(false)),
        );
        let watched = Watched::default();
        let (log_in, open_in, stop_in) = (log.clone(), open.clone(), stop.clone());
        let watched_in = watched.clone();
        let mut after = Instant::now();
        let thread = std::thread::spawn(move || {
            while !stop_in.load(Ordering::SeqCst) {
                let looked = Instant::now();
                match listener.accept() {
                    Ok((client, _)) => {
                        let (log, open, upstream) =
                            (log_in.clone(), open_in.clone(), upstream.clone());
                        let watched = watched_in.clone();
                        std::thread::spawn(move || {
                            let _ = relay((client, after), &upstream, &log, &open, &watched);
                        });
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        after = looked;
                        std::thread::sleep(Duration::from_millis(2));
                    }
                    Err(_) => break,
                }
            }
        });
        Ok(Wire {
            log,
            watched,
            open,
            stop,
            thread: Some(thread),
        })
    }

    /// The terminal (its [`crate::pty::Pty::len_probe`]) whose output [`Exchange::drawn`] counts from now on.
    pub fn watch(&self, output: Arc<AtomicUsize>) {
        *lock(&self.watched) = Some(output);
    }

    /// Every request so far, in the order they were read.
    pub fn log(&self) -> Vec<Exchange> {
        lock(&self.log).clone()
    }

    /// Every request so far that is not a GET: `METHOD path`, a refused one included.
    pub fn writes(&self) -> Vec<String> {
        lock(&self.log)
            .iter()
            .filter(|seen| seen.method != "GET")
            .map(|seen| format!("{} {}", seen.method, seen.path))
            .collect()
    }

    /// Every submission of a command of `kind` so far.
    pub fn commands(&self, kind: &str) -> Vec<Exchange> {
        self.log()
            .into_iter()
            .filter(|seen| seen.is("POST", "/v1/commands") && seen.asks()["kind"] == kind)
            .collect()
    }

    /// Waits for `done`, at most `timeout`.
    #[cfg(debug_assertions)]
    pub fn until(
        &self,
        what: &str,
        timeout: Duration,
        done: impl Fn(&[Exchange]) -> bool,
    ) -> R<Vec<Exchange>> {
        let end = Instant::now() + timeout;
        loop {
            let log = self.log();
            if done(&log) {
                return Ok(log);
            }
            if Instant::now() > end {
                let seen: Vec<String> = log
                    .iter()
                    .map(|e| format!("{} {} {:?}", e.method, e.path, e.status()))
                    .collect();
                return Err(format!("{what}: hoh asked {seen:#?}").into());
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

impl Drop for Wire {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        for stream in lock(&self.open).drain(..) {
            let _ = stream.shutdown(std::net::Shutdown::Both);
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// `at` in microseconds of the machine's monotonic clock, which the client's own record of its times uses too
/// (`HOH_DEBUG_TUI_TIMES`). The clock is read after the instant, so no time is ever given too early; the two reads are
/// taken again until no pause of this thread lay between them.
#[cfg(debug_assertions)]
pub fn monotonic(at: Instant) -> u64 {
    loop {
        let instant = Instant::now();
        let now = rustix::time::clock_gettime(rustix::time::ClockId::Monotonic);
        if instant.elapsed() < Duration::from_millis(1) {
            let clock = Duration::new(now.tv_sec as u64, now.tv_nsec as u32);
            return clock
                .saturating_sub(instant.saturating_duration_since(at))
                .as_micros() as u64;
        }
    }
}

/// `hoh`'s end of a connection, read without blocking; `after` as [`Exchange::after`].
struct Client {
    stream: UnixStream,
    after: Instant,
}

impl std::io::Read for Client {
    fn read(&mut self, into: &mut [u8]) -> std::io::Result<usize> {
        loop {
            let looked = Instant::now();
            match self.stream.read(into) {
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    self.after = looked;
                    std::thread::sleep(Duration::from_millis(1));
                }
                read => return read,
            }
        }
    }
}

/// The head up to its empty line; `None` when the other side closed before it.
fn head(stream: &mut impl std::io::Read) -> std::io::Result<Option<Vec<u8>>> {
    let mut head = Vec::new();
    let mut byte = [0u8; 1];
    while !head.ends_with(b"\r\n\r\n") {
        if stream.read(&mut byte)? == 0 {
            return Ok(None);
        }
        head.push(byte[0]);
    }
    Ok(Some(head))
}

fn header<'a>(head: &'a str, name: &str) -> Option<&'a str> {
    head.split("\r\n").skip(1).find_map(|line| {
        let (key, value) = line.split_once(':')?;
        key.eq_ignore_ascii_case(name).then(|| value.trim())
    })
}

/// The data of a chunked body.
fn dechunked(mut raw: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    while let Some(at) = raw.windows(2).position(|w| w == b"\r\n") {
        let size = std::str::from_utf8(&raw[..at])
            .ok()
            .and_then(|line| usize::from_str_radix(line.split(';').next()?.trim(), 16).ok())
            .unwrap_or(0);
        let Some(data) = raw.get(at + 2..at + 2 + size).filter(|d| !d.is_empty()) else {
            break;
        };
        out.extend_from_slice(data);
        raw = raw.get(at + 4 + size..).unwrap_or_default();
    }
    out
}

/// One connection of `hoh`, which has one request (`Connection: close`).
fn relay(
    (client, after): (UnixStream, Instant),
    upstream: &Path,
    log: &Log,
    open: &Mutex<Vec<UnixStream>>,
    watched: &Watched,
) -> std::io::Result<()> {
    client.set_nonblocking(true)?;
    let mut client = Client {
        stream: client,
        after,
    };
    let Some(asked) = head(&mut client)? else {
        return Ok(());
    };
    let text = String::from_utf8_lossy(&asked).into_owned();
    let mut words = text.split(' ');
    let (method, path) = (
        words.next().unwrap_or_default().to_owned(),
        words.next().unwrap_or_default().to_owned(),
    );
    let length = header(&text, "content-length").map_or(0, |v| v.parse().unwrap_or(0));
    let mut body = vec![0u8; length];
    client.read_exact(&mut body)?;
    let Client {
        stream: mut client,
        after,
    } = client;
    client.set_nonblocking(false)?;
    let stream = path.starts_with("/v1/events");
    let at = {
        let mut log = lock(log);
        log.push(Exchange {
            method,
            path,
            body: body.clone(),
            after,
            asked: Instant::now(),
            answered: None,
            head: Vec::new(),
            answer: Vec::new(),
            drawn: None,
        });
        log.len() - 1
    };
    let mut host = UnixStream::connect(upstream)?;
    if stream {
        // Only a stream outlives its request: the drop ends it.
        let mut open = lock(open);
        open.push(client.try_clone()?);
        open.push(host.try_clone()?);
    }
    host.write_all(&asked)?;
    host.write_all(&body)?;
    let Some(answered) = head(&mut host)? else {
        return Ok(());
    };
    let text = String::from_utf8_lossy(&answered).into_owned();
    let status = text
        .split(' ')
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    {
        let mut log = lock(log);
        log[at].answered = Some((Instant::now(), status));
        log[at].head = answered.clone();
    }
    if stream {
        client.write_all(&answered)?;
        std::io::copy(&mut host, &mut client)?;
        return Ok(());
    }
    let mut raw = Vec::new();
    host.read_to_end(&mut raw)?;
    let chunked =
        header(&text, "transfer-encoding").is_some_and(|v| v.eq_ignore_ascii_case("chunked"));
    // Written down before `hoh` can act on it.
    {
        let mut log = lock(log);
        log[at].answer = if chunked {
            dechunked(&raw)
        } else {
            raw.clone()
        };
        log[at].drawn = lock(watched)
            .as_ref()
            .map(|output| output.load(Ordering::SeqCst));
    }
    client.write_all(&answered)?;
    client.write_all(&raw)
}
