//! Loopback SSH and a private tmux server. The probe emits bytes in its application PTY and reads DSR there.
use crate::Result;
use crate::isolation::{self, Process, Temp};
use crate::terminal::{self, COLS, Observation, Pane, ROWS, RULER, Replies, Stage};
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

pub const TMUX_CONFIG: &str = "set -g status off\nset -g default-terminal tmux-256color\nset -g history-limit 0\nset -g escape-time 0\nset -g allow-passthrough on\nset -g set-titles off\nset -g automatic-rename off\nset -g focus-events off\nset -g mouse off\nset -g remain-on-exit off\nset -g exit-empty on\nset -g default-shell /bin/sh\nset -g update-environment ''\n";
const DEADLINE: Duration = Duration::from_secs(30);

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
        let state = Arc::new(Mutex::new(Outer {
            parser: terminal::parser()?,
            wire: Vec::new(),
            error: None,
        }));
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
                    state.wire.extend_from_slice(&bytes[..n]);
                    state.parser.process(&bytes[..n]);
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

    fn snapshot(&self, item: &[u32]) -> Result<(terminal::Screen, Vec<u8>)> {
        let mut state = self.state.lock().map_err(|_| "outer lock poisoned")?;
        if let Some(error) = &state.error {
            return Err(format!("outer PTY: {error}").into());
        }
        Ok((
            terminal::screen(state.parser.screen(), item),
            std::mem::take(&mut state.wire),
        ))
    }

    fn marker(&self) -> Result<u64> {
        Ok(self
            .state
            .lock()
            .map_err(|_| "outer lock poisoned")?
            .parser
            .callbacks()
            .marker)
    }

    fn wait_marker(&self, previous: u64, stop: &Arc<AtomicBool>) -> Result {
        let start = Instant::now();
        while self.marker()? == previous {
            isolation::interrupted(stop)?;
            if start.elapsed() > DEADLINE {
                return Err("outer tmux output barrier timed out".into());
            }
            std::thread::yield_now();
        }
        Ok(())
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
}

impl Transport {
    pub fn new(path: &str, root: &Path, stop: Arc<AtomicBool>) -> Result<Self> {
        let temp = Temp::new()?;
        writeln!(
            std::io::stderr(),
            "owned infrastructure directory: {}",
            temp.path.display()
        )?;
        let socket = temp.path.join("probe.sock");
        let listener = UnixListener::bind(&socket)?;
        listener.set_nonblocking(true)?;
        let exe = std::env::current_exe()?;
        let program = format!(
            "exec env -u TMUX LC_ALL=C.UTF-8 {} probe {}",
            isolation::quote(&exe),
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
            let infra: serde_json::Value =
                serde_json::from_slice(&fs::read(root.join(".hoh-dev/test-infra.json"))?)?;
            let infra = &infra["test_sshd"];
            let sshd_path = infra["sshd"]["path"].as_str().ok_or("missing test sshd")?;
            if isolation::digest(Path::new(sshd_path))?
                != infra["sshd"]["sha256"]
                    .as_str()
                    .ok_or("missing test sshd digest")?
            {
                return Err("test sshd digest differs from infrastructure registration".into());
            }
            let mut sshd_config = format!(
                "ListenAddress 127.0.0.1\nPort {port}\nHostKey {}\nPidFile {}\nAuthorizedKeysFile {}\nPasswordAuthentication no\nKbdInteractiveAuthentication no\nUsePAM no\nStrictModes no\nPermitUserRC no\nPermitUserEnvironment no\nPrintMotd no\nPrintLastLog no\nUseDNS no\nLogLevel ERROR\n",
                temp.path.join("host").display(),
                temp.path.join("sshd.pid").display(),
                temp.path.join("user.pub").display()
            );
            for (key, directive) in [
                ("sshd_session", "SshdSessionPath"),
                ("sshd_auth", "SshdAuthPath"),
            ] {
                if let Some(path) = infra[key]["path"].as_str() {
                    if isolation::digest(Path::new(path))?
                        != infra[key]["sha256"]
                            .as_str()
                            .ok_or("missing sshd helper digest")?
                    {
                        return Err("test sshd helper digest differs".into());
                    }
                    sshd_config.push_str(&format!("{directive} {path}\n"));
                }
            }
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
        }
        Ok(Self {
            conn: BufReader::new(conn),
            control,
            server,
            client,
            sshd,
            pty,
            temp,
            stop,
        })
    }

    fn request(&mut self, bytes: Vec<u8>, query: bool) -> Result<Option<[u16; 2]>> {
        isolation::interrupted(&self.stop)?;
        write_json(
            &Request {
                bytes,
                query,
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

    fn stage(&mut self, item: &[u32], bytes: Vec<u8>) -> Result<(Stage, Vec<u8>)> {
        let dsr = self.request(bytes, true)?;
        let mut pane = None;
        if let Some(control) = &mut self.control {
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
            // Control command completion happens before the next probe command reaches the pane. A full refresh
            // queued by the command is emitted before the subsequent passthrough marker; never wait for equality.
            let clients = control
                .command("list-clients -F '#{client_tty}' -f '#{!=:#{client_control_mode},1}'")?;
            let tty = clients.first().ok_or("no attached tmux terminal")?;
            control.command(&format!("refresh-client -t {}", isolation::quote(tty)))?;
            let marker = self.pty.marker()?;
            self.request(b"\x1bPtmux;\x1b\x1b[999n\x1b\\".to_vec(), false)?;
            self.pty.wait_marker(marker, &self.stop)?;
        }
        let (outer, wire) = self.pty.snapshot(item)?;
        Ok((Stage { outer, pane, dsr }, wire))
    }

    pub fn measure(&mut self, item: &[u32]) -> Result<(Observation, Vec<Vec<u8>>)> {
        let mut cases = Vec::new();
        let mut wire = Vec::new();
        for (start, copies, bytes) in terminal::setups(item)? {
            let (before_ruler, raw) = self.stage(item, bytes)?;
            wire.push(raw);
            let (after_ruler, raw) = self.stage(item, RULER.as_bytes().to_vec())?;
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
                stop: true,
            },
            self.conn.get_mut(),
        );
        // Normal probe exit restores the application PTY before the wrapper exits. The private server guard is
        // also retained through every error; all registered Child handles are reaped before Temp removes files.
        let _ = (&self.server, &self.client, &self.sshd, &self.temp);
    }
}
