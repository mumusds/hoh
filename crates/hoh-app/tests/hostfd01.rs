//! The product's host keeps no descriptor its starter happened to hold (HOSTFD-01, DC-HOSTFD01; REQ-036): a host outlives
//! the client that starts it, so a lock or a pipe of the client's shell that the host kept would stay held for the host's
//! whole life. What the host opens itself, its installation's lock first (ADR-023 design correction 2), it keeps.

// No SQLite outside hoh-core::persistence (AC-062-05; see clippy.toml), and no unsafe code (no FFI way around it).
#![forbid(clippy::disallowed_methods)]
#![forbid(unsafe_code)]

mod installed;

use rustix::fs::{FlockOperation, flock};
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

const HOH: &str = env!("CARGO_BIN_EXE_hoh");

/// A command of the client that starts the project's host and ends while the host runs on.
const DETACH: [&str; 5] = ["-p", "x", "--detach", "--output", "json"];

/// The fake `codex`, `claude` and `pi`, first on PATH: an agent installed on this machine is never the one looked at.
const FAKE_AGENT: &str = "#!/bin/sh\necho 'fake agent 0.0.0 (hoh hostfd01 tests)'\n";

/// A project with a home and fake agents of its own. Its host is stopped when this is dropped.
struct Env {
    dir: tempfile::TempDir,
}

impl Env {
    fn new() -> R<Env> {
        let dir = tempfile::Builder::new().prefix("hoh").tempdir()?;
        for made in ["p", "home", "agents"] {
            std::fs::create_dir(dir.path().join(made))?;
        }
        for agent in ["codex", "claude", "pi"] {
            installed::script(&dir.path().join("agents").join(agent), FAKE_AGENT)?;
        }
        Ok(Env { dir })
    }

    fn project(&self) -> PathBuf {
        self.dir.path().join("p")
    }

    /// `program` in the project, with nothing of this test's environment: no systemd user manager either, so a client
    /// starts its host directly.
    fn command(&self, program: impl AsRef<OsStr>) -> Command {
        let mut path = self.dir.path().join("agents").into_os_string();
        path.push(":");
        path.push(std::env::var_os("PATH").unwrap_or_default());
        let mut command = Command::new(program);
        command
            .current_dir(self.project())
            .env_clear()
            .env("HOME", self.dir.path().join("home"))
            .env("PATH", path)
            .stdin(Stdio::null());
        command
    }

    /// `sh -c <script>`, its `$1` being `first` and the rest of its arguments `rest`.
    fn shell(&self, script: &str, first: &OsStr, rest: &[&OsStr]) -> Command {
        let mut command = self.command("sh");
        command.args(["-c", script, "sh"]).arg(first).args(rest);
        command
    }

    /// The project's host: the one process running for it, and the one `.hoh/host.json` names.
    fn host(&self) -> R<u32> {
        let json: serde_json::Value =
            serde_json::from_slice(&std::fs::read(self.project().join(".hoh/host.json"))?)?;
        let running = hosts_of(&self.project())?;
        match running[..] {
            [pid] if json["pid"] == pid => Ok(pid),
            _ => Err(format!("host.json names {}, running: {running:?}", json["pid"]).into()),
        }
    }
}

impl Drop for Env {
    /// SIGTERM to the project's host, SIGKILL after 10 s. The project's path is this test's own, so is the host.
    fn drop(&mut self) {
        let end = Instant::now() + Duration::from_secs(10);
        let mut signal = rustix::process::Signal::TERM;
        loop {
            let running = hosts_of(&self.project()).unwrap_or_default();
            for pid in &running {
                if let Some(pid) = i32::try_from(*pid)
                    .ok()
                    .and_then(rustix::process::Pid::from_raw)
                {
                    let _ = rustix::process::kill_process(pid, signal);
                }
            }
            if running.is_empty() || signal == rustix::process::Signal::KILL {
                return;
            }
            while Instant::now() < end
                && hosts_of(&self.project()).is_ok_and(|left| !left.is_empty())
            {
                std::thread::sleep(Duration::from_millis(50));
            }
            signal = rustix::process::Signal::KILL;
        }
    }
}

