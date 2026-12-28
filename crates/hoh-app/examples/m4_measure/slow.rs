//! `m4_measure slow --dir D --project P --run RUN --host-pid N --host-start T --exec E --count K --rate R`: the measuring
//! client of the slow-client pair (M4-T10 S3-A R6; plan section 5; AC-064-01's nonblocking clause).
//!
//! Two independent unfiltered TCP subscriptions of the host's events after A (RUN's watermark), `fast` and `slow`. Ten
//! seconds after the first complete marker on the fast one the slow one stops all reading for thirty, on the absolute clock.
//! Every read of a stream is a row of `<name>.jsonl`, failures included, and its bytes are `<name>.bin`; meanwhile the
//! kernel's own evidence of the pressure is sampled (`pressure.jsonl`: both ends' /proc/net/tcp rows, the descriptors of
//! both processes that hold them, FIONREAD). After the load H and E are read from the host, both streams read on to E, and a
//! fresh third one, `reference`, replays after A to its own replay mark. Then reference, fast and slow are closed in this
//! order, each with the one host.log `sse.stream_ended` line that came of it (`result.json`). The last row of each `.jsonl`
//! says how much there is of it; what could not be written, or a reader that did not end, is result.json's `error`.
//!
//! It decides nothing: scripts/product/m4measure/slow_judge.py recomputes every number from these files.

use super::{Args, Host, R, SECOND, Shared, api, claim, clock, ended_count, identity, parts};
use super::{tail_host_log, wait_file, wait_until, write_json};
use serde_json::{Map, Value, json};
use std::fs::{File, read_link, read_to_string};
use std::io::{BufWriter, Read as _, Write};
use std::net::{Ipv4Addr, Shutdown, SocketAddrV4, TcpStream};
use std::os::fd::AsRawFd as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// What the slow connection asks for before it is made (the kernel holds twice as much).
const RCVBUF: usize = 32768;
const PAUSE_AFTER: i64 = 10 * SECOND;
const PAUSE: i64 = 30 * SECOND;
const SAMPLE_EVERY: i64 = SECOND / 5;
/// A read gives up after this, so that no read is under way when the pause begins.
const READ_TIMEOUT: Duration = Duration::from_millis(100);

/// The connected row of /proc/net/tcp with exactly these two ends, seen from `local`.
fn tcp_row(table: &str, local: SocketAddrV4, remote: SocketAddrV4) -> Option<&str> {
    let end = |a: SocketAddrV4| {
        let ip = u32::from_ne_bytes(a.ip().octets());
        format!("{ip:08X}:{:04X}", a.port())
    };
    let (local, remote) = (end(local), end(remote));
    table.lines().map(str::trim).find(|row| {
        let mut fields = row.split_whitespace().skip(1);
        fields.next() == Some(&local) && fields.next() == Some(&remote)
    })
}

/// The inode of a row's socket; the kernel says 0 for one that no process has accepted yet.
fn inode_of(row: &str) -> Option<u64> {
    let inode = row.split_whitespace().nth(9)?.parse().ok()?;
    (inode != 0).then_some(inode)
}

fn link(pid: &str, name: &str) -> R<String> {
    Ok(read_link(format!("/proc/{pid}/{name}"))?
        .to_string_lossy()
        .into_owned())
}

/// The answer's head, its chunks and its events, fed as they come; the replay's mark (`: upto H`) when it was there.
#[derive(Default)]
struct Wire {
    head: Option<Vec<u8>>,
    open: bool,
    chunked: parts::Chunked,
    sse: parts::SseParser,
    line: Vec<u8>,
    upto: Option<i64>,
}

impl Wire {
    fn feed(&mut self, raw: &[u8]) -> Result<Vec<parts::Frame>, String> {
        let mut head: Vec<u8>;
        let mut body = raw;
        if !self.open {
            head = self.head.take().unwrap_or_default();
            head.extend_from_slice(raw);
            let mut headers = [httparse::EMPTY_HEADER; 32];
            let mut response = httparse::Response::new(&mut headers);
            let Ok(parsed) = response.parse(&head) else {
                return Err("no HTTP answer".to_owned());
            };
            let httparse::Status::Complete(len) = parsed else {
                self.head = Some(head);
                return Ok(Vec::new());
            };
            let chunked = response.headers.iter().any(|h| {
                h.name.eq_ignore_ascii_case("transfer-encoding")
                    && h.value.eq_ignore_ascii_case(b"chunked")
            });
            if response.code != Some(200) || !chunked {
                return Err(format!("status {:?}, chunked {chunked}", response.code));
            }
            self.open = true;
            head.drain(..len);
            body = &head;
        }
        let mut decoded = Vec::new();
        self.chunked.feed(body, &mut decoded)?;
        if self.upto.is_none() {
            self.mark(&decoded);
        }
        self.sse.feed(&decoded)
    }

    fn mark(&mut self, decoded: &[u8]) {
        for byte in decoded {
            if *byte != b'\n' {
                // A mark is a short line: of a long one its first bytes say that it is none.
                if self.line.len() < 64 {
                    self.line.push(*byte);
                }
                continue;
            }
            let line = std::mem::take(&mut self.line);
            let said = std::str::from_utf8(&line)
                .ok()
                .and_then(|l| l.strip_prefix(": upto ")?.parse().ok());
            if said.is_some() {
                self.upto = said;
                return;
            }
        }
    }
}

/// What a stream's reader has seen, for the others.
#[derive(Default)]
struct Seen {
    open: AtomicBool,
    last_seq: AtomicI64,
    upto: AtomicI64,
    markers: AtomicU64,
    first_marker_ns: AtomicI64,
    closing: AtomicBool,
    broken: Mutex<Option<String>>,
}

