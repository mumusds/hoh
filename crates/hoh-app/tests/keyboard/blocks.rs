//! M4-T07 S5b: what the client's block actions show and export, read back from a real terminal. [`Reader`] is this
//! tree's [`Client`] in a tall PTY: it walks the list of the current view, reads a block's fullscreen body row by row,
//! and copies it to `.hoh/exports`. [`Refusing`] stands between that client and the host's socket and makes a request
//! of the client's as large as a refused one. The tests are in m4t07_s5h.rs (integration only).

use super::evidence::{self, assert, assert_eq};
use super::*;
use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::os::unix::net::{UnixListener, UnixStream};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

const TALL: u16 = 400;
const WIDE: u16 = 240;
/// A block's read goes through the host's artifact routes on threads of the client.
const LOAD: Duration = Duration::from_secs(60);
const DOWN: &[u8] = b"\x1b[B";
const UP: &[u8] = b"\x1b[A";
const HOME: &[u8] = b"\x1b[H";
const PAGE_DOWN: &[u8] = b"\x1b[6~";

/// `bytes` bytes of numbered lines, each short enough for one row of the pane; the last ends in a wide character.
pub(crate) fn numbered(bytes: usize) -> String {
    let mut text = String::with_capacity(bytes);
    for n in 0.. {
        let line = format!("L{n:06} {}\n", "0123456789".repeat(22));
        // Room for the last line: its number, a blank, filler and 乙.
        if text.len() + line.len() + 16 > bytes {
            let fixed = 8 + "乙".len();
            let fill = bytes - text.len() - fixed;
            text.push_str(&format!("L{n:06} {}乙", "z".repeat(fill)));
            break;
        }
        text.push_str(&line);
    }
    assert_eq!(text.len(), bytes);
    text
}

/// The number of a body row of [`numbered`]: its first word.
fn number(row: &str) -> Option<usize> {
    row.strip_prefix('L')?.get(..6)?.parse().ok()
}

/// The rows between the header `head` and the end of the block's body, without the two-cell indent: the body ends at
/// a blank row, at the copy's receipt or at the input line. Each is a numbered row, and none stands after the end.
fn body_rows(rows: &[String], head: &str) -> R<Vec<String>> {
    let from = rows
        .iter()
        .position(|r| r.starts_with(head))
        .ok_or("no fullscreen header")?
        + 1;
    let body: Vec<String> = rows[from..]
        .iter()
        .map_while(|r| r.strip_prefix("  "))
        .take_while(|r| !r.starts_with("copied to file "))
        .map(str::to_owned)
        .collect();
    let numbered = |row: &str| number(row).is_some();
    if let Some(row) = body.iter().find(|r| !numbered(r)) {
        return Err(format!("a row of the body without its number: {row:?}").into());
    }
    let after = &rows[from + body.len()..];
    let ends =
        |r: &String| r.is_empty() || r.starts_with("  copied to file ") || r.starts_with("> ");
    if let Some(row) = after
        .iter()
        .enumerate()
        .find(|(n, r)| (*n == 0 && !ends(r)) || numbered(r.trim_start()))
    {
        return Err(format!("a row of the body after its end: {row:?}").into());
    }
    Ok(body)
}

/// The text of the pages of a body of `lines` numbered lines, as PageDown showed them, and of the page it showed after the
/// text's end: every line once, each in its place. PageDown starts at the row after the page's last one, so no page
/// repeats a row of the page before it; only at the text's end it stays, on the last row (T07S5B-R-200).
pub(crate) fn read_through(pages: &[Vec<String>], after: &[String], lines: usize) -> R<String> {
    let shown = pages.concat();
    let out_of_place = shown
        .iter()
        .enumerate()
        .find(|(n, row)| number(row) != Some(*n));
    if let Some((n, row)) = out_of_place {
        return Err(format!("row {n} is out of its place: {:?}", &row[..7]).into());
    }
    if shown.len() != lines {
        return Err(format!("{} rows of {lines} lines", shown.len()).into());
    }
    if after != &shown[lines - 1..] {
        return Err(format!("{} rows after the text's end", after.len()).into());
    }
    Ok(shown.join("\n"))
}

pub(crate) struct Reader {
    client: Client,
    project: PathBuf,
    screen: vt100::Parser,
    fed: usize,
}

impl Reader {
    pub(crate) fn open(world: &World, run: &str, label: &str) -> R<Self> {
        transport::clear_active();
        Ok(Self {
            client: Client::open_in(world, run, label, None, TALL, WIDE, &[])?,
            project: world.project(),
            screen: vt100::Parser::new(
                TALL.try_into().map_err(|_| "rows")?,
                WIDE.try_into().map_err(|_| "columns")?,
                0,
            ),
            fed: 0,
        })
    }