/// The `<hoh> __host <project>` processes, whichever hoh they run (`identity::running_with`).
fn hosts_of(project: &Path) -> R<Vec<u32>> {
    let project = project.as_os_str().as_encoded_bytes();
    Ok(hoh_agents::identity::running_with(|cmdline| {
        let args: Vec<&[u8]> = cmdline.split(|b| *b == 0).collect();
        args.get(1) == Some(&&b"__host"[..]) && args.get(2) == Some(&project)
    })?)
}

/// What each descriptor of process `pid` is open on that `is` picks: `<number> -> <its /proc link>`.
fn open_on(pid: u32, is: impl Fn(&Path) -> bool) -> R<Vec<String>> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(format!("/proc/{pid}/fd"))? {
        let entry = entry?;
        // One closed since it was listed is open on nothing.
        if let Ok(link) = std::fs::read_link(entry.path())
            && is(&link)
        {
            found.push(format!(
                "{} -> {}",
                entry.file_name().to_string_lossy(),
                link.display()
            ));
        }
    }
    Ok(found)
}

/// Client command `DETACH` of `program`, as a shell's arguments.
fn detach(program: &OsStr) -> Vec<&OsStr> {
    let mut args = vec![program];
    args.extend(DETACH.map(OsStr::new));
    args
}

#[test]
fn test_hostfd01_a_lock_the_clients_shell_held_is_free_while_the_host_lives() -> R {
    // H4 (a): `flock F hoh ...`, as a user or a script writes it.
    let env = Env::new()?;
    let file = env.dir.path().join("lock");
    let out = env
        .shell(
            r#"exec 9>"$1" && flock -n 9 && shift && "$@""#,
            file.as_os_str(),
            &detach(HOH.as_ref()),
        )
        .output()?;
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    // The shell and the client have ended; the host is ready and runs on.
    let host = env.host()?;
    let path = std::fs::canonicalize(&file)?;
    let kept = open_on(host, |link| link == path)?;
    let taken = flock(
        std::fs::File::open(&file)?,
        FlockOperation::NonBlockingLockExclusive,
    );
    assert!(
        taken.is_ok() && kept.is_empty(),
        "the shell's lock after the shell and the client ended: {taken:?}; host {host} has it open: {kept:?}"
    );
    assert_eq!(env.host()?, host, "the host did not run on");
    Ok(())
}

#[test]
fn test_hostfd01_a_pipe_the_clients_shell_had_open_ends_while_the_host_lives() -> R {
    // H4 (b): descriptor 3, the lowest one that can be inherited; a reader waits for the pipe's end.
    let env = Env::new()?;
    let (read, write) = std::io::pipe()?;
    let out = {
        let mut shell = env.shell(
            r#"exec 3>&1 >"$1" && shift && "$@""#,
            OsStr::new("/dev/null"),
            &detach(HOH.as_ref()),
        );
        // The write end goes with this command, its only copy in this process.
        shell.stdout(write).output()?
    };
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let host = env.host()?;
    let ended = rustix::event::poll(
        &mut [rustix::event::PollFd::new(
            &read,
            rustix::event::PollFlags::IN,
        )],
        Some(&rustix::event::Timespec {
            tv_sec: 10,
            tv_nsec: 0,
        }),
    )? == 1;
    let pipe = std::fs::read_link(format!(
        "/proc/self/fd/{}",
        std::os::fd::AsRawFd::as_raw_fd(&read)
    ))?;
    let kept = open_on(host, |link| link == pipe)?;
    assert!(
        ended && kept.is_empty(),
        "the pipe's end came in 10 s: {ended}; host {host} has it open: {kept:?}"
    );
    // The end, not data: nothing writes to it.
    assert_eq!(std::io::Read::read(&mut &read, &mut [0; 1])?, 0);
    assert_eq!(env.host()?, host, "the host did not run on");
    Ok(())
}