impl Seen {
    fn broken(&self) -> Option<String> {
        self.broken.lock().map_or(None, |b| b.clone())
    }
}

/// The slow stream's one pause: `hold_ns` without a read, `after_ns` after the first complete marker that `from` saw.
struct Pause {
    from: Arc<Seen>,
    after_ns: i64,
    hold_ns: i64,
}

struct Reader {
    stream: TcpStream,
    raw: BufWriter<File>,
    log: BufWriter<File>,
    seen: Arc<Seen>,
    pause: Option<Pause>,
    markers: bool,
    /// [`Wire::feed`]; a test's own takes a known time.
    decode: fn(&mut Wire, &[u8]) -> Result<Vec<parts::Frame>, String>,
    /// What the files have: reads, frames, raw bytes.
    held: [u64; 3],
}

impl Reader {
    fn row(&mut self, row: &Value) -> R {
        writeln!(self.log, "{row}")?;
        Ok(())
    }

    /// [`Self::run`], then the row that says how much there is and why it ended, and both files whole. Anything but the end
    /// of a connection that this process closed is what broke the stream.
    fn finish(mut self) {
        let ended = self.run();
        let closing = self.seen.closing.load(Ordering::SeqCst);
        let why = match &ended {
            Ok(why) => why.clone(),
            Err(e) => e.to_string(),
        };
        let [reads, frames, bytes] = self.held;
        let kept = self
            .row(&json!(["e", reads, frames, bytes, why]))
            .and_then(|()| Ok(self.raw.flush().and_then(|()| self.log.flush())?));
        if let Ok(mut broken) = self.seen.broken.lock() {
            let ended = (!closing || ended.is_err()).then_some(why);
            *broken = kept.err().map(|e| e.to_string()).or(ended);
        }
    }

    /// Every read until the connection ends, each with its row: when it began and returned, and its bytes or its error. A
    /// frame's row follows the read that completed it, stamped once it is decoded and before anything is done with it. Says
    /// how the connection ended; an answer that the host ended is an error, and so is what could not be written.
    fn run(&mut self) -> R<String> {
        let (mut wire, mut piece) = (Wire::default(), vec![0u8; 1 << 16]);
        loop {
            if let Some(p) = &self.pause {
                let first = p.from.first_marker_ns.load(Ordering::SeqCst);
                if first != 0 && parts::mono_ns() >= first + p.after_ns {
                    let at = parts::mono_ns();
                    parts::sleep_until(at + p.hold_ns)?;
                    self.pause = None;
                    self.row(&json!(["p", at, parts::mono_ns()]))?;
                }
            }
            let begin = parts::mono_ns();
            let got = self.stream.read(&mut piece);
            let end = parts::mono_ns();
            let n = match &got {
                Ok(n) => i64::try_from(*n)?,
                Err(e) => -i64::from(e.raw_os_error().ok_or("a read error without a number")?),
            };
            self.row(&json!(["r", begin, end, n]))?;
            self.held[0] += 1;
            let read = match got {
                Ok(0) => return Ok("the connection ended".to_owned()),
                Ok(n) => &piece[..n],
                Err(e) => match e.kind() {
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::Interrupted => continue,
                    _ => return Ok(e.to_string()),
                },
            };
            let found = (self.decode)(&mut wire, read)?;
            let stamp = parts::mono_ns();
            self.raw.write_all(read)?;
            self.held[2] += u64::try_from(n)?;
            self.seen.open.store(wire.open, Ordering::SeqCst);
            for frame in &found {
                self.held[1] += 1;
                let id = frame.id.as_deref().ok_or("an event without an id")?;
                let seq: i64 = id.parse()?;
                let [reads, frames, _] = self.held;
                self.row(&json!(["f", frames, seq, reads - 1, stamp]))?;
                if self.markers {
                    let data: Value = serde_json::from_str(&frame.data)?;
                    if parts::parse_marker(data["payload"]["text"].as_str().unwrap_or("")).is_some()
                    {
                        self.seen.markers.fetch_add(1, Ordering::SeqCst);
                        let first = &self.seen.first_marker_ns;
                        let _ =
                            first.compare_exchange(0, stamp, Ordering::SeqCst, Ordering::SeqCst);
                    }
                }
                self.seen.last_seq.store(seq, Ordering::SeqCst);
            }
            if let Some(upto) = wire.upto {
                self.seen.upto.store(upto, Ordering::SeqCst);
            }
            if wire.chunked.done {
                return Err("the host ended its answer".into());
            }
        }
    }
}

