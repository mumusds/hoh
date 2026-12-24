//! Loopback SSH and a private tmux server. The probe emits bytes in its application PTY and reads DSR there.
use crate::Result;
use crate::drawing::{Asked, drawn_only, redrawn_once};
use crate::isolation::{self, Process, Temp};
use crate::terminal::{
    self, BARRIER, COLS, LOOK, Observation, Pane, ROWS, RULER, Replies, Screen, Stage, live_differs,
};
use rustix::event::{PollFd, PollFlags, Timespec};
use rustix::fs::{Mode, OFlags};
use rustix::pty::{OpenptFlags, grantpt, openpt, ptsname, unlockpt};
use rustix::termios::{OptionalActions, Winsize, tcgetattr, tcsetattr, tcsetwinsize};
use serde::{Deserialize, Serialize};
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::{ChildStdin, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub use hoh_terminal_width::TMUX_CONFIG;
const DEADLINE: Duration = Duration::from_secs(30);
/// tmux asks the terminal it is on what it is and, unanswered for five seconds, draws its whole screen once more. That
/// would hide what its own drawing of an item did, so the first item waits until it is over.
const UNANSWERED: Duration = Duration::from_secs(6);

/// `marker` as a pane must write it for tmux to pass it on to the outer terminal.
fn passthrough(marker: u16) -> Vec<u8> {
    format!("\x1bPtmux;\x1b\x1b[{marker}n\x1b\\").into_bytes()
}

fn poll(file: &impl std::os::fd::AsFd, timeout: Duration) -> Result<bool> {
    let mut fds = [PollFd::new(file, PollFlags::IN)];
    let time = Timespec {
        tv_sec: timeout.as_secs() as i64,
        tv_nsec: i64::from(timeout.subsec_nanos()),
    };
    match rustix::event::poll(&mut fds, Some(&time)) {
        Ok(n) => Ok(n > 0),
        Err(rustix::io::Errno::INTR) => Ok(false),
        Err(error) => Err(error.into()),
    }
}

struct Outer {
    parser: vt100::Parser<Replies>,
    wire: Vec<u8>,
    error: Option<String>,
}

impl Outer {
    fn new() -> Result<Self> {
        Ok(Self {
            parser: terminal::parser()?,
            wire: Vec::new(),
            error: None,
        })
    }

    fn read(&mut self, bytes: &[u8]) {
        self.wire.extend_from_slice(bytes);
        self.parser.process(bytes);
    }

    /// The screen at `marker`, as it was at that byte, and the bytes up to it, once the terminal has read it. What was read
    /// behind it stays for the next marker, so nothing here depends on where a read ended.
    fn at(&mut self, marker: u16) -> Result<Option<(vt100::Screen, Vec<u8>)>> {
        let seen = &mut self.parser.callbacks_mut().seen;
        if seen.is_empty() {
            return Ok(None);
        }
        let (read, screen) = seen.remove(0);
        if read != marker {
            return Err(
                format!("the outer terminal read the marker {read} before {marker}").into(),
            );
        }
        let marker = format!("\x1b[{marker}n").into_bytes();
        let at = self
            .wire
            .windows(marker.len())
            .position(|bytes| bytes == marker)
            .ok_or("the marker is not in the outer bytes")?;
        let rest = self.wire.split_off(at + marker.len());
        Ok(Some((screen, std::mem::replace(&mut self.wire, rest))))
    }
}

struct Pty {
    slave: File,
    state: Arc<Mutex<Outer>>,
    stop: Arc<AtomicBool>,
    reader: Option<std::thread::JoinHandle<()>>,
}

impl Pty {
    fn new() -> Result<Self> {
        let master = openpt(OpenptFlags::RDWR | OpenptFlags::NOCTTY | OpenptFlags::CLOEXEC)?;
        grantpt(&master)?;
        unlockpt(&master)?;
        let name = ptsname(&master, Vec::new())?;
        let slave = File::from(rustix::fs::open(
            name.as_c_str(),
            OFlags::RDWR | OFlags::NOCTTY | OFlags::CLOEXEC,
            Mode::empty(),
        )?);
        tcsetwinsize(
            &slave,
            Winsize {
                ws_row: ROWS,
                ws_col: COLS,
                ws_xpixel: 0,
                ws_ypixel: 0,
            },
        )?;
        let mut master = File::from(master);
        let state = Arc::new(Mutex::new(Outer::new()?));
        let stop = Arc::new(AtomicBool::new(false));
        let read_state = state.clone();
        let read_stop = stop.clone();
        let reader = std::thread::spawn(move || {
            let result = (|| -> Result {
                let mut bytes = [0u8; 65536];
                while !read_stop.load(Ordering::SeqCst) {
                    if !poll(&master, Duration::from_millis(20))? {
                        continue;
                    }
                    let n = master.read(&mut bytes)?;
                    if n == 0 {
                        break;
                    }
                    let mut state = read_state.lock().map_err(|_| "outer lock poisoned")?;
                    state.read(&bytes[..n]);
                    let reply = std::mem::take(&mut state.parser.callbacks_mut().bytes);
                    master.write_all(&reply)?;
                }
                Ok(())
            })();
            if let Err(error) = result
                && let Ok(mut state) = read_state.lock()
            {
                state.error = Some(error.to_string());
            }
        });
        Ok(Self {
            slave,
            state,
            stop,
            reader: Some(reader),
        })
    }

    fn command(&self) -> Result<Command> {
        let mut cmd = Command::new("setsid");
        cmd.arg("--ctty")
            .env("TERM", "xterm-256color")
            .env("LC_ALL", "C.UTF-8")
            .env_remove("TMUX")
            .stdin(self.slave.try_clone()?)
            .stdout(self.slave.try_clone()?)
            .stderr(self.slave.try_clone()?);
        Ok(cmd)
    }

    /// The outer screen as it is now, and the bytes that have not been taken yet.
    fn snapshot(&self, item: &[u32]) -> Result<(Screen, Vec<u8>)> {
        let mut state = self.state.lock().map_err(|_| "outer lock poisoned")?;
        if let Some(error) = &state.error {
            return Err(format!("outer PTY: {error}").into());
        }
        Ok((
            terminal::screen(state.parser.screen(), item),
            std::mem::take(&mut state.wire),
        ))
    }

    /// [`Outer::at`] as soon as the terminal has read the marker.
    fn look(&self, marker: u16, item: &[u32], stop: &Arc<AtomicBool>) -> Result<(Screen, Vec<u8>)> {
        let start = Instant::now();
        loop {
            isolation::interrupted(stop)?;
            {
                let mut state = self.state.lock().map_err(|_| "outer lock poisoned")?;
                if let Some(error) = &state.error {
                    return Err(format!("outer PTY: {error}").into());
                }
                if let Some((screen, wire)) = state.at(marker)? {
                    return Ok((terminal::screen(&screen, item), wire));
                }
            }
            if start.elapsed() > DEADLINE {
                return Err(format!("outer tmux output did not reach the marker {marker}").into());
            }
            std::thread::yield_now();
        }
    }
}

impl Drop for Pty {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(reader) = self.reader.take() {
            let _ = reader.join();
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
struct Request {
    bytes: Vec<u8>,
    query: bool,
    /// Written once the reply to the query is in: by then the terminal has read `bytes`.
    then: Vec<u8>,
    stop: bool,
}
#[derive(Debug, Serialize, Deserialize)]
struct Response {
    cursor: Option<[u16; 2]>,
    error: Option<String>,
}

fn write_json(value: &impl Serialize, out: &mut impl Write) -> Result {
    serde_json::to_writer(&mut *out, value)?;
    out.write_all(b"\n")?;
    out.flush()?;
    Ok(())
}

/// This same executable is the application in the remote PTY; its only cursor source is a received DSR reply.
pub fn probe(socket: &Path) -> Result {
    let conn = UnixStream::connect(socket)?;
    fs::write(
        socket
            .parent()
            .ok_or("probe directory")?
            .join("probe.owner.json"),
        serde_json::to_vec(
            &serde_json::json!({"pid":std::process::id(),"start":isolation::start(std::process::id())?}),
        )?,
    )?;
    conn.set_read_timeout(Some(DEADLINE))?;
    let mut writer = conn.try_clone()?;
    let mut reader = BufReader::new(conn);
    let stdin = std::io::stdin();
    let original = tcgetattr(&stdin)?;
    struct Restore(rustix::termios::Termios);
    impl Drop for Restore {
        fn drop(&mut self) {
            let _ = tcsetattr(std::io::stdin(), OptionalActions::Now, &self.0);
        }
    }
    let _restore = Restore(original.clone());
    let mut raw = original;
    raw.make_raw();
    tcsetattr(&stdin, OptionalActions::Now, &raw)?;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line)? == 0 {
            break;
        }
        let request: Request = serde_json::from_str(&line)?;
        if request.stop {
            break;
        }
        let cursor = (|| -> Result<Option<[u16; 2]>> {
            let mut stdout = std::io::stdout().lock();
            stdout.write_all(&request.bytes)?;
            if !request.query {
                stdout.flush()?;
                return Ok(None);
            }
            stdout.write_all(b"\x1b[6n")?;
            stdout.flush()?;
            // Read the descriptor directly: StdinLock may prefetch a whole DSR into its private buffer, in which
            // case polling the descriptor again before consuming the next byte would wait on an empty kernel fd.
            let mut input = File::from(rustix::io::dup(&stdin)?);
            let mut response = Vec::new();
            let start = Instant::now();
            loop {
                if start.elapsed() > DEADLINE {
                    return Err("application PTY DSR timed out".into());
                }
                if !poll(&input, Duration::from_millis(20))? {
                    continue;
                }
                let mut byte = [0u8; 1];
                input.read_exact(&mut byte)?;
                response.push(byte[0]);
                if byte[0] == b'R' {
                    break;
                }
                if response.len() > 128 {
                    return Err(format!("invalid DSR bytes {response:?}").into());
                }
            }
            let text = std::str::from_utf8(&response)?;
            let value = text
                .strip_prefix("\x1b[")
                .and_then(|s| s.strip_suffix('R'))
                .ok_or("invalid DSR framing")?;
            stdout.write_all(&request.then)?;
            stdout.flush()?;
            let (r, c) = value.split_once(';').ok_or("invalid DSR coordinates")?;
            Ok(Some([
                r.parse::<u16>()?.checked_sub(1).ok_or("zero DSR row")?,
                c.parse::<u16>()?.checked_sub(1).ok_or("zero DSR column")?,
            ]))
        })();
        match cursor {
            Ok(cursor) => write_json(
                &Response {
                    cursor,
                    error: None,
                },
                &mut writer,
            )?,
            Err(error) => {
                write_json(
                    &Response {
                        cursor: None,
                        error: Some(error.to_string()),
                    },
                    &mut writer,
                )?;
                return Err(error);
            }
        }
    }
    Ok(())
}

struct Control {
    process: Process,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
}

impl Control {
    fn command(&mut self, cmd: &str) -> Result<Vec<String>> {
        writeln!(self.input, "{cmd}")?;
        self.input.flush()?;
        self.response()
    }

    fn response(&mut self) -> Result<Vec<String>> {
        let mut inside = false;
        let mut result = Vec::new();
        let start = Instant::now();
        loop {
            if start.elapsed() > DEADLINE {
                return Err("tmux control timed out".into());
            }
            if self.output.buffer().is_empty()
                && !poll(self.output.get_ref(), Duration::from_millis(20))?
            {
                continue;
            }
            let mut line = String::new();
            if self.output.read_line(&mut line)? == 0 {
                return Err(
                    format!("tmux control exited: {:?}", self.process.child.try_wait()?).into(),
                );
            }
            let line = line.strip_suffix('\n').unwrap_or(&line).to_owned();
            if line.starts_with("%begin ") {
                inside = true;
            } else if line.starts_with("%end ") && inside {
                return Ok(result);
            } else if line.starts_with("%error ") && inside {
                return Err(format!("tmux control: {result:?}").into());
            } else if inside {
                result.push(line);
            }
        }
    }
}

struct Server {
    socket: PathBuf,
    config: PathBuf,
    identity: Option<(u32, String)>,
}

impl Drop for Server {
    fn drop(&mut self) {
        // The exact socket path was reserved under our owner-only mktemp directory before the client started.
        // Even if startup fails before obtaining a server PID, that private socket still belongs to this attempt.
        let owned = self.identity.as_ref().map_or_else(
            || self.socket.exists(),
            |(pid, at)| isolation::start(*pid).is_ok_and(|now| now == *at),
        );
        if owned {
            let _ = Command::new("tmux")
                .arg("-S")
                .arg(&self.socket)
                .arg("-f")
                .arg(&self.config)
                .arg("kill-server")
                .output();
        }
    }
}

pub struct Transport {
    // Drop in this order: close probe/control, kill private tmux, client, sshd, reader, then owned directory.
    conn: BufReader<UnixStream>,
    control: Option<Control>,
    server: Option<Server>,
    client: Process,
    sshd: Option<Process>,
    pty: Pty,
    temp: Temp,
    stop: Arc<AtomicBool>,
    /// The pane's cursor at the last BARRIER, to which tmux returns the outer one behind it.
    cursor: [u16; 2],
}

impl Transport {
    /// `exe` is this executable: in the pane it is the probe.
    pub fn new(
        path: &str,
        exe: &Path,
        root: &Path,
        out: &Path,
        stop: Arc<AtomicBool>,
    ) -> Result<Self> {
        let temp = Temp::new(out.parent().ok_or("output parent")?)?;
        writeln!(
            std::io::stderr(),
            "owned infrastructure directory: {}",
            temp.path.display()
        )?;
        let socket = temp.path.join("probe.sock");
        let listener = UnixListener::bind(&socket)?;
        listener.set_nonblocking(true)?;
        let program = format!(
            "exec env -u TMUX LC_ALL=C.UTF-8 {} probe {}",
            isolation::quote(exe),
            isolation::quote(&socket)
        );
        let is_tmux = path == "tmux" || path == "ssh-tmux";
        let is_ssh = path == "ssh" || path == "ssh-tmux";
        let pty = Pty::new()?;
        let mut command = pty.command()?;
        let mut sshd = None;
        let config = temp.path.join("tmux.conf");
        let tmux_socket = temp.path.join("tmux.sock");
        fs::write(&config, TMUX_CONFIG)?;
        fs::write(
            temp.path.join("socket.owner.json"),
            serde_json::to_vec(&serde_json::json!({
                "socket":tmux_socket,"creator_pid":std::process::id(),"creator_start":isolation::start(std::process::id())?
            }))?,
        )?;
        let mut server = is_tmux.then(|| Server {
            socket: tmux_socket.clone(),
            config: config.clone(),
            identity: None,
        });
        let tmux = format!(
            "exec tmux -S {} -f {} new-session -s width -x {COLS} -y {ROWS} {}",
            isolation::quote(&tmux_socket),
            isolation::quote(&config),
            isolation::quote(&program)
        );
        if is_ssh {
            let port = TcpListener::bind("127.0.0.1:0")?.local_addr()?.port();
            for key in ["host", "user"] {
                isolation::output(
                    Command::new("ssh-keygen")
                        .args(["-q", "-t", "ed25519", "-N", "", "-f"])
                        .arg(temp.path.join(key)),
                )?;
            }
            let infra = isolation::test_infra(root)?;
            let infra = &infra["test_sshd"];
            let sshd_path = infra["sshd"]["path"].as_str().ok_or("missing test sshd")?;
            if isolation::digest(Path::new(sshd_path))?
                != infra["sshd"]["sha256"]
                    .as_str()
                    .ok_or("missing test sshd digest")?
            {
                return Err("test sshd digest differs from infrastructure registration".into());
            }
            let mut session_path = None;
            let mut auth_path = None;
            for (key, slot) in [
                ("sshd_session", &mut session_path),
                ("sshd_auth", &mut auth_path),
            ] {
                if let Some(path) = infra[key]["path"].as_str() {
                    if isolation::digest(Path::new(path))?
                        != infra[key]["sha256"]
                            .as_str()
                            .ok_or("missing sshd helper digest")?
                    {
                        return Err("test sshd helper digest differs".into());
                    }
                    *slot = Some(path);
                }
            }
            let sshd_config = hoh_terminal_width::sshd_config(
                port,
                &temp.path.join("host").display().to_string(),
                &temp.path.join("sshd.pid").display().to_string(),
                &temp.path.join("user.pub").display().to_string(),
                session_path,
                auth_path,
            );
            let cfg = temp.path.join("sshd.conf");
            fs::write(&cfg, sshd_config)?;
            let child = Command::new(sshd_path)
                .args(["-D", "-e", "-f"])
                .arg(&cfg)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(File::create(temp.path.join("sshd.log"))?)
                .spawn()?;
            sshd = Some(Process::new(child, &temp.path, "sshd")?);
            let start = Instant::now();
            loop {
                isolation::interrupted(&stop)?;
                if TcpStream::connect((std::net::Ipv4Addr::LOCALHOST, port)).is_ok() {
                    break;
                }
                if start.elapsed() > DEADLINE {
                    return Err(format!(
                        "test sshd did not listen: {}",
                        fs::read_to_string(temp.path.join("sshd.log"))?
                    )
                    .into());
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            let public = fs::read_to_string(temp.path.join("host.pub"))?;
            fs::write(
                temp.path.join("known_hosts"),
                format!("[127.0.0.1]:{port} {public}"),
            )?;
            command
                .args([
                    "ssh",
                    "-F",
                    "/dev/null",
                    "-tt",
                    "-o",
                    "BatchMode=yes",
                    "-o",
                    "ObscureKeystrokeTiming=no",
                    "-o",
                    "IdentityAgent=none",
                    "-o",
                    "IdentitiesOnly=yes",
                    "-o",
                    "GlobalKnownHostsFile=/dev/null",
                    "-o",
                    "StrictHostKeyChecking=yes",
                    "-o",
                    "LogLevel=ERROR",
                ])
                .arg("-o")
                .arg(format!(
                    "UserKnownHostsFile={}",
                    temp.path.join("known_hosts").display()
                ))
                .arg("-i")
                .arg(temp.path.join("user"))
                .arg("-p")
                .arg(port.to_string())
                .arg("127.0.0.1")
                .arg(format!(
                    "exec env TERM=xterm-256color LC_ALL=C.UTF-8 /bin/sh -c {}",
                    isolation::quote(if is_tmux { &tmux } else { &program })
                ));
        } else {
            command.args(["/bin/sh", "-c"]).arg(&tmux);
        }
        let client = Process::new(command.spawn()?, &temp.path, "client")?;
        let start = Instant::now();
        let conn = loop {
            isolation::interrupted(&stop)?;
            if let Ok((conn, _)) = listener.accept() {
                break conn;
            }
            if start.elapsed() > DEADLINE {
                let (_, wire) = pty.snapshot(&[])?;
                return Err(format!(
                    "{path} probe connection timed out; outer bytes: {}",
                    String::from_utf8_lossy(&wire)
                )
                .into());
            }
            std::thread::sleep(Duration::from_millis(1));
        };
        conn.set_read_timeout(Some(DEADLINE))?;
        conn.set_write_timeout(Some(DEADLINE))?;
        let attached = Instant::now();
        let mut control = None;
        if let Some(server) = &mut server {
            let pid: u32 = isolation::string(
                Command::new("tmux")
                    .arg("-S")
                    .arg(&tmux_socket)
                    .arg("-f")
                    .arg(&config)
                    .args(["display-message", "-p", "#{pid}"]),
            )?
            .parse()?;
            let started = isolation::start(pid)?;
            fs::write(
                temp.path.join("tmux.owner.json"),
                serde_json::to_vec(
                    &serde_json::json!({"pid":pid,"start":started,"socket":tmux_socket}),
                )?,
            )?;
            server.identity = Some((pid, started));
            let mut child = Command::new("tmux")
                .arg("-S")
                .arg(&tmux_socket)
                .arg("-f")
                .arg(&config)
                .args([
                    "-C",
                    "attach-session",
                    "-t",
                    "width",
                    "-f",
                    "no-output,ignore-size",
                ])
                .env("LC_ALL", "C.UTF-8")
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(File::create(temp.path.join("control.log"))?)
                .spawn()?;
            let input = child.stdin.take().ok_or("tmux control stdin")?;
            let output = BufReader::new(child.stdout.take().ok_or("tmux control stdout")?);
            let mut value = Control {
                process: Process::new(child, &temp.path, "control")?,
                input,
                output,
            };
            value.response()?;
            value.command("refresh-client -C 128x8")?;
            control = Some(value);
            while attached.elapsed() < UNANSWERED {
                isolation::interrupted(&stop)?;
                std::thread::sleep(Duration::from_millis(20));
            }
        }
        let mut transport = Self {
            conn: BufReader::new(conn),
            control,
            server,
            client,
            sshd,
            pty,
            temp,
            stop,
            cursor: [0, 0],
        };
        if transport.control.is_some() {
            // Bytes of the attachment, its own redraw among them, belong to no item: the first one begins behind a BARRIER
            // like every other.
            let (_, attachment) = transport.barrier(&[])?;
            fs::write(out.join("attach.bytes"), attachment)?;
        }
        Ok(transport)
    }

    /// The outer screen once all that tmux had to draw is drawn, and the bytes up to there.
    fn barrier(&mut self, item: &[u32]) -> Result<(Screen, Vec<u8>)> {
        self.request(passthrough(BARRIER), false, Vec::new())?;
        self.pty.look(BARRIER, item, &self.stop)
    }

    /// The end of a run: the terminal and the pane still have the size every stage was measured in. Asked once, as a stage
    /// in which tmux drew them in another size has failed already.
    pub fn finish(&mut self) -> Result {
        if let Some(control) = &mut self.control {
            let terminals = control.command(
                "list-clients -F '#{client_width}x#{client_height}' -f '#{!=:#{client_control_mode},1}'",
            )?;
            let panes =
                control.command("list-panes -s -t width -F '#{pane_width}x#{pane_height}'")?;
            let size = [format!("{COLS}x{ROWS}")];
            if terminals != size || panes != size {
                return Err(format!(
                    "one terminal and one pane of {size:?} were measured; at the end tmux has the terminals {terminals:?} and the panes {panes:?}"
                )
                .into());
            }
        }
        Ok(())
    }

    fn request(&mut self, bytes: Vec<u8>, query: bool, then: Vec<u8>) -> Result<Option<[u16; 2]>> {
        isolation::interrupted(&self.stop)?;
        write_json(
            &Request {
                bytes,
                query,
                then,
                stop: false,
            },
            self.conn.get_mut(),
        )?;
        let mut line = String::new();
        self.conn.read_line(&mut line)?;
        let response: Response = serde_json::from_str(&line)?;
        if let Some(error) = response.error {
            return Err(error.into());
        }
        Ok(response.cursor)
    }

    fn stage(&mut self, item: &[u32], asked: &Asked) -> Result<(Stage, Vec<u8>)> {
        let then = match &self.control {
            Some(_) => passthrough(LOOK),
            None => Vec::new(),
        };
        let dsr = self.request(asked.bytes.clone(), true, then)?;
        let mut live = None;
        let mut pane = None;
        let mut redrawn = None;
        let mut wire = Vec::new();
        if let Some(control) = &mut self.control {
            // What a user sees while an application draws: nothing has asked tmux to draw anything again.
            let (seen, raw) = self.pty.look(LOOK, item, &self.stop)?;
            live = Some(seen);
            let coordinates = control.command("display-message -p -t width:0.0 '#{pane_top} #{pane_left} #{cursor_y} #{cursor_x}'")?;
            let coords = coordinates
                .first()
                .ok_or("no tmux coordinates")?
                .split_whitespace()
                .map(str::parse::<u16>)
                .collect::<std::result::Result<Vec<_>, _>>()?;
            if coords.len() != 4 {
                return Err("invalid tmux coordinates".into());
            }
            let rows = control.command("capture-pane -p -N -t width:0.0")?;
            pane = Some(Pane {
                origin: [coords[0], coords[1]],
                cursor: [coords[2], coords[3]],
                rows: rows.iter().map(|row| terminal::encode(row, item)).collect(),
            });
            let from = self.cursor;
            self.cursor = [coords[0] + coords[2], coords[1] + coords[3]];
            drawn_only(&raw, asked, from, self.cursor)?;
            wire = raw;
            // Control command completion happens before the next probe command reaches the pane. A full refresh
            // queued by the command is emitted before the subsequent passthrough marker; never wait for equality.
            let clients = control
                .command("list-clients -F '#{client_tty}' -f '#{!=:#{client_control_mode},1}'")?;
            let tty = clients.first().ok_or("no attached tmux terminal")?;
            control.command(&format!("refresh-client -t {}", isolation::quote(tty)))?;
            let (seen, raw) = self.barrier(item)?;
            redrawn_once(&raw, asked, self.cursor)?;
            redrawn = Some((seen, raw));
        }
        let (outer, raw) = match redrawn {
            Some(seen) => seen,
            None => self.pty.snapshot(item)?,
        };
        wire.extend(raw);
        let live = live
            .zip(pane.as_ref())
            .and_then(|(live, pane)| live_differs(&live, &outer, pane).then_some(live));
        Ok((
            Stage {
                outer,
                live,
                pane,
                dsr,
            },
            wire,
        ))
    }

    pub fn measure(&mut self, item: &[u32]) -> Result<(Observation, Vec<Vec<u8>>)> {
        let mut cases = Vec::new();
        let mut wire = Vec::new();
        for (start, copies, bytes) in terminal::setups(item)? {
            let mut asked = Asked {
                bytes,
                start: start[1],
                copies,
            };
            let (before_ruler, raw) = self.stage(item, &asked)?;
            wire.push(raw);
            asked.bytes = RULER.as_bytes().to_vec();
            let (after_ruler, raw) = self.stage(item, &asked)?;
            wire.push(raw);
            cases.push(terminal::Case {
                start,
                copies,
                before_ruler,
                after_ruler,
            });
        }
        Ok((terminal::classify(cases, item)?, wire))
    }
}

impl Drop for Transport {
    fn drop(&mut self) {
        let _ = write_json(
            &Request {
                bytes: Vec::new(),
                query: false,
                then: Vec::new(),
                stop: true,
            },
            self.conn.get_mut(),
        );
        // Normal probe exit restores the application PTY before the wrapper exits. The private server guard is
        // also retained through every error; all registered Child handles are reaped before Temp removes files.
        let _ = (&self.server, &self.client, &self.sshd, &self.temp);
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    /// What a test does to one stage of a measurement, from between the measurer and its probe.
    #[derive(Clone, Copy)]
    enum Fault {
        No,
        /// Bytes for the outer terminal between the pane's reply and LOOK.
        Drawn(&'static str),
        /// A BARRIER directly behind LOOK, in front of tmux's redraw.
        Early,
        /// The window smaller and back, between LOOK and the redraw.
        Resized,
    }

    /// The measurer as an executable, built beside the one that runs this test: a test executable is no probe.
    fn measurer() -> Result<PathBuf> {
        let profile = if cfg!(debug_assertions) {
            "dev"
        } else {
            "release"
        };
        let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
        isolation::output(
            Command::new(cargo)
                .args([
                    "build",
                    "--locked",
                    "--offline",
                    "--example",
                    "terminal-width",
                ])
                .args(["--profile", profile])
                .current_dir(env!("CARGO_MANIFEST_DIR")),
        )?;
        Ok(std::env::current_exe()?.with_file_name("terminal-width"))
    }

    /// `item` measured on a private tmux with a `fault` in one `stage`, counted from 0 over both repetitions.
    fn faulty(item: &[u32], stage: usize, fault: Fault) -> Result<Vec<Observation>> {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let exe = measurer()?;
        let own = Temp::new(&root)?;
        let stop = Arc::new(AtomicBool::new(false));
        let mut transport = Transport::new("tmux", &exe, &root, &own.path, stop)?;
        let (ours, theirs) = UnixStream::pair()?;
        let probe = std::mem::replace(&mut transport.conn, BufReader::new(ours));
        let tmux = transport.temp.path.join("tmux.sock");
        let relay = std::thread::spawn(move || {
            relay(BufReader::new(theirs), probe, &tmux, stage, fault).map_err(|e| e.to_string())
        });
        let seen = (|| {
            let seen = [transport.measure(item)?.0, transport.measure(item)?.0];
            transport.finish()?;
            Ok(seen.into())
        })();
        drop(transport);
        relay.join().map_err(|_| "the relay panicked")??;
        seen
    }

    /// Hands on what the measurer asks and what its probe answers, until the measurer is done.
    fn relay(
        mut measurer: BufReader<UnixStream>,
        mut probe: BufReader<UnixStream>,
        tmux: &Path,
        stage: usize,
        fault: Fault,
    ) -> Result {
        let mut stages = 0;
        loop {
            let mut line = String::new();
            measurer.read_line(&mut line)?;
            let mut request: Request = serde_json::from_str(&line)?;
            let mut look = Vec::new();
            let now = request.query && stages == stage;
            stages += usize::from(request.query);
            if now && let Fault::Drawn(bytes) = fault {
                let bytes = bytes.replace('\x1b', "\x1b\x1b");
                let drawn = format!("\x1bPtmux;{bytes}\x1b\\").into_bytes();
                look = std::mem::replace(&mut request.then, drawn);
            }
            if now && let Fault::Early = fault {
                request.then.extend(passthrough(BARRIER));
            }
            write_json(&request, probe.get_mut())?;
            if request.stop {
                return Ok(());
            }
            let mut answer = String::new();
            probe.read_line(&mut answer)?;
            if !look.is_empty() {
                // tmux puts its cursor back behind the bytes it passed on, once nothing more to pass on follows at once.
                std::thread::sleep(Duration::from_millis(100));
                request.bytes = look;
                request.query = false;
                write_json(&request, probe.get_mut())?;
                probe.read_line(&mut String::new())?;
            }
            if now && let Fault::Resized = fault {
                for [x, y] in [["126", "7"], ["128", "8"]] {
                    let resize = ["resize-window", "-t", "width", "-x", x, "-y", y];
                    isolation::output(Command::new("tmux").arg("-S").arg(tmux).args(resize))?;
                    // Time for tmux to draw it: two sizes in one turn of its loop are none.
                    std::thread::sleep(Duration::from_millis(100));
                }
            }
            measurer.get_mut().write_all(answer.as_bytes())?;
        }
    }

    /// T07S4-R-200, the reviewer's repair on the real tmux: the row drawn once more in front of LOOK hides that tmux's own
    /// drawing had shifted it. Without the fault the same item is found shifted.
    #[test]
    #[ignore = "starts a private tmux 3.6 server; run it in the machine test slot"]
    fn t07s4_a_repaint_in_front_of_look_fails_its_stage() {
        let pointing = [0x261d, 0xfe0f];
        for observation in faulty(&pointing, 2, Fault::No).unwrap() {
            assert_eq!(observation.unsafe_reasons, ["live-outer-drift"]);
        }
        let repaint = Fault::Drawn("\x1b[2;5HL\u{261d}\u{fe0f}");
        let said = faulty(&pointing, 2, repaint).err().map(|e| e.to_string());
        assert!(
            said.as_ref()
                .is_some_and(|e| e.contains("tmux drew by itself during a stage")),
            "{said:?}"
        );
    }

    /// T07S4-R-201 and R-203 on the real tmux: a marker in front of the redraw of the very last stage, behind which no other
    /// stage would find the one that is left over, and a window that was smaller for a moment behind LOOK.
    #[test]
    #[ignore = "starts a private tmux 3.6 server; run it in the machine test slot"]
    fn t07s4_anything_but_one_redraw_behind_look_fails_its_stage() {
        let mut unseen = Vec::new();
        for (name, stage, fault) in [
            ("a marker too early", 15, Fault::Early),
            ("a smaller window for a moment", 2, Fault::Resized),
        ] {
            let said = faulty(&[0x4e00], stage, fault).err().map(|e| e.to_string());
            let noticed = "tmux drew by itself during a stage";
            if !said.as_ref().is_some_and(|e| e.contains(noticed)) {
                unseen.push(format!("{name}: {said:?}"));
            }
        }
        assert_eq!(unseen, Vec::<String>::new());
    }

    /// What tmux sends behind a marker it passed on, up to the address.
    const RESET: &str = "\x1b(B\x1b[m\x1b[?12l\x1b[?25h\x1b[?1006l\x1b[?1000l\x1b[?1002l\x1b[?1003l\x1b[1;1H\x1b[1;8r";

    /// T07S4-R-101, the reviewer's replay: the bytes of one stage behind the left neighbour as two raw reports of tmux 3.6
    /// have them (2026-12-23), up to the cursor's return behind the second marker, in two reads that part at every byte.
    /// Both looks are the screens at their markers, and what is behind the second marker is not of this stage.
    #[test]
    fn t07s4_both_looks_are_the_screens_at_their_markers_wherever_a_read_ends() {
        let mut wrong = Vec::new();
        for (drawn, item, live) in [
            ("L\u{4e00}", &[0x4e00][..], [1, 7]),
            (
                "L\u{261d}\x08\x08\u{261d}\u{fe0f}",
                &[0x261d, 0xfe0f][..],
                [1, 6],
            ),
        ] {
            let text = terminal::text(item).unwrap();
            let first = format!("\x1b[H\x1b[J\x1b[2;5H{drawn}\x1b[998n");
            let rows = "\x1b[K\r\n".repeat(6);
            let second = format!(
                "{RESET}\x1b[2;8H\x1b[?25l\x1b[H\x1b[K\x1b[2;4H\x1b[1K\x1b[CL{text}{rows}\x1b[K\x1b[?12l\x1b[?25h\x1b[2;8H\x1b[999n"
            );
            let behind = format!("{RESET}\x1b[2;8H");
            let whole = format!("{first}{second}{behind}").into_bytes();
            for end in 0..=whole.len() {
                let mut outer = Outer::new().unwrap();
                let mut looks = Vec::new();
                for read in [&whole[..end], &whole[end..]] {
                    outer.read(read);
                    while let Some(marker) = [LOOK, BARRIER].get(looks.len())
                        && let Some((screen, wire)) = outer.at(*marker).unwrap()
                    {
                        let cursor = terminal::screen(&screen, item).cursor;
                        looks.push((cursor, String::from_utf8(wire).unwrap()));
                    }
                }
                let want = [(live, first.clone()), ([1, 7], second.clone())];
                if looks != want || outer.wire != behind.as_bytes() {
                    let seen: Vec<_> = looks.iter().map(|(at, wire)| (at, wire.len())).collect();
                    wrong.push(format!("{text} read to {end} of {}: {seen:?}", whole.len()));
                }
            }
        }
        assert_eq!(wrong, Vec::<String>::new());
    }
}