    /// The rows of the terminal now, trailing blanks cut.
    pub(crate) fn rows(&mut self) -> Vec<String> {
        let out = self.client.pty.output();
        self.screen.process(&out[self.fed..]);
        self.fed = out.len();
        self.screen
            .screen()
            .contents()
            .split('\n')
            .map(|row| row.trim_end().to_owned())
            .collect()
    }

    pub(crate) fn until(
        &mut self,
        what: &str,
        holds: impl Fn(&[String]) -> bool,
    ) -> R<Vec<String>> {
        let end = Instant::now() + LOAD;
        loop {
            let rows = self.rows();
            if holds(&rows) {
                self.saw(&rows);
                return Ok(rows);
            }
            if Instant::now() > end {
                let shown: Vec<String> = rows
                    .iter()
                    .filter(|r| !r.is_empty())
                    .take(60)
                    .map(|r| r.chars().take(160).collect())
                    .collect();
                return Err(format!("{what}: not on the screen:\n{}", shown.join("\n")).into());
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// The screen a clause was judged on, into the open case.
    fn saw(&self, rows: &[String]) {
        let (row, col) = self.screen.screen().cursor_position();
        let at = json!({"cursor": [row, col], "pty_bytes": self.fed});
        evidence::screen(&self.client.label, rows.join("\n").trim_end(), at);
    }

    pub(crate) fn key(&mut self, bytes: &[u8]) -> R {
        self.client.send(bytes)
    }

    fn record(&self) -> R<Value> {
        Ok(serde_json::from_slice(&std::fs::read(&self.client.draft)?)?)
    }

    fn at(&self) -> R<String> {
        Ok(self.record()?["block"]
            .as_str()
            .ok_or("the record names no block")?
            .to_owned())
    }

    pub(crate) fn draft(&self) -> R<String> {
        self.client.draft()
    }

    /// Tab until the list has the focus.
    pub(crate) fn list(&mut self) -> R {
        for _ in 0..4 {
            if self.rows().iter().any(|r| r.contains("焦点 list")) {
                return Ok(());
            }
            self.key(b"\t")?;
        }
        Err(format!("the list has no focus:\n{}", self.rows().join("\n")).into())
    }

    /// The role's Focus, then the list focus.
    pub(crate) fn focus(&mut self, role: &str) -> R {
        pty::focus_role(&mut self.client.pty, TALL, WIDE, role)?;
        self.client.fence()?;
        self.list()
    }

    /// Every block id of the view in its order: Up to the first, then Down until the selection stays.
    pub(crate) fn blocks(&mut self) -> R<Vec<String>> {
        let mut ids: Vec<String> = Vec::new();
        for key in [UP, DOWN] {
            // The walk down starts on the first block, where the walk up ended.
            ids.drain(..ids.len().saturating_sub(1));
            loop {
                self.key(key)?;
                let id = self.at()?;
                if id.is_empty() || ids.last() == Some(&id) {
                    break;
                }
                ids.push(id);
                assert!(ids.len() < 500, "the walk does not end: {ids:?}");
            }
        }
        Ok(ids)
    }

    fn select(&mut self, id: &str) -> R {
        for key in [UP, DOWN] {
            for _ in 0..500 {
                let now = self.at()?;
                if now == id {
                    return Ok(());
                }
                self.key(key)?;
                if self.at()? == now && !now.is_empty() {
                    break;
                }
            }
        }
        Err(format!("block {id} is not in the list:\n{}", self.rows().join("\n")).into())
    }

    /// Block `id` in fullscreen, its body loaded and at its start: its body's rows (without the two-cell indent).
    fn fullscreen(&mut self, id: &str) -> R<Vec<String>> {
        self.select(id)?;
        self.key(b"\r")?;
        let head = format!("展开 message {id}");
        self.until("the expanded block", |rows| {
            rows.iter().any(|r| r.contains(&head)) && rows.iter().any(|r| r.starts_with("  L"))
        })?;
        self.key(b"f")?;
        self.key(HOME)?;
        self.page(id)
    }

    /// The body rows of the fullscreen page of block `id`, in the order of the screen, repeats included. The frame is
    /// whole: it is read behind a frame barrier.
    fn page(&mut self, id: &str) -> R<Vec<String>> {
        let head = format!("全屏 message {id} ");
        self.until("the fullscreen block", |rows| {
            rows.iter().any(|r| r.starts_with(&head)) && rows.iter().any(|r| r.starts_with("  L"))
        })?;
        self.client.fence()?;
        let rows = self.rows();
        self.saw(&rows);
        body_rows(&rows, &head)
    }

    fn fold(&mut self) -> R {
        for left in [1, 0] {
            self.client.escaped()?;
            let layers = self.record()?["block_layers"]
                .as_array()
                .map_or(0, Vec::len);
            assert_eq!(layers, left, "Esc leaves one layer");
        }
        Ok(())
    }

    /// The text of block `id` as fullscreen shows it, page by page in the order of the screen: `lines` numbered lines
    /// ([`read_through`]).
    pub(crate) fn text(&mut self, id: &str, lines: usize) -> R<String> {
        let mut pages = vec![self.fullscreen(id)?];
        while pages.iter().map(Vec::len).sum::<usize>() < lines {
            self.key(PAGE_DOWN)?;
            pages.push(self.page(id)?);
        }
        self.key(PAGE_DOWN)?;
        let after = self.page(id)?;
        self.fold()?;
        read_through(&pages, &after, lines)
    }

    /// The rows of block `id` when its whole body is one fullscreen page: in order, repeats included.
    pub(crate) fn one_page(&mut self, id: &str) -> R<Vec<String>> {
        let rows = self.fullscreen(id)?;
        self.fold()?;
        Ok(rows)
    }

    /// `y` on block `id`: the file the receipt names, read back.
    pub(crate) fn export(&mut self, id: &str, sha256: &str) -> R<Vec<u8>> {
        self.select(id)?;
        self.key(b"\r")?;
        self.key(b"y")?;
        let want = format!("sha256 {sha256}");
        self.until("the copy's receipt", |rows| {
            rows.iter().any(|r| r.contains("copied to file"))
                && rows.iter().any(|r| r.contains(&want))
        })?;
        let bytes = std::fs::read(self.project.join(format!(".hoh/exports/{sha256}.txt")))?;
        self.client.escaped()?;
        Ok(bytes)
    }

    /// Ctrl+C on an empty draft, then "暂停": the client's own PauseRun.
    pub(crate) fn pause(&mut self) -> R {
        self.key(b"\x03")?;
        self.until("the choices", |rows| {
            rows.iter().any(|r| r.contains("暂停"))
        })?;
        self.key(DOWN)?;
        self.key(b"\r")
    }

    pub(crate) fn close(mut self) -> R {
        self.client.close()
    }
}

/// One command the client posted while [`Refusing`] stood there: its kind, the bytes of the body the host got, and the
/// host's own status and answer.
#[derive(Debug, Clone)]
pub(crate) struct Refused {
    pub(crate) kind: String,
    pub(crate) bytes: usize,
    pub(crate) status: u16,
    pub(crate) answer: Value,
}

/// The host's socket taken over, as the release measurement's counting proxy does: every connection is passed to the
/// host, and while `armed` the body of a `POST /v1/commands` first gets JSON blanks before its last brace, up to one
/// byte over the 8 MiB route limit for a SendInput and 3 MiB for any other command. The host refuses it itself, and
/// the client reads that answer. No part of the product knows of it.
pub(crate) struct Refusing {
    socket: PathBuf,
    real: PathBuf,
    armed: Arc<AtomicBool>,
    /// The answer waits here until opened, so a test can type a draft before the client reads it.
    held: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    seen: Arc<Mutex<Vec<Refused>>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Refusing {
    pub(crate) fn new(world: &World) -> R<Self> {
        let socket = world.project().join(".hoh/host.sock");
        let real = world.project().join(".hoh/real.sock");
        std::fs::rename(&socket, &real)?;
        let listener = UnixListener::bind(&socket)?;
        listener.set_nonblocking(true)?;
        let (armed, held, stop, seen) = (
            Arc::new(AtomicBool::new(true)),
            Arc::new(AtomicBool::new(false)),
            Arc::new(AtomicBool::new(false)),
            Arc::new(Mutex::new(Vec::new())),
        );
        let state = (
            real.clone(),
            armed.clone(),
            held.clone(),
            stop.clone(),
            seen.clone(),
        );
        let thread = std::thread::spawn(move || {
            let (real, armed, held, stop, seen) = state;
            let mut relays = Vec::new();
            while !stop.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((client, _)) => {
                        let (real, armed) = (real.clone(), armed.clone());
                        let (held, stop, seen) = (held.clone(), stop.clone(), seen.clone());
                        relays.push(std::thread::spawn(move || {
                            // An error ends this connection, as a host that closed it would.
                            let _ = relay(client, &real, &armed, &held, &stop, &seen);
                        }));
                    }
                    Err(_) => std::thread::sleep(Duration::from_millis(5)),
                }
            }
            for relay in relays {
                let _ = relay.join();
            }
        });
        Ok(Self {
            socket,
            real,
            armed,
            held,
            stop,
            seen,
            thread: Some(thread),
        })
    }

    pub(crate) fn arm(&self, armed: bool) {
        self.armed.store(armed, Ordering::SeqCst);
    }

    pub(crate) fn hold(&self, held: bool) {
        self.held.store(held, Ordering::SeqCst);
    }

    /// The `count`th command's facts, once the host answered it.
    pub(crate) fn wait(&self, count: usize) -> R<Refused> {
        let end = Instant::now() + LOAD;
        loop {
            let seen = self.seen.lock().unwrap_or_else(|p| p.into_inner()).clone();
            if seen.len() >= count {
                assert_eq!(seen.len(), count, "commands posted: {seen:?}");
                return Ok(seen[count - 1].clone());
            }
            if Instant::now() > end {
                return Err(format!("{} of {count} commands posted: {seen:?}", seen.len()).into());
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

impl Drop for Refusing {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        let _ = std::fs::remove_file(&self.socket);
        let _ = std::fs::rename(&self.real, &self.socket);
    }
}

fn relay(
    client: UnixStream,
    real: &std::path::Path,
    armed: &AtomicBool,
    held: &AtomicBool,
    stop: &AtomicBool,
    seen: &Mutex<Vec<Refused>>,
) -> std::io::Result<()> {
    client.set_nonblocking(false)?;
    let mut reader = BufReader::new(client.try_clone()?);
    let (mut head, mut length) = (Vec::new(), 0usize);
    loop {
        let mut line = Vec::new();
        if reader.read_until(b'\n', &mut line)? == 0 {
            return Ok(());
        }
        let text = String::from_utf8_lossy(&line).to_ascii_lowercase();
        if line == b"\r\n" {
            break;
        }
        if let Some(value) = text.strip_prefix("content-length:") {
            length = value.trim().parse().map_err(std::io::Error::other)?;
        } else {
            head.extend_from_slice(&line);
        }
    }
    let mut body = vec![0; length];
    reader.read_exact(&mut body)?;
    let command = head.starts_with(b"POST /v1/commands ");
    let kind = serde_json::from_slice::<Value>(&body)
        .ok()
        .and_then(|v| v["kind"].as_str().map(str::to_owned))
        .unwrap_or_default();
    if command && armed.load(Ordering::SeqCst) {
        let size = if kind == "SendInput" {
            (8 << 20) + 1
        } else {
            3 << 20
        };
        assert_eq!(body.pop(), Some(b'}'), "a JSON object");
        body.resize(size - 1, b' ');
        body.push(b'}');
    }
    let mut host = UnixStream::connect(real)?;
    let mut request = head;
    if !body.is_empty() {
        request.extend_from_slice(format!("Content-Length: {}\r\n", body.len()).as_bytes());
    }
    request.extend_from_slice(b"\r\n");
    request.extend_from_slice(&body);
    if command {
        // The host may answer and close before it read the whole body: its answer is what counts.
        let _ = host.write_all(&request);
        let mut answer = Vec::new();
        let _ = host.read_to_end(&mut answer);
        let text = String::from_utf8_lossy(&answer);
        seen.lock()
            .unwrap_or_else(|p| p.into_inner())
            .push(Refused {
                kind,
                bytes: body.len(),
                status: text
                    .split(' ')
                    .nth(1)
                    .and_then(|s| s.parse().ok())
                    .unwrap_or(0),
                answer: text
                    .split_once("\r\n\r\n")
                    .and_then(|(_, b)| serde_json::from_str(b).ok())
                    .unwrap_or(Value::Null),
            });
        while held.load(Ordering::SeqCst) && !stop.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(5));
        }
        return (&client).write_all(&answer);
    }
    host.write_all(&request)?;
    host.set_read_timeout(Some(Duration::from_millis(100)))?;
    let mut buffer = vec![0; 64 << 10];
    while !stop.load(Ordering::SeqCst) {
        match host.read(&mut buffer) {
            Ok(0) => return Ok(()),
            Ok(n) => (&client).write_all(&buffer[..n])?,
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock
                        | std::io::ErrorKind::TimedOut
                        | std::io::ErrorKind::Interrupted
                ) => {}
            Err(e) => return Err(e),
        }
    }
    Ok(())
}