/// One subscription: a connection of its own, its reader's thread and what that has seen.
struct Stream {
    name: &'static str,
    socket: TcpStream,
    local: SocketAddrV4,
    peer: SocketAddrV4,
    /// The host's end: (its descriptor there, its inode).
    server: Option<(String, u64)>,
    seen: Arc<Seen>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Stream {
    /// Connect, ask `request` and read on in a thread. `rcvbuf` is set before the connection is made, so its window is by it.
    fn open(
        dir: &Path,
        name: &'static str,
        port: u16,
        request: &str,
        rcvbuf: Option<usize>,
        pause: Option<Pause>,
    ) -> R<Self> {
        let peer = SocketAddrV4::new(Ipv4Addr::LOCALHOST, port);
        let opened = parts::mono_ns();
        let socket = rustix::net::socket_with(
            rustix::net::AddressFamily::INET,
            rustix::net::SocketType::STREAM,
            rustix::net::SocketFlags::CLOEXEC,
            None,
        )?;
        if let Some(bytes) = rcvbuf {
            rustix::net::sockopt::set_socket_recv_buffer_size(&socket, bytes)?;
        }
        rustix::net::connect(&socket, &peer)?;
        let connected = parts::mono_ns();
        let held = rustix::net::sockopt::socket_recv_buffer_size(&socket)?;
        let mut stream = TcpStream::from(socket);
        let std::net::SocketAddr::V4(local) = stream.local_addr()? else {
            return Err("not an IPv4 connection".into());
        };
        stream.set_read_timeout(Some(READ_TIMEOUT))?;
        stream.write_all(request.as_bytes())?;
        let fd = stream.as_raw_fd();
        let inode: u64 = link("self", &format!("fd/{fd}"))?
            .trim_start_matches("socket:[")
            .trim_end_matches(']')
            .parse()?;
        let path = request.split(' ').nth(1).unwrap_or_default();
        let ends = |a: SocketAddrV4| json!([a.ip().to_string(), a.port()]);
        let header = json!({"stream": name, "path": path, "local": ends(local), "peer": ends(peer), "fd": fd,
            "inode": inode, "rcvbuf_asked": rcvbuf, "rcvbuf": held, "opened_mono_ns": opened,
            "connected_mono_ns": connected});
        let seen = Arc::new(Seen::default());
        let new = |ext: &str| File::create_new(dir.join(format!("{name}.{ext}")));
        let mut reader = Reader {
            stream: stream.try_clone()?,
            raw: BufWriter::new(new("bin")?),
            log: BufWriter::new(new("jsonl")?),
            seen: seen.clone(),
            pause,
            markers: name == "fast",
            decode: Wire::feed,
            held: [0; 3],
        };
        reader.row(&header)?;
        let thread = std::thread::Builder::new()
            .name(format!("m4-{name}"))
            .spawn(move || reader.finish())?;
        Ok(Self {
            name,
            socket: stream,
            local,
            peer,
            server: None,
            seen,
            thread: Some(thread),
        })
    }

    /// The host's end of this connection: the row seen from the other side, and the host's descriptor that has its socket.
    fn find_server_end(&mut self, host: &Value) -> R {
        let end = parts::mono_ns() + 5 * SECOND;
        loop {
            let table = read_to_string("/proc/net/tcp")?;
            if let Some(inode) = tcp_row(&table, self.peer, self.local).and_then(inode_of) {
                let wanted = format!("socket:[{inode}]");
                for entry in std::fs::read_dir(format!("/proc/{}/fd", host["pid"]))? {
                    let fd = entry?.file_name().to_string_lossy().into_owned();
                    if link(&host["pid"].to_string(), &format!("fd/{fd}"))
                        .is_ok_and(|l| l == wanted)
                    {
                        self.server = Some((fd, inode));
                        return Ok(());
                    }
                }
            }
            if parts::mono_ns() > end {
                return Err(format!("{}: the host does not hold its end", self.name).into());
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// One sample's part of this stream: both rows of `table`, what both descriptors are now, the bytes nobody has read.
    fn ends(&self, table: &str, host: &str, unread: u64) -> R<Value> {
        let (fd, _) = self.server.as_ref().ok_or("no host's end")?;
        Ok(json!({
            "client": tcp_row(table, self.local, self.peer), "server": tcp_row(table, self.peer, self.local),
            "client_link": link("self", &format!("fd/{}", self.socket.as_raw_fd()))?,
            "server_link": link(host, &format!("fd/{fd}"))?, "unread": unread,
        }))
    }

    /// End the connection and wait for its reader, whose files are whole then; or why they are not.
    fn close(&mut self) -> R {
        self.seen.closing.store(true, Ordering::SeqCst);
        let _ = self.socket.shutdown(Shutdown::Both);
        let ended = self.thread.take().is_none_or(|t| t.join().is_ok());
        let why = (!ended).then(|| "its reader panicked".to_owned());
        why.or_else(|| self.seen.broken())
            .map_or(Ok(()), |why| Err(format!("{}: {why}", self.name).into()))
    }
}

/// What the kernel says of the pair's connections now, between two stamps; nothing here takes a byte from them.
fn sample(n: usize, host: &Value, fast: &Stream, slow: &Stream) -> R<Value> {
    let pid = host["pid"].to_string();
    let begin = parts::mono_ns();
    let table_from = parts::mono_ns();
    let table = read_to_string("/proc/net/tcp")?;
    let table_to = parts::mono_ns();
    let unread = |s: &Stream| rustix::io::ioctl_fionread(&s.socket);
    let (of_fast, of_slow) = (unread(fast)?, unread(slow)?);
    let unread_to = parts::mono_ns();
    let of_host = identity(u32::try_from(host["pid"].as_u64().ok_or("a pid")?)?)?;
    Ok(json!({
        "n": n, "begin": begin, "table": [table_from, table_to], "unread": [table_to, unread_to], "host": of_host,
        "net": [link("self", "ns/net")?, link(&pid, "ns/net")?], "fast": fast.ends(&table, &pid, of_fast)?,
        "slow": slow.ends(&table, &pid, of_slow)?, "end": parts::mono_ns(),
    }))
}

struct Pair {
    dir: PathBuf,
    host: Host,
    identity: Value,
    run: String,
    count: u64,
    rate: u64,
    record: Map<String, Value>,
}

pub(super) fn run(args: &Args) -> R<i32> {
    let dir = PathBuf::from(args.get("dir")?);
    let project = PathBuf::from(args.get("project")?);
    let info: Value = serde_json::from_slice(&std::fs::read(project.join(".hoh/host.json"))?)?;
    let token = info["token"].as_str().ok_or("host.json has no token")?;
    let given = json!({"pid": args.num::<u32>("host-pid")?, "start_time": args.get("host-start")?});
    let me = identity(std::process::id())?;
    let mut pair = Pair {
        dir: dir.clone(),
        host: Host {
            port: u16::try_from(info["port"].as_u64().ok_or("host.json has no port")?)?,
            token: token.to_owned(),
        },
        identity: given.clone(),
        run: args.get("run")?.to_owned(),
        count: args.num("count")?,
        rate: args.num("rate")?,
        record: Map::new(),
    };
    if info["pid"] != given["pid"] || identity(args.num("host-pid")?)? != given {
        return Err("host.json is another host's".into());
    }
    write_json(&dir.join("ready.json"), &me)?;
    wait_file(&dir.join("release"), Duration::from_secs(60))?;
    for (key, value) in [
        ("execution", json!(args.get("exec")?)),
        ("run", json!(pair.run)),
        ("host", given),
        ("client", me),
        ("clock", clock()?),
    ] {
        pair.note(key, value);
    }
    let shared = Arc::new(Shared {
        load_start_ns: AtomicI64::new(0),
        ended: Mutex::new(Vec::new()),
        stop: AtomicBool::new(false),
    });
    let tail = tail_host_log(project.join(".hoh/host.log"), shared.clone())?;
    let mut streams = Vec::new();
    let mut error = pair.measure(&shared, &mut streams).err();
    // Whatever stopped it, its connections end and their files are whole, or that is an error too.
    for stream in &mut streams {
        let closed = stream.close();
        error = error.or(closed.err());
    }
    shared.stop.store(true, Ordering::SeqCst);
    if tail.join().is_err() {
        error = error.or(Some("host.log was not read to its end".into()));
    }
    pair.note("error", json!(error.as_ref().map(ToString::to_string)));
    let lines = shared.ended.lock().map_err(|_| "log lock")?.clone();
    pair.note("stream_ended", json!(lines));
    write_json(&dir.join("result.json"), &Value::Object(pair.record))?;
    Ok(i32::from(error.is_some()))
}

/// getRun's watermark, of an answer that names the Run that was asked for.
fn watermark_of(status: u16, snapshot: &Value, run: &str) -> Option<i64> {
    (status == 200 && snapshot["run_id"] == run)
        .then(|| snapshot["watermark"].as_i64())
        .flatten()
}

impl Pair {
    fn note(&mut self, key: &str, value: Value) {
        self.record.insert(key.to_owned(), value);
    }

    /// The Run's watermark as getRun says it now, with the stamps of the request and of the answer.
    fn watermark(&mut self, key: &str) -> R<i64> {
        let asked = parts::mono_ns();
        let (status, snapshot) = api(&self.host, "GET", &format!("/v1/runs/{}", self.run), None)?;
        let watermark = watermark_of(status, &snapshot, &self.run)
            .ok_or_else(|| format!("getRun for {key}: {status}"))?;
        self.note(
            key,
            json!({"watermark": watermark, "asked_mono_ns": asked, "mono_ns": parts::mono_ns()}),
        );
        Ok(watermark)
    }

    fn subscribe(&self, name: &'static str, after: i64, pause: Option<Pause>) -> R<Stream> {
        let request = format!(
            "GET /v1/events?after={after} HTTP/1.1\r\nHost: {}\r\nX-HoH-Token: {}\r\nAccept: text/event-stream\r\n\r\n",
            self.host.host_header(),
            self.host.token
        );
        let rcvbuf = pause.is_some().then_some(RCVBUF);
        Stream::open(&self.dir, name, self.host.port, &request, rcvbuf, pause)
    }

    fn measure(&mut self, shared: &Arc<Shared>, streams: &mut Vec<Stream>) -> R {
        let after = self.watermark("after")?;
        streams.push(self.subscribe("fast", after, None)?);
        let pause = Pause {
            from: streams[0].seen.clone(),
            after_ns: PAUSE_AFTER,
            hold_ns: PAUSE,
        };
        streams.push(self.subscribe("slow", after, Some(pause))?);
        for stream in streams.iter_mut() {
            stream.find_server_end(&self.identity)?;
        }
        healthy(streams, 30, |s| {
            s.iter().all(|s| s.seen.open.load(Ordering::SeqCst))
        })?;
        write_json(&self.dir.join("streams.json"), &json!({"after": after}))?;
        // The load is the caller's; its first complete marker on the fast stream is where the pair's clock starts.
        let first = |s: &[Stream]| s[0].seen.first_marker_ns.load(Ordering::SeqCst);
        healthy(streams, 180, |s| first(s) != 0)?;
        self.pressure(streams, first(streams))?;
        let length = i64::try_from(self.count / self.rate)?;
        healthy(streams, length + 60, |s| {
            s[0].seen.markers.load(Ordering::SeqCst) >= self.count
        })?;
        write_json(&self.dir.join("loaded.json"), &json!({}))?;
        wait_file(&self.dir.join("settled"), Duration::from_secs(180))?;
        self.watermark("h")?;
        let e = self.watermark("e")?;
        let through = |s: &[Stream]| {
            s.iter()
                .all(|s| s.seen.last_seq.load(Ordering::SeqCst) >= e)
        };
        healthy(streams, 60, through)?;
        streams.push(self.subscribe("reference", after, None)?);
        streams[2].find_server_end(&self.identity)?;
        healthy(streams, 60, |s| {
            through(s) && s[2].seen.upto.load(Ordering::SeqCst) >= e
        })?;
        let ends: Map<String, Value> = streams
            .iter()
            .filter_map(|s| {
                let (fd, inode) = s.server.as_ref()?;
                Some((s.name.to_owned(), json!({"fd": fd, "inode": inode})))
            })
            .collect();
        self.note("server", Value::Object(ends));
        let mut closes = Vec::new();
        for i in [2, 0, 1] {
            let (stream, baseline) = (&mut streams[i], ended_count(shared));
            let at = parts::mono_ns();
            stream.close()?;
            let line = claim(shared, baseline);
            closes.push(json!({"stream": stream.name, "closed_mono_ns": at, "baseline": baseline,
                "line": line.as_ref().map(|(l, _)| l), "line_mono_ns": line.as_ref().map(|(_, at)| at)}));
        }
        self.note("closes", json!(closes));
        // A line that nobody of the pair wrote would be here by now.
        std::thread::sleep(Duration::from_millis(200));
        self.watermark("end")?;
        self.note(
            "host_after",
            identity(self.identity["pid"].to_string().parse()?)?,
        );
        Ok(())
    }

    /// The kernel's samples from half a second before the pause until three seconds after it.
    fn pressure(&self, streams: &[Stream], first: i64) -> R {
        let out = File::create_new(self.dir.join("pressure.jsonl"))?;
        let from = first + PAUSE_AFTER - SECOND / 2;
        let until = first + PAUSE_AFTER + PAUSE + 3 * SECOND;
        sampled(BufWriter::new(out), from, until, |n| {
            sample(n, &self.identity, &streams[0], &streams[1])
        })
    }
}

/// `one`'s rows from `from` until `until`, each 200 ms on the absolute clock, and at the end how many there are. One that is
/// not over half of that after its time is `late`: the next is a whole interval after its end, so that there is always time
/// between two samples in which the fast stream can be seen to go on. An error ends it, with the number of the whole rows.
fn sampled(
    mut out: impl Write,
    from: i64,
    until: i64,
    mut one: impl FnMut(usize) -> R<Value>,
) -> R {
    let (mut n, mut at) = (0, from);
    let mut rows = || -> R {
        while at < until {
            parts::sleep_until(at)?;
            let mut row = one(n)?;
            let end = parts::mono_ns();
            let late = end > at + SAMPLE_EVERY / 2;
            row["late"] = json!(late);
            writeln!(out, "{row}")?;
            at = SAMPLE_EVERY + if late { end } else { at };
            n += 1;
        }
        Ok(())
    };
    let taken = rows();
    let ended = writeln!(out, "{}", json!({"samples": n})).and_then(|()| out.flush());
    taken.and(ended.map_err(Into::into))
}

/// Wait for `done`; a stream that broke meanwhile ends the wait.
fn healthy(streams: &[Stream], seconds: i64, done: impl Fn(&[Stream]) -> bool) -> R {
    let broken = || {
        let mut all = streams.iter().map(|s| (s.name, s.seen.broken()));
        all.find_map(|(name, why)| Some(format!("{name}: {}", why?)))
    };
    wait_until(|| broken().is_some() || done(streams), seconds)?;
    broken().map_or(Ok(()), |why| Err(why.into()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    /// The watermark is the project's: another Run's answer has the same number, and is no word on this one.
    #[test]
    fn t10s3a_slow_a_watermark_is_of_the_run_that_was_asked_for() {
        let good = json!({"run_id": "r1", "watermark": 7});
        assert_eq!(watermark_of(200, &good, "r1"), Some(7));
        assert_eq!(watermark_of(503, &good, "r1"), None);
        for bad in [
            json!({"run_id": "r2", "watermark": 7}),
            json!({"run_id": null, "watermark": 7}),
            json!({"watermark": 7}),
            json!({"run_id": "r1", "watermark": "7"}),
            json!({"run_id": "r1"}),
        ] {
            assert_eq!(watermark_of(200, &bad, "r1"), None, "{bad}");
        }
    }

    const TABLE: &str = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode
   0: 0100007F:1F90 00000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 11 1 0 100 0 0 10 0
   1: 0100007F:1F90 0100007F:9C40 01 00012000:00000000 04:0000001E 00000000  1000        0 22 3 0 20 4 0 10 -1
   2: 0100007F:9C40 0100007F:1F90 01 00000000:00010000 00:00000000 00000000  1000        0 33 1 0 20 4 0 10 -1
   3: 0100007F:1F90 0100007F:9C41 01 00000000:00000000 00:00000000 00000000  1000        0 44 1 0 20 4 0 10 -1
";

    fn at(port: u16) -> SocketAddrV4 {
        SocketAddrV4::new(Ipv4Addr::LOCALHOST, port)
    }

    /// A row is one exact pair of ends: not the listener's, not another connection's, not the same one from the other side.
    #[test]
    fn t10s3a_slow_a_kernel_row_is_of_one_exact_pair_of_ends() {
        let server = tcp_row(TABLE, at(8080), at(40000)).unwrap();
        assert!(server.starts_with("1: ") && server.contains(" 04:0000001E "));
        assert_eq!(inode_of(server), Some(22));
        let client = tcp_row(TABLE, at(40000), at(8080)).unwrap();
        assert_eq!(inode_of(client), Some(33));
        assert_eq!(tcp_row(TABLE, at(8080), at(40002)), None);
        assert_eq!(tcp_row(TABLE, at(40001), at(8080)), None);
    }

    /// Head, chunks and frames cut anywhere give the same frames; the replay's mark is read, and no comment is a frame.
    #[test]
    fn t10s3a_slow_the_wire_is_decoded_however_it_is_cut() {
        let events = "id: 7\ndata: {\"seq\":7}\n\n: upto 7\n\nid: 9\ndata: {\"seq\":9}\n\n:\n\n";
        let (one, two) = events.split_at(17);
        let text = format!(
            "HTTP/1.1 200 OK\r\ntransfer-encoding: chunked\r\n\r\n{:x}\r\n{one}\r\n{:x}\r\n{two}\r\n",
            one.len(),
            two.len()
        );
        for step in [1, 2, 7, 64, text.len()] {
            let (mut wire, mut ids, mut marks) = (Wire::default(), Vec::new(), Vec::new());
            for piece in text.as_bytes().chunks(step) {
                for frame in wire.feed(piece).unwrap() {
                    ids.push(frame.id.unwrap());
                }
                marks.extend(wire.upto);
            }
            assert_eq!(ids, ["7", "9"], "in pieces of {step}");
            assert_eq!((marks.first(), marks.last()), (Some(&7), Some(&7)));
        }
        for bad in [
            "HTTP/1.1 403 Forbidden\r\ntransfer-encoding: chunked\r\n\r\n",
            "HTTP/1.1 200 OK\r\ncontent-length: 5\r\n\r\n",
        ] {
            assert!(Wire::default().feed(bad.as_bytes()).is_err(), "{bad}");
        }
    }

    /// One marker line of 8 KiB each 5 ms on each of two connections, with a small send buffer, until both peers have gone.
    fn serve(listener: TcpListener) -> std::thread::JoinHandle<()> {
        std::thread::spawn(move || {
            let mut each = Vec::new();
            for _ in 0..2 {
                let (mut stream, _) = listener.accept().unwrap();
                rustix::net::sockopt::set_socket_send_buffer_size(&stream, 32768).unwrap();
                each.push(std::thread::spawn(move || {
                    let (mut asked, mut piece) = (Vec::new(), [0u8; 1024]);
                    while !asked.ends_with(b"\r\n\r\n") {
                        let n = stream.read(&mut piece).unwrap();
                        asked.extend_from_slice(&piece[..n]);
                    }
                    let mut said =
                        stream.write_all(b"HTTP/1.1 200 OK\r\ntransfer-encoding: chunked\r\n\r\n");
                    let mut k = 0u64;
                    while said.is_ok() {
                        k += 1;
                        let text = parts::marked_text(k, parts::mono_ns(), 8192);
                        let data = json!({"seq": k, "payload": {"text": text}});
                        let event = format!("id: {k}\ndata: {data}\n\n");
                        said = stream
                            .write_all(format!("{:x}\r\n{event}\r\n", event.len()).as_bytes());
                        std::thread::sleep(Duration::from_millis(5));
                    }
                }));
            }
            for one in each {
                one.join().unwrap();
            }
        })
    }

    fn rows(path: &Path) -> Vec<Value> {
        let text = std::fs::read_to_string(path).unwrap();
        text.lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    /// The journal's last row says what is in it and in the raw file, and that the connection ended: read to its end, or reset
    /// because the peer was still sending when this side closed it.
    fn whole(path: &Path, bytes: u64) {
        let log = rows(path);
        let of = |kind: &str| log.iter().filter(|r| r[0] == kind).count();
        let end = log.last().unwrap();
        let reset = std::io::Error::from_raw_os_error(104).to_string();
        let why = end[4].as_str().unwrap();
        assert!(why == "the connection ended" || why == reset, "{why}");
        let all = json!(["e", of("r"), of("f"), bytes, why]);
        assert_eq!(end, &all, "{}", path.display());
    }

    const HEAD: &[u8] = b"HTTP/1.1 200 OK\r\ntransfer-encoding: chunked\r\n\r\n";

    /// A connection to this test: a reader of it that is not started, its files in `dir`; the test's end; the client's.
    fn reader_in(dir: &Path) -> (Reader, TcpStream, TcpStream) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        client.set_read_timeout(Some(READ_TIMEOUT)).unwrap();
        let new = |ext| BufWriter::new(File::create_new(dir.join(format!("one.{ext}"))).unwrap());
        let reader = Reader {
            stream: client.try_clone().unwrap(),
            raw: new("bin"),
            log: new("jsonl"),
            seen: Arc::default(),
            pause: None,
            markers: false,
            decode: Wire::feed,
            held: [0; 3],
        };
        (reader, listener.accept().unwrap().0, client)
    }

    fn begun(reader: Reader, socket: TcpStream) -> Stream {
        Stream {
            name: "one",
            socket,
            local: at(1),
            peer: at(2),
            server: None,
            seen: reader.seen.clone(),
            thread: Some(std::thread::spawn(move || reader.finish())),
        }
    }

    /// What the peer has sent, all of it in the buffers, is what the journal has before the pause and FIONREAD at its end: a
    /// byte that was taken meanwhile is in neither, whatever the reader does with it afterwards (T10S3P5-R-104).
    #[test]
    fn t10s3a_slow_every_byte_sent_was_read_before_the_pause_or_is_unread_at_its_end() {
        let dir = tempfile::tempdir().unwrap();
        let (mut reader, mut peer, client) = reader_in(dir.path());
        let from = Arc::new(Seen::default());
        reader.pause = Some(Pause {
            from: from.clone(),
            after_ns: SECOND / 4,
            hold_ns: 2 * SECOND,
        });
        let mut stream = begun(reader, client);
        peer.write_all(HEAD).unwrap();
        from.first_marker_ns
            .store(parts::mono_ns(), Ordering::SeqCst);
        // Some 5 KB in a second: the pause begins among them.
        let mut sent = HEAD.len();
        for k in 1..=160 {
            let event = format!("id: {k}\ndata: {{\"seq\":{k}}}\n\n");
            let chunk = format!("{:x}\r\n{event}\r\n", event.len());
            peer.write_all(chunk.as_bytes()).unwrap();
            sent += chunk.len();
            std::thread::sleep(Duration::from_millis(5));
        }
        let sent = i64::try_from(sent).unwrap();
        let (mut unread, end) = (Vec::new(), parts::mono_ns() + 2 * SECOND);
        while parts::mono_ns() < end {
            let bytes = rustix::io::ioctl_fionread(&stream.socket).unwrap();
            unread.push((parts::mono_ns(), i64::try_from(bytes).unwrap()));
            std::thread::sleep(Duration::from_millis(1));
        }
        stream.close().unwrap();
        let log = rows(&dir.path().join("one.jsonl"));
        let paused = log.iter().position(|r| r[0] == "p").unwrap();
        let resume = log[paused][2].as_i64().unwrap();
        let read: i64 = log[..paused]
            .iter()
            .filter(|r| r[0] == "r")
            .map(|r| r[3].as_i64().unwrap().max(0))
            .sum();
        let last = unread.iter().rfind(|(at, _)| *at < resume).unwrap();
        assert!(read > 0 && last.1 > 0, "{read} {last:?}");
        assert_eq!(
            read + last.1,
            sent,
            "read before the pause, unread at its end"
        );
    }

    /// A frame's stamp is taken once it is decoded, not when its bytes came (T10S3P5-R-105).
    #[test]
    fn t10s3a_slow_a_frame_is_stamped_after_its_decoding() {
        const TAKES: Duration = Duration::from_millis(40);
        let dir = tempfile::tempdir().unwrap();
        let (mut reader, mut peer, client) = reader_in(dir.path());
        reader.decode = |wire, raw| {
            let found = wire.feed(raw);
            std::thread::sleep(TAKES);
            found
        };
        let seen = reader.seen.clone();
        let mut stream = begun(reader, client);
        peer.write_all(HEAD).unwrap();
        peer.write_all(b"10\r\nid: 1\ndata: {}\n\n\r\n").unwrap();
        wait_until(|| seen.last_seq.load(Ordering::SeqCst) == 1, 10).unwrap();
        stream.close().unwrap();
        let log = rows(&dir.path().join("one.jsonl"));
        let frame = log.iter().find(|r| r[0] == "f").unwrap();
        let nth = usize::try_from(frame[3].as_u64().unwrap()).unwrap();
        let read = log.iter().filter(|r| r[0] == "r").nth(nth).unwrap();
        let after = frame[4].as_i64().unwrap() - read[2].as_i64().unwrap();
        assert!(after >= i64::try_from(TAKES.as_nanos()).unwrap(), "{after}");
    }

    /// The zero-length chunk is the end of the answer, though the connection stays: the stream has ended, not been closed, and
    /// its journal says so (T10S3P5-R-103).
    #[test]
    fn t10s3a_slow_an_answer_that_the_host_ended_is_no_healthy_stream() {
        let dir = tempfile::tempdir().unwrap();
        let (reader, mut peer, client) = reader_in(dir.path());
        let seen = reader.seen.clone();
        let mut stream = begun(reader, client);
        peer.write_all(HEAD).unwrap();
        peer.write_all(b"0\r\n\r\n").unwrap();
        let told = wait_until(|| seen.broken().is_some(), 5);
        let why = stream.close().map_err(|e| e.to_string());
        assert_eq!(why, Err("one: the host ended its answer".to_owned()));
        told.unwrap();
        let log = rows(&dir.path().join("one.jsonl"));
        let end = log.last().unwrap();
        assert_eq!((&end[0], &end[3]), (&json!("e"), &json!(HEAD.len() + 5)));
        assert_eq!(end[4], "the host ended its answer");
    }

    /// A file that could not be written and a reader that did not end are the pair's error, also when they show only after the
    /// close (T10S3P5-R-102).
    #[test]
    fn t10s3a_slow_what_is_not_written_or_not_joined_is_an_error() {
        let full = || BufWriter::new(File::options().write(true).open("/dev/full").unwrap());
        for raw in [true, false] {
            let dir = tempfile::tempdir().unwrap();
            let (mut reader, mut peer, client) = reader_in(dir.path());
            *(if raw {
                &mut reader.raw
            } else {
                &mut reader.log
            }) = full();
            let seen = reader.seen.clone();
            let mut stream = begun(reader, client);
            peer.write_all(HEAD).unwrap();
            wait_until(|| seen.open.load(Ordering::SeqCst), 5).unwrap();
            assert_eq!(seen.broken(), None, "it shows when the file is flushed");
            let why = stream.close().unwrap_err().to_string();
            assert!(why.contains("No space left"), "{why}");
        }
        let dir = tempfile::tempdir().unwrap();
        let (reader, _peer, client) = reader_in(dir.path());
        let mut stream = begun(reader, client);
        let lost = std::thread::spawn(|| std::panic::resume_unwind(Box::new(())));
        let reader = stream.thread.replace(lost).unwrap();
        assert!(stream.close().is_err());
        reader.join().unwrap();
        assert!(sampled(full(), 0, 1, |_| Ok(json!({}))).is_err());
    }

    /// The samples are on the absolute clock; after a late one, which says so, the next is a whole interval after its end and
    /// never at once; the last row is their number (T10S3P5-R-106, R-102).
    #[test]
    fn t10s3a_slow_after_a_late_sample_there_is_a_whole_interval() {
        let (mut out, from) = (Vec::new(), parts::mono_ns() + SECOND / 10);
        sampled(&mut out, from, from + 2 * SECOND, |n| {
            let begin = parts::mono_ns();
            if (2..5).contains(&n) {
                std::thread::sleep(Duration::from_millis(220));
            }
            Ok(json!({"n": n, "begin": begin, "end": parts::mono_ns()}))
        })
        .unwrap();
        let mut rows: Vec<Value> = String::from_utf8(out)
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(rows.pop().unwrap(), json!({"samples": rows.len()}));
        let ns = |r: &Value, key: &str| r[key].as_i64().unwrap();
        for (n, two) in rows.windows(2).enumerate() {
            let late = two[0]["late"] == true;
            assert!(late || !(2..5).contains(&n), "{:?}", two[0]);
            let least = if late { SAMPLE_EVERY } else { SAMPLE_EVERY / 2 };
            assert!(
                ns(&two[1], "begin") - ns(&two[0], "end") >= least,
                "{two:?}"
            );
        }
        assert!(rows.len() > 5 && ns(&rows[0], "begin") >= from);
    }

    /// What fails in the middle leaves the rows that are there and their number, and is itself the error (T10S3P5-R-153).
    #[test]
    fn t10s3a_slow_a_sample_that_fails_leaves_the_number_of_the_whole_ones() {
        let (mut out, from) = (Vec::new(), parts::mono_ns());
        let why = sampled(BufWriter::new(&mut out), from, from + 3 * SECOND, |n| {
            if n == 2 {
                link("self", "fd/-1")?;
            }
            Ok(json!({"n": n}))
        })
        .unwrap_err();
        assert!(why.to_string().contains("No such file"), "{why}");
        let rows: Vec<Value> = String::from_utf8(out)
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(rows.len(), 3, "{rows:?}");
        assert_eq!((&rows[0]["n"], &rows[1]["n"]), (&json!(0), &json!(1)));
        assert_eq!(rows[2], json!({"samples": 2}));
        // The first error is the one that is told, also when the end cannot be written either.
        let full = BufWriter::new(File::options().write(true).open("/dev/full").unwrap());
        let why = sampled(full, from, from + SECOND, |_| Err("the sample".into())).unwrap_err();
        assert_eq!(why.to_string(), "the sample");
    }

    /// On a real pair of connections: no read of the slow one touches its pause, whose length is the clock's; the kernel shows
    /// its sender's zero-window probe and bytes that nobody reads, on the sockets this process holds, while the fast one
    /// goes on; then the same connection is read again. Every byte is in the raw file and in one read's row.
    #[test]
    fn t10s3a_slow_the_paused_reader_reads_nothing_and_the_kernel_shows_it() {
        let dir = tempfile::tempdir().unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = serve(listener);
        let asked = "GET /v1/events?after=1 HTTP/1.1\r\n\r\n";
        let open = |name, rcvbuf, pause| {
            Stream::open(dir.path(), name, port, asked, rcvbuf, pause).unwrap()
        };
        let mut fast = open("fast", None, None);
        let pause = Pause {
            from: fast.seen.clone(),
            after_ns: SECOND / 2,
            hold_ns: 3 * SECOND / 2,
        };
        let mut slow = open("slow", Some(RCVBUF), Some(pause));
        let host = identity(std::process::id()).unwrap();
        for stream in [&mut fast, &mut slow] {
            stream.find_server_end(&host).unwrap();
        }
        let mut samples = Vec::new();
        wait_until(|| fast.seen.first_marker_ns.load(Ordering::SeqCst) > 0, 10).unwrap();
        let end = parts::mono_ns() + 3 * SECOND;
        while parts::mono_ns() < end {
            samples.push(sample(samples.len(), &host, &fast, &slow).unwrap());
            std::thread::sleep(Duration::from_millis(50));
        }
        for stream in [&mut fast, &mut slow] {
            stream.close().unwrap();
        }
        server.join().unwrap();

        let log = rows(&dir.path().join("slow.jsonl"));
        assert_eq!(log[0]["rcvbuf_asked"], RCVBUF);
        assert_eq!(log[0]["rcvbuf"], 2 * RCVBUF);
        let paused: Vec<_> = log.iter().filter(|r| r[0] == "p").collect();
        assert_eq!(paused.len(), 1);
        let ns = |v: &Value| v.as_i64().unwrap();
        let (from, to) = (ns(&paused[0][1]), ns(&paused[0][2]));
        assert!(to - from >= 3 * SECOND / 2);
        assert!(from >= fast.seen.first_marker_ns.load(Ordering::SeqCst) + SECOND / 2);
        let reads: Vec<_> = log.iter().filter(|r| r[0] == "r").collect();
        assert!(reads.iter().all(|r| ns(&r[2]) <= from || ns(&r[1]) >= to));
        let after: i64 = reads
            .iter()
            .filter(|r| ns(&r[1]) >= to)
            .map(|r| ns(&r[3]).max(0))
            .sum();
        assert!(after > 0, "nothing was read after the pause");
        for name in ["fast", "slow"] {
            let got: i64 = rows(&dir.path().join(format!("{name}.jsonl")))
                .iter()
                .filter(|r| r[0] == "r")
                .map(|r| ns(&r[3]).max(0))
                .sum();
            let raw = std::fs::metadata(dir.path().join(format!("{name}.bin"))).unwrap();
            assert_eq!(u64::try_from(got).unwrap(), raw.len(), "{name}");
            whole(&dir.path().join(format!("{name}.jsonl")), raw.len());
        }
        let held: Vec<_> = samples
            .iter()
            .filter(|s| ns(&s["begin"]) >= from && ns(&s["end"]) <= to)
            .collect();
        let pressed = |s: &Value| {
            let row: Vec<&str> = s["slow"]["server"]
                .as_str()
                .unwrap()
                .split_whitespace()
                .collect();
            row[3] == "01" && row[5].starts_with("04:") && !row[4].starts_with("00000000:")
        };
        assert!(
            held.windows(2).any(|two| pressed(two[0])
                && pressed(two[1])
                && ns(&two[0]["slow"]["unread"]) > 0
                && two[0]["slow"]["unread"] == two[1]["slow"]["unread"]),
            "{held:?}"
        );
        for s in &samples {
            for name in ["fast", "slow"] {
                for (row, link) in [("client", "client_link"), ("server", "server_link")] {
                    let inode = inode_of(s[name][row].as_str().unwrap()).unwrap();
                    assert_eq!(s[name][link], format!("socket:[{inode}]"));
                }
            }
            assert_eq!(s["host"], host);
        }
        let fast_in_pause = rows(&dir.path().join("fast.jsonl"))
            .iter()
            .filter(|r| r[0] == "f" && ns(&r[4]) > from && ns(&r[4]) < to)
            .count();
        assert!(fast_in_pause > 50, "{fast_in_pause}");
    }
}