#[test]
fn test_hostfd01_an_installed_host_holds_its_installation() -> R {
    // H4 (c): what the host opened itself stays. ADR-023 design correction 2: an installed hoh holds `<root>/.lock`
    // shared until it ends, the host included, so the uninstall's exclusive lock is refused.
    let env = Env::new()?;
    let root = env.dir.path().join("hoh");
    let program = root.join("versions/v/bin/hoh");
    std::fs::create_dir_all(root.join("versions/v/bin"))?;
    installed::executable(&program, &[Path::new(HOH)])?;
    std::fs::write(root.join(".lock"), "")?;
    let out = env.command(&program).args(DETACH).output()?;
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let host = env.host()?;
    let lock = std::fs::canonicalize(root.join(".lock"))?;
    let held = open_on(host, |link| link == lock)?;
    let taken = flock(
        std::fs::File::open(&lock)?,
        FlockOperation::NonBlockingLockExclusive,
    );
    assert!(
        held.len() == 1 && taken == Err(rustix::io::Errno::WOULDBLOCK),
        "host {host} has its installation's lock open: {held:?}; an exclusive lock: {taken:?}"
    );
    Ok(())
}

/// `tests/support/close_fault.c` built into `dir`. A test artefact, not part of the product.
fn close_fault_shim(dir: &Path) -> R<PathBuf> {
    let so = dir.join("close_fault.so");
    let out = Command::new("cc")
        .args(["-shared", "-fPIC", "-O1", "-Wall", "-Werror", "-o"])
        .arg(&so)
        .arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/support/close_fault.c"
        ))
        .arg("-ldl")
        .output()?;
    if !out.status.success() {
        return Err(format!("cc close_fault.c: {}", String::from_utf8_lossy(&out.stderr)).into());
    }
    Ok(so)
}

#[test]
fn test_hostfd01_what_the_host_could_not_close_is_one_line_of_its_log() -> R {
    // H3: the host starts whatever the kernel says, and tells its log, not its starter's stderr (a start error there).
    // A descriptor said to be closed already is one only for the listing's own.
    let cases = [
        ("HOSTFD01_CLOSE", rustix::io::Errno::IO, "9 (EIO: "),
        ("HOSTFD01_CLOSE", rustix::io::Errno::BADF, "9 (EBADF: "),
        (
            "HOSTFD01_LIST",
            rustix::io::Errno::ACCESS,
            "cannot list /proc/self/fd: ",
        ),
    ];
    for (fault, errno, why) in cases {
        let env = Env::new()?;
        let shim = close_fault_shim(env.dir.path())?;
        let file = env.dir.path().join("inherited");
        let said = env.dir.path().join("stderr");
        let project = env.project();
        let mut host = env
            .shell(
                r#"exec 9>"$1" && shift && exec env "$@""#,
                file.as_os_str(),
                &[
                    format!("LD_PRELOAD={}", shim.display()).as_ref(),
                    format!("{fault}={}", errno.raw_os_error()).as_ref(),
                    HOH.as_ref(),
                    "__host".as_ref(),
                    project.as_os_str(),
                ],
            )
            .stdout(Stdio::null())
            .stderr(std::fs::File::create(&said)?)
            .spawn()?;
        let end = Instant::now() + Duration::from_secs(30);
        let log = loop {
            if let Some(status) = host.try_wait()? {
                let said = std::fs::read_to_string(&said)?;
                return Err(format!("{fault} {errno:?}: the host ended: {status}: {said}").into());
            }
            // The line is the first thing a ready host logs; its absence shows only at the end.
            let log = std::fs::read_to_string(project.join(".hoh/host.log")).unwrap_or_default();
            if log.contains("inherited") || Instant::now() > end {
                break log;
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        let lines: Vec<&str> = log.lines().filter(|l| l.contains("inherited")).collect();
        assert!(
            matches!(lines[..], [line] if line.starts_with("hoh host: ") && line.contains(why)),
            "{fault} {errno:?}: host.log: {log:?}"
        );
        assert_eq!(env.host()?, host.id());
        let path = std::fs::canonicalize(&file)?;
        assert_eq!(open_on(host.id(), |link| link == path)?.len(), 1);
        assert_eq!(std::fs::read_to_string(&said)?, "", "{fault} {errno:?}");
        drop(env);
        host.wait()?;
    }
    Ok(())
}
