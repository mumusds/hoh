//! T10-RSS (REQ-064, AC-064-02; docs/adr/ADR-016.md, 2026-12-25): the product's host runs with few malloc arenas,
//! however it was started. It runs itself again in its own place with glibc's limit in its environment, once, and
//! nothing else about its start changes; a limit the user set is kept, and what the host starts sees only the user's.

// No SQLite outside hoh-core::persistence (AC-062-05; see clippy.toml), and no unsafe code (no FFI way around it).
#![forbid(clippy::disallowed_methods)]
#![forbid(unsafe_code)]

mod installed;
mod pty;
mod world;

use rustix::process::{Pid, Signal, kill_process};
use serde_json::{Value, json};
use std::ffi::{OsStr, OsString};
use std::os::unix::ffi::OsStrExt as _;
use std::os::unix::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant};

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

const HOH: &str = env!("CARGO_BIN_EXE_hoh");
/// glibc's limit, and the host's mark beside one it set itself.
const LIMIT: &str = "MALLOC_ARENA_MAX";
const MARK: &str = "HOH_HOST_ARENAS";
/// The most a host's start may take on a busy machine.
const PATIENCE: Duration = Duration::from_secs(30);

/// A test's own directory with a home, a project and the shim every host here is started with.
struct Env {
    dir: tempfile::TempDir,
    project: PathBuf,
    shim: PathBuf,
}

impl Env {
    fn new() -> R<Env> {
        Env::named("p")
    }

    /// Its project's directory named `name`.
    fn named(name: &str) -> R<Env> {
        let dir = tempfile::Builder::new().prefix("hoh").tempdir()?;
        let project = dir.path().join(name);
        std::fs::create_dir(&project)?;
        std::fs::create_dir(dir.path().join("home"))?;
        let shim = dir.path().join("host_start.so");
        let out = Command::new("cc")
            .args(["-shared", "-fPIC", "-O1", "-Wall", "-Werror", "-o"])
            .arg(&shim)
            .arg(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/tests/support/host_start.c"
            ))
            .arg("-ldl")
            .output()?;
        if !out.status.success() {
            return Err(format!("cc: {}", String::from_utf8_lossy(&out.stderr)).into());
        }
        Ok(Env { dir, project, shim })
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    /// `program` with nothing of this test's environment, the shim counting its starts.
    fn command(&self, program: impl AsRef<OsStr>) -> Command {
        let mut command = Command::new(program);
        command
            .env_clear()
            .env("HOME", self.path("home"))
            .env("PATH", "/usr/bin:/bin")
            .env("LD_PRELOAD", &self.shim)
            .env("T10RSS_STARTS", self.path("starts"))
            .stdin(Stdio::null())
            .stdout(Stdio::null());
        command
    }

    /// `hoh __host <project>`.
    fn by_hand(&self) -> Command {
        let mut command = self.command(HOH);
        command.arg("__host").arg(&self.project);
        command
    }

    /// A client in the project that starts a host for a Run and goes. An agent installed on this machine is never the one
    /// that host looks at.
    fn by_client(&self) -> R<Command> {
        std::fs::create_dir(self.path("agents"))?;
        for agent in ["codex", "claude", "pi"] {
            installed::script(
                &self.path("agents").join(agent),
                "#!/bin/sh\necho 'fake agent 0.0.0'\n",
            )?;
        }
        let mut path = self.path("agents").into_os_string();
        path.push(":/usr/bin:/bin");
        let mut client = self.command(HOH);
        client
            .args(["-p", "x", "--detach", "--output", "json"])
            .current_dir(&self.project)
            .env("PATH", path);
        Ok(client)
    }

    /// `command` as sh starts it in its own place, once it did `first`.
    fn through_sh(&self, first: &str, command: &Command) -> Command {
        let mut sh = self.command("/bin/sh");
        sh.arg("-c").arg(format!("{first}; exec \"$@\"")).arg("sh");
        sh.arg(command.get_program()).args(command.get_args());
        sh
    }

    /// Runs `command`, its stderr in the file `said`, until its host has announced itself.
    fn start(&self, command: &mut Command) -> R<Host> {
        let said = self.path("said");
        // Its own from here on: whatever fails below, the drop stops it.
        let mut host = Host {
            child: command.stderr(std::fs::File::create(&said)?).spawn()?,
            started: String::new(),
        };
        // Read before the host can have run itself again, or just after: it must be the same.
        host.started = started(host.pid())?;
        let end = Instant::now() + PATIENCE;
        while self.announced() != Some(host.pid()) {
            if let Some(status) = host.child.try_wait()? {
                let said = std::fs::read_to_string(&said)?;
                return Err(format!("the host ended: {status}: {said}").into());
            }
            if Instant::now() > end {
                return Err(format!("the host was not ready in {PATIENCE:?}").into());
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        Ok(host)
    }

    /// The pid `host.json` names.
    fn announced(&self) -> Option<u32> {
        let said = std::fs::read(self.project.join(".hoh/host.json")).ok()?;
        let said: Value = serde_json::from_slice(&said).ok()?;
        said["pid"].as_u64()?.try_into().ok()
    }

    /// How many of the host's program images started as process `pid`.
    fn starts(&self, pid: u32) -> R<usize> {
        let all = std::fs::read(self.path("starts"))?;
        let all = String::from_utf8_lossy(&all);
        let host = format!("{pid} __host ");
        Ok(all.lines().filter(|l| l.starts_with(&host)).count())
    }

    /// Every process host `pid`, not started by a client, has started so far (its WAL self-test's probe at least) saw
    /// `limit` and `mark`.
    fn children_saw(&self, pid: u32, limit: &str, mark: &str) -> R {
        let all = std::fs::read(self.path("starts"))?;
        let all = String::from_utf8_lossy(&all);
        let (host, image) = (format!("{pid} "), format!("{pid} __host "));
        // What a shell ran before it became the host is not the host's.
        let since = all.lines().skip_while(|l| !l.starts_with(&image));
        let children: Vec<_> = since.filter(|l| !l.starts_with(&host)).collect();
        assert!(!children.is_empty(), "host {pid} started nothing");
        let other: Vec<_> = children
            .iter()
            .filter(|l| l.splitn(3, ' ').nth(2) != Some(&format!("{limit} {mark}")))
            .map(|l| l.split(' ').nth(1))
            .collect();
        assert!(other.is_empty(), "saw another limit or mark: {other:?}");
        Ok(())
    }

    /// The lines of the ended host's log that say `what`.
    fn logged(&self, what: &str) -> R<Vec<String>> {
        let log = std::fs::read_to_string(self.project.join(".hoh/host.log"))?;
        let lines = log.lines().filter(|l| l.contains(what));
        Ok(lines.map(str::to_owned).collect())
    }

    /// The running hosts of the project, by their command lines, whatever path to it and to the program these name.
    fn hosts(&self) -> Vec<(u32, String)> {
        let Ok(project) = std::fs::canonicalize(&self.project) else {
            return Vec::new();
        };
        let its = |line: &[u8]| {
            let args: Vec<_> = line.split(|b| *b == 0).map(OsStr::from_bytes).collect();
            matches!(args[..], [_, mode, of, _] if mode == "__host"
                && std::fs::canonicalize(of).is_ok_and(|of| of == project))
        };
        let claimed = |pid: u32| {
            world::bound_claim(pid, &mut hoh_agents::identity::start_id, &mut |pid| {
                std::fs::read(format!("/proc/{pid}/cmdline")).is_ok_and(|line| its(&line))
            })
        };
        let pids = hoh_agents::identity::running_with(its).unwrap_or_default();
        let hosts = pids.into_iter();
        hosts
            .filter_map(|pid| Some((pid, claimed(pid).ok()??)))
            .collect()
    }

    /// `hoh __host` ran to its end: a start that is refused.
    fn refused(&self, command: &mut Command) -> R<Output> {
        let mut child = command.stderr(Stdio::piped()).spawn()?;
        let end = Instant::now() + PATIENCE;
        while child.try_wait()?.is_none() {
            if Instant::now() > end {
                child.kill()?;
                child.wait()?;
                return Err(format!("no end in {PATIENCE:?}").into());
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        Ok(child.wait_with_output()?)
    }
}

impl Drop for Env {
    /// Stops the project's hosts, whoever started them and however far the test came: SIGTERM, and SIGKILL after 15 s.
    fn drop(&mut self) {
        for signal in [Signal::TERM, Signal::KILL] {
            for (pid, start) in self.hosts() {
                let _ = world::stop_signal(pid, &start, signal);
            }
            let end = Instant::now() + Duration::from_secs(15);
            while !self.hosts().is_empty() && Instant::now() < end {
                std::thread::sleep(Duration::from_millis(20));
            }
        }
    }
}

/// A host this test started, stopped when this is dropped.
struct Host {
    child: Child,
    started: String,
}

impl Host {
    fn pid(&self) -> u32 {
        self.child.id()
    }

    fn proc(&self, name: &str) -> PathBuf {
        Path::new("/proc").join(self.pid().to_string()).join(name)
    }

    /// Its environment, `NAME=VALUE` each, sorted.
    fn environment(&self) -> R<Vec<OsString>> {
        environment(self.pid())
    }

    /// What each of its descriptors is open on, sockets and pipes without their numbers, sorted.
    fn open(&self) -> R<Vec<String>> {
        let mut open = Vec::new();
        for entry in std::fs::read_dir(self.proc("fd"))? {
            // One closed since it was listed is open on nothing.
            if let Ok(on) = std::fs::read_link(entry?.path()) {
                let on = on.to_string_lossy().into_owned();
                open.push(on.split(":[").next().unwrap_or_default().to_owned());
            }
        }
        open.sort();
        Ok(open)
    }

    /// SIGTERM; its exit status.
    fn stop(mut self) -> R<std::process::ExitStatus> {
        self.term();
        self.ended()?.ok_or_else(|| "the host did not stop".into())
    }

    fn term(&self) {
        let pid = i32::try_from(self.pid()).ok().and_then(Pid::from_raw);
        let _ = pid.map(|pid| kill_process(pid, Signal::TERM));
    }

    fn ended(&mut self) -> R<Option<std::process::ExitStatus>> {
        let end = Instant::now() + Duration::from_secs(15);
        loop {
            let status = self.child.try_wait()?;
            if status.is_some() || Instant::now() > end {
                return Ok(status);
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

impl Drop for Host {
    /// SIGTERM, then SIGKILL after 15 s; only this test's own child, by its handle.
    fn drop(&mut self) {
        if matches!(self.child.try_wait(), Ok(None)) {
            self.term();
            if !matches!(self.ended(), Ok(Some(_))) {
                let _ = self.child.kill();
                let _ = self.child.wait();
            }
        }
    }
}

/// Process `pid`'s start time.
fn started(pid: u32) -> R<String> {
    Ok(hoh_agents::identity::start_id(pid)?.ok_or("not running")?)
}

fn environment(pid: u32) -> R<Vec<OsString>> {
    let bytes = std::fs::read(format!("/proc/{pid}/environ"))?;
    let set = bytes.split(|b| *b == 0).filter(|v| !v.is_empty());
    let mut set: Vec<_> = set.map(|v| OsStr::from_bytes(v).to_owned()).collect();
    set.sort();
    Ok(set)
}

/// The environment `command` names.
fn given(command: &Command) -> Vec<OsString> {
    let mut given: Vec<_> = command
        .get_envs()
        .filter_map(|(name, value)| {
            let mut set = name.to_owned();
            set.push("=");
            set.push(value?);
            Some(set)
        })
        .collect();
    given.sort();
    given
}

/// The names of what `set` sets, for a test's message: never a value.
fn names(set: &[OsString]) -> Vec<String> {
    let name = |set: &OsString| set.to_string_lossy().split('=').next().map(str::to_owned);
    set.iter().filter_map(name).collect()
}

/// The environment `is` is `wanted`; a message has the names only.
fn same_environment(is: &[OsString], wanted: &[OsString]) {
    let differs = |a: &[OsString], b: &[OsString]| {
        let only: Vec<_> = a.iter().filter(|set| !b.contains(set)).cloned().collect();
        names(&only)
    };
    let (more, less) = (differs(is, wanted), differs(wanted, is));
    assert!(is == wanted, "set otherwise: {more:?}, wanted: {less:?}");
}

/// Host `pid` runs with a small limit of its own: its environment is `given`, the limit and its own mark.
fn has_its_own_limit(pid: u32, given: &[OsString]) -> R {
    let mark = OsString::from(format!("{MARK}={pid} {} 4 hoh", started(pid)?));
    let (own, rest): (Vec<_>, Vec<_>) = environment(pid)?.into_iter().partition(|set| {
        let set = set.as_encoded_bytes();
        set.starts_with(LIMIT.as_bytes()) || set.starts_with(MARK.as_bytes())
    });
    // Four, not only few: eight pass every other test, and leave three sessions of six too little memory (ADR-016).
    let four = OsString::from(format!("{LIMIT}=4"));
    assert!(
        matches!(&own[..], [marked, limit] if *marked == mark && *limit == four),
        "host {pid} has other values or names of {:?}",
        names(&own)
    );
    same_environment(&rest, given);
    Ok(())
}

#[test]
fn t10rss_a_host_runs_itself_again_once_with_few_arenas_and_is_the_same_process() -> R {
    // What a shell would read, in the project's path and in the name the host was called by; there bytes that are no text
    // too (on a path that is no text a host does not start today).
    let env = Env::named("p é'$x \\\"%")?;
    let called = OsStr::from_bytes(b"/an \xff'$odd place/hoh");
    let mut command = env.by_hand();
    let host = env.start(command.arg0(called))?;
    has_its_own_limit(host.pid(), &given(&command))?;
    assert_eq!(env.starts(host.pid())?, 2, "it runs itself again once");
    assert_eq!(started(host.pid())?, host.started);
    let line = [
        called.as_bytes(),
        b"__host",
        env.project.as_os_str().as_bytes(),
        b"",
    ]
    .join(&0);
    assert_eq!(std::fs::read(host.proc("cmdline"))?, line);
    assert_eq!(std::fs::read_to_string(host.proc("comm"))?, "hoh\n");
    assert_eq!(
        std::fs::read_link(host.proc("exe"))?,
        std::fs::canonicalize(HOH)?
    );
    // No descriptor more than a host that does not run itself again, once both have settled. The database's are left out:
    // the store opens them later, and as many as the reads there were at once needed.
    let other = Env::new()?;
    let plain = other.start(other.by_hand().env(LIMIT, "7"))?;
    let end = Instant::now() + PATIENCE;
    let own = |env: &Env, host: &Host| -> R<Vec<String>> {
        let dir = env.dir.path().to_string_lossy().into_owned();
        let project = env.project.to_string_lossy().into_owned();
        let open = host
            .open()?
            .into_iter()
            .map(|on| on.replace(&project, "<project>"));
        let open = open.map(|on| on.replace(&dir, "<dir>"));
        Ok(open.filter(|on| !on.contains("/state.db")).collect())
    };
    loop {
        let (host, plain) = (own(&env, &host)?, own(&other, &plain)?);
        if host == plain {
            break;
        }
        assert!(Instant::now() < end, "open: {host:?}, not {plain:?}");
        std::thread::sleep(Duration::from_millis(100));
    }
    assert_eq!(host.stop()?.code(), plain.stop()?.code());
    Ok(())
}

#[test]
fn t10rss_a_limit_the_user_set_is_kept_and_nothing_runs_again() -> R {
    for (name, value) in [
        (LIMIT, "7"),
        (LIMIT, ""),
        (
            "GLIBC_TUNABLES",
            "glibc.malloc.tcache_count=0:glibc.malloc.arena_max=5",
        ),
    ] {
        let env = Env::new()?;
        let mut command = env.by_hand();
        let host = env.start(command.env(name, value))?;
        same_environment(&host.environment()?, &given(&command));
        assert_eq!(env.starts(host.pid())?, 1, "{name}");
    }
    // Another of glibc's settings, and a mark of another process, are no limit.
    for (name, value) in [
        ("GLIBC_TUNABLES", "glibc.malloc.tcache_count=0"),
        (MARK, "1"),
    ] {
        let env = Env::new()?;
        let mut command = env.by_hand();
        let host = env.start(command.env(name, value))?;
        has_its_own_limit(host.pid(), &given(command.env_remove(MARK)))?;
        assert_eq!(env.starts(host.pid())?, 2, "{name}");
    }
    Ok(())
}

#[test]
fn t10rss_a_refused_start_ends_as_one_that_does_not_run_again() -> R {
    let env = Env::new()?;
    let running = env.start(&mut env.by_hand())?;
    let broken = env.path("broken");
    std::fs::create_dir(&broken)?;
    std::fs::write(broken.join(".hoh"), "no directory")?;
    let project = env.project.clone().into_os_string();
    for (args, code) in [
        (vec![], Some(64)),
        (vec!["relative".into()], Some(64)),
        (vec![env.path("missing").into_os_string()], Some(64)),
        (vec![project], Some(69)),
        (vec![broken.into_os_string()], None),
    ] {
        let ends = |limit: Option<&str>| -> R<Output> {
            let mut command = env.command(HOH);
            command.arg("__host").args(&args);
            limit.map(|limit| command.env(LIMIT, limit));
            env.refused(&mut command)
        };
        let (own, plain) = (ends(None)?, ends(Some("7"))?);
        assert_eq!(own, plain, "{args:?}");
        assert!(!own.status.success(), "{args:?}");
        assert!(code.is_none() || own.status.code() == code, "{own:?}");
    }
    assert_eq!(env.announced(), Some(running.pid()));
    Ok(())
}

#[test]
fn t10rss_a_host_its_client_starts_has_few_arenas() -> R {
    let env = Env::new()?;
    env.refused(&mut env.by_client()?)?;
    let pid = env.announced().ok_or("no host")?;
    let line = std::fs::read(format!("/proc/{pid}/cmdline"))?;
    let (program, project) = (
        std::fs::canonicalize(HOH)?,
        std::fs::canonicalize(&env.project)?,
    );
    let line_of = [
        program.as_os_str().as_bytes(),
        b"__host",
        project.as_os_str().as_bytes(),
        b"",
    ];
    assert_eq!(line, line_of.join(&0));
    let limits = environment(pid)?;
    let limits = limits
        .iter()
        .filter(|set| set.as_encoded_bytes().starts_with(LIMIT.as_bytes()));
    assert_eq!(limits.count(), 1, "host {pid} has no limit");
    assert_eq!(env.starts(pid)?, 2);
    Ok(())
}

/// T10RSS-R-203: a host that a client started goes with its test, however early that one ends.
#[test]
fn t10rss_r203_a_host_its_client_started_is_stopped_when_its_test_fails() -> R {
    let env = Env::new()?;
    env.refused(&mut env.by_client()?)?;
    let pid = env.announced().ok_or("no host")?;
    let start = started(pid)?;
    // What a test that fails here does.
    drop(env);
    let left = started(pid).is_ok_and(|now| now == start);
    if left {
        world::stop_signal(pid, &start, Signal::TERM)?;
    }
    assert!(!left, "host {pid} was left running");
    Ok(())
}

/// T10RSS-R-201, R-302: only the process a mark names, by its pid and its start time, believes it. A mark of any other
/// leaves the user's limit the user's, for the host and for what it starts, and is a variable of the user's itself.
#[test]
fn t10rss_r201_a_mark_of_another_process_says_nothing_of_a_limit() -> R {
    for (mark, limit) in [
        // This process: by its pid alone, at another time, and itself, but beside another limit.
        ("$$", Some("4")),
        ("$$ 1 4 hoh", Some("4")),
        ("$$ $(cut -d' ' -f22 /proc/$$/stat) 4 hoh", Some("7")),
        ("1 1 4 hoh", Some("4")),
        ("$$ 1 4 hoh", None),
        ("1 1 4 hoh", None),
    ] {
        let env = Env::new()?;
        let mut command = env.through_sh(&format!("export {MARK}=\"{mark}\""), &env.by_hand());
        limit.map(|limit| command.env(LIMIT, limit));
        let host = env.start(&mut command)?;
        let images = if limit.is_some() { 1 } else { 2 };
        assert_eq!(env.starts(host.pid())?, images, "{mark}, {limit:?}");
        let set = host.environment()?;
        let own = |name: &str| {
            let name = format!("{name}=");
            let mut its = set
                .iter()
                .filter_map(|set| set.to_str()?.strip_prefix(&name));
            its.next().unwrap_or("unset").to_owned()
        };
        assert_eq!(own(LIMIT), limit.unwrap_or("4"), "{mark}");
        // One that ran itself again has a mark of its own by now, and keeps both to itself.
        match limit {
            Some(limit) => env.children_saw(host.pid(), limit, &own(MARK))?,
            None => env.children_saw(host.pid(), "unset", "unset")?,
        }
    }
    // The user's limit in glibc's other place.
    let env = Env::new()?;
    let mut command = env.by_hand();
    command
        .env("GLIBC_TUNABLES", "glibc.malloc.arena_max=5")
        .env(MARK, "1 1 4 hoh");
    let host = env.start(&mut command)?;
    assert_eq!(env.starts(host.pid())?, 1);
    env.children_saw(host.pid(), "unset", "1 1 4 hoh")?;
    // So it is for a process that is no host: the client, and the host it starts.
    let env = Env::new()?;
    env.refused(env.by_client()?.env(LIMIT, "4").env(MARK, "1 1 4 hoh"))?;
    let pid = env.announced().ok_or("no host")?;
    let set = environment(pid)?;
    assert_eq!(env.starts(pid)?, 1);
    for kept in [format!("{LIMIT}=4"), format!("{MARK}=1 1 4 hoh")] {
        assert!(set.iter().any(|set| *set == *kept), "{:?}", names(&set));
    }
    Ok(())
}

/// T10RSS-R-303: a host that cannot read its own start time tries again. With a mark in its environment that it cannot
/// judge, nobody knows whose the limit is: it does not start, and says so. Without one it goes on without a limit.
#[test]
fn t10rss_r303_a_host_that_cannot_judge_a_mark_does_not_start() -> R {
    // Its first two reads fail: the third counts, in either image.
    for image in [1, 2] {
        let env = Env::new()?;
        let mut command = env.by_hand();
        let host = env.start(command.env("T10RSS_NO_START", format!("{image} 2")))?;
        has_its_own_limit(host.pid(), &given(&command))?;
        assert_eq!(env.starts(host.pid())?, 2);
        env.children_saw(host.pid(), "unset", "unset")?;
    }
    // All of them: with its own mark, and with the user's stale one.
    for (image, mark) in [(2, None), (2, Some("1 1 4 hoh"))] {
        let env = Env::new()?;
        let mut command = env.by_hand();
        command.env("T10RSS_NO_START", format!("{image} 3"));
        mark.map(|mark| command.env(MARK, mark).env(LIMIT, "4"));
        let end = env.refused(&mut command)?;
        let said = String::from_utf8_lossy(&end.stderr);
        assert_eq!(end.status.code(), Some(1), "{mark:?}: {said}");
        let line = said.strip_suffix('\n').unwrap_or_default();
        assert!(
            line.starts_with("hoh host: ") && line.contains("start time") && !line.contains('\n'),
            "{mark:?}: {said:?}"
        );
        assert_eq!(env.announced(), None);
        let starts = std::fs::read_to_string(env.path("starts"))?;
        assert!(
            starts.lines().all(|l| l.contains(" __host ")),
            "it started something"
        );
    }
    // Without a mark.
    let env = Env::new()?;
    let mut command = env.by_hand();
    let host = env.start(command.env("T10RSS_NO_START", "1 3"))?;
    same_environment(&host.environment()?, &given(&command));
    assert_eq!(env.starts(host.pid())?, 1);
    host.stop()?;
    let said = env.logged("arenas")?;
    assert!(
        matches!(&said[..], [line] if line.contains("start time")),
        "{said:?}"
    );
    Ok(())
}

/// T10RSS-R-202: a host whose environment would come out of its own exec another than it went in does not run itself
/// again, and says why once, by name, never by value; and a limit the user set counts wherever it stands.
#[test]
fn t10rss_r202_an_environment_that_exec_would_change_is_left_as_it_is() -> R {
    /// Executes its arguments up to `--` with exactly the environment after it.
    const RAW: &str = "import ctypes, os, sys
cut = sys.argv.index('--')
array = lambda all: (ctypes.c_char_p * (len(all) + 1))(*map(os.fsencode, all), None)
ctypes.CDLL(None).execve(os.fsencode(sys.argv[1]), array(sys.argv[1:cut]), array(sys.argv[cut + 1:]))
sys.exit('not executed')";
    let tuned = |set: &str| format!("GLIBC_TUNABLES=glibc.malloc.{set}").into_bytes();
    type Case = (Vec<Vec<u8>>, Option<&'static str>);
    let cases: [Case; 6] = [
        (
            vec![b"TWICE=a-value".into(), b"TWICE=another-value".into()],
            Some("\"TWICE\""),
        ),
        (
            vec![b"T\xff=a-value".into(), b"T\xff=a-value".into()],
            Some("\"T\\xFF\""),
        ),
        (
            vec![tuned("tcache_count=3"), tuned("trim_threshold=65536")],
            Some("\"GLIBC_TUNABLES\""),
        ),
        (vec![b"a-value".into()], Some("no name")),
        (
            vec![
                tuned("tcache_count=3"),
                tuned("arena_max=5"),
                tuned("trim_threshold=65536"),
            ],
            None,
        ),
        (
            vec![b"MALLOC_ARENA_MAX=".into(), b"MALLOC_ARENA_MAX=7".into()],
            None,
        ),
    ];
    for (more, why) in cases {
        let env = Env::new()?;
        let mut set = given(&env.by_hand());
        set.extend(more.iter().map(|set| OsStr::from_bytes(set).to_owned()));
        let mut command = Command::new("python3");
        command
            .args(["-c", RAW, HOH, "__host"])
            .arg(&env.project)
            .arg("--")
            .args(&set)
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .stdin(Stdio::null())
            .stdout(Stdio::null());
        let host = env.start(&mut command)?;
        set.sort();
        same_environment(&host.environment()?, &set);
        assert_eq!(env.starts(host.pid())?, 1, "{why:?}");
        host.stop()?;
        let said = env.logged("arenas")?;
        match why {
            Some(why) => assert!(
                matches!(&said[..], [line] if line.contains(why) && !line.contains("value")),
                "not said once, by the name {why}: {} lines",
                said.len()
            ),
            None => assert!(said.is_empty(), "{} lines", said.len()),
        }
    }
    Ok(())
}

/// T10RSS-R-204: a host that could not close what it inherited says so, also when only its first image met the failure:
/// it does not run itself again then.
#[test]
fn t10rss_r204_what_the_first_close_met_is_said() -> R {
    for (image, limit) in [(1, None), (2, Some("4"))] {
        let env = Env::new()?;
        let mut command = env.through_sh("exec 9</dev/null", &env.by_hand());
        let host = env.start(command.env("T10RSS_CLOSE", image.to_string()))?;
        assert_eq!(env.starts(host.pid())?, image, "images");
        let set = names(&host.environment()?);
        assert_eq!(set.iter().any(|name| name == LIMIT), limit.is_some());
        env.children_saw(host.pid(), "unset", "unset")?;
        host.stop()?;
        let said = env.logged("descriptors inherited")?;
        assert!(
            matches!(&said[..], [line] if line.contains("may stay open: 9 (EIO")),
            "image {image}: {said:?}"
        );
    }
    Ok(())
}

/// T10RSS-R-205: a host is called what the kernel called it when it was started, by its file's name, whatever its first
/// argument says.
#[test]
fn t10rss_r205_a_host_keeps_the_name_the_kernel_gave_it() -> R {
    let env = Env::new()?;
    for (file, called, name) in [
        (&b"hoh"[..], &b"/other/othername"[..], &b"hoh"[..]),
        (b"hoh", b"", b"hoh"),
        (b"another", b"hoh", b"another"),
        (b"n\xff m\n", b"hoh", b"n\xff m\n"),
        (b"longer-than-the-kernel-keeps", b"hoh", b"longer-than-the"),
    ] {
        let program = env.dir.path().join(OsStr::from_bytes(file));
        std::os::unix::fs::symlink(HOH, &program)?;
        let mut command = env.command(&program);
        command
            .arg0(OsStr::from_bytes(called))
            .arg("__host")
            .arg(&env.project);
        let host = env.start(&mut command)?;
        assert_eq!(env.starts(host.pid())?, 2);
        let is = std::fs::read(host.proc("comm"))?;
        assert_eq!(
            is.strip_suffix(b"\n").map(OsStr::from_bytes),
            Some(OsStr::from_bytes(name))
        );
        host.stop()?;
        std::fs::remove_file(&program)?;
    }
    assert!(env.logged("name")?.is_empty());
    // One that cannot be written back is said.
    let mut command = env.by_hand();
    let refused = rustix::io::Errno::ACCESS.raw_os_error().to_string();
    let host = env.start(command.env("T10RSS_NO_NAME", refused))?;
    assert_eq!(std::fs::read(host.proc("comm"))?, b"exe\n");
    host.stop()?;
    let said = env.logged("name")?;
    assert!(
        matches!(&said[..], [line] if line.starts_with("hoh host: ") && line.contains("os error 13")),
        "{said:?}"
    );
    Ok(())
}

/// The installed host as its unit runs it (`ExecStart=` of the template), while an upgrade puts another version in the
/// place of the link it was started by: it goes on as the version that was started.
#[test]
fn t10rss_a_host_its_unit_starts_stays_its_version_when_an_upgrade_comes() -> R {
    let env = Env::new()?;
    let home = env.path("home");
    let program = home.join(".local/bin/hoh");
    std::fs::create_dir_all(home.join(".local/bin"))?;
    std::os::unix::fs::symlink(HOH, &program)?;
    std::os::unix::fs::symlink("/bin/false", env.path("upgrade"))?;
    let unit = hoh_app::unit::template(&home, &home.join("hoh")).map_err(|e| e.to_string())?;
    let line = unit.lines().find_map(|l| l.strip_prefix("ExecStart="));
    let line = line.ok_or("no ExecStart=")?.split(' ').collect::<Vec<_>>();
    let [quoted, "__host", "${HOH_PROJECT}"] = line[..] else {
        return Err(format!("another command line: {line:?}").into());
    };
    assert_eq!(quoted.trim_matches('"'), program.to_string_lossy());
    let mut command = env.command(&program);
    command
        .arg("__host")
        .arg(&env.project)
        .current_dir(&home)
        .env("HOH_PROJECT", &env.project)
        .env("T10RSS_NEW", env.path("upgrade"))
        .env("T10RSS_OLD", &program);
    let host = env.start(&mut command)?;
    assert_eq!(std::fs::read_link(&program)?, Path::new("/bin/false"));
    has_its_own_limit(host.pid(), &given(&command))?;
    assert_eq!(env.starts(host.pid())?, 2);
    assert_eq!(started(host.pid())?, host.started);
    assert_eq!(
        std::fs::read_link(host.proc("exe"))?,
        std::fs::canonicalize(HOH)?
    );
    Ok(())
}

/// A host whose program file itself is replaced as it starts does what one that does not run again does then.
#[test]
fn t10rss_a_host_whose_file_is_replaced_ends_as_one_that_does_not_run_again() -> R {
    let mut ends = Vec::new();
    for limit in [None, Some("7")] {
        let env = Env::new()?;
        let program = env.path("hoh");
        installed::executable(&program, &[Path::new(HOH)])?;
        installed::executable(&env.path("upgrade"), &[Path::new("/bin/false")])?;
        let mut command = env.command(&program);
        command
            .arg("__host")
            .arg(&env.project)
            .env("T10RSS_NEW", env.path("upgrade"))
            .env("T10RSS_OLD", &program);
        limit.map(|limit| command.env(LIMIT, limit));
        let own = env.dir.path().to_string_lossy().into_owned();
        ends.push(match env.start(&mut command) {
            Ok(host) => {
                let exe = std::fs::read_link(host.proc("exe"))?;
                format!("ready as {}", exe.display())
            }
            Err(e) => e.to_string(),
        });
        assert!(!env.path("upgrade").exists(), "no upgrade came");
        let last = ends.last_mut().ok_or("no end")?;
        *last = last.replace(&own, "<dir>");
    }
    assert_eq!(ends[0], ends[1]);
    Ok(())
}

/// A host that cannot run itself again goes on as it is and says so once in its log, not to its starter; a write to a
/// client that is gone is still an error for it, not its end.
#[test]
fn t10rss_a_host_that_cannot_run_itself_again_goes_on_and_says_so_once() -> R {
    let env = Env::new()?;
    let mut command = env.by_hand();
    let refused = rustix::io::Errno::ACCESS.raw_os_error().to_string();
    let host = env.start(command.env("T10RSS_NO_EXEC", refused))?;
    same_environment(&host.environment()?, &given(&command));
    assert_eq!(env.starts(host.pid())?, 1);
    let log = env.project.join(".hoh/host.log");
    let end = Instant::now() + PATIENCE;
    let said = loop {
        let log = std::fs::read_to_string(&log).unwrap_or_default();
        if log.contains("arenas") || Instant::now() > end {
            break log;
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    let lines: Vec<_> = said.lines().filter(|l| l.contains("arenas")).collect();
    assert!(
        matches!(lines[..], [line] if line.starts_with("hoh host: ") && line.contains("os error 13")),
        "host.log: {said:?}"
    );
    assert_eq!(std::fs::read_to_string(env.path("said"))?, "");
    let status = std::fs::read_to_string(host.proc("status"))?;
    let signals = |set: &str| -> R<u64> {
        let line = status.lines().find_map(|l| l.strip_prefix(set));
        Ok(u64::from_str_radix(line.ok_or("no such set")?.trim(), 16)?)
    };
    let kept = signals("SigIgn:")? | signals("SigCgt:")?;
    let pipe = 1 << (Signal::PIPE.as_raw() - 1);
    assert_ne!(kept & pipe, 0, "SIGPIPE would end the host: {status}");
    Ok(())
}

/// What each process a host started saw of the limit and the mark: `<who> <limit> <mark>`, `unset` for none.
const SEEN: &str = "seen";

/// A Run up to a verifier's check, on a host its client started, with `limit` in the user's environment: every agent
/// (through its gate), the check's command and git see the user's limit or none, and never the host's mark.
fn children_see(limit: Option<&str>) -> R {
    let world = world::World::new()?;
    let seen = world.fakes().join(SEEN);
    let shell = |who: &str| {
        format!(
            "printf '%s\\n' \"{who} ${{{LIMIT}-unset}} ${{{MARK}-unset}}\" >> '{}'",
            seen.display()
        )
    };
    // git, as the host finds it on its PATH.
    let git = world.tools().join("git");
    let real = std::fs::canonicalize(&git)?;
    std::fs::remove_file(&git)?;
    installed::script(
        &git,
        &format!(
            "#!/bin/sh\n{}\nexec '{}' \"$@\"\n",
            shell("git"),
            real.display()
        ),
    )?;
    // Every agent, once its turn begins.
    let anchor = "append('turns.jsonl', dict(record, event='start', at_ns=time.time_ns()))";
    let looks = format!(
        "open(os.path.join(WORLD, '{SEEN}'), 'a').write(' '.join([str(record.get('role')), \
         os.environ.get('{LIMIT}', 'unset'), os.environ.get('{MARK}', 'unset')]) + '\\n'); {anchor}"
    );
    let agent = world.fake_agent_text()?;
    world.write_fake_agent(&agent.splice(anchor, &looks, "turn")?)?;
    // The verifier's check.
    let check = world::fixture_spec()[0].criteria[0].check_id();
    world.verifier(
        "qa",
        &world::Verifier {
            checks: vec![check.clone()],
            ..world::Verifier::default()
        },
    )?;
    world.commit_project(&world::fixture_spec())?;
    let plan = world.project().join("tests/check-plan.json");
    let mut checks: Value = serde_json::from_slice(&std::fs::read(&plan)?)?;
    let command = &mut checks["checks"][&check]["argv"][2];
    let both = format!(
        "{}; {}",
        shell("check"),
        command.as_str().ok_or("no command")?
    );
    *command = json!(both);
    std::fs::write(&plan, checks.to_string())?;
    world.git(&[
        "commit",
        "-q",
        "-a",
        "-m",
        "the check looks at its environment",
    ])?;
    world.register()?;
    tokio::runtime::Runtime::new()?.block_on(world.init_store())?;
    world.seed_spec()?;
    // What this test ran itself says nothing of the host.
    std::fs::write(&seen, "")?;
    let mut client = world.command(&["-p", "完成fixture目标", "--detach", "--output", "json"]);
    limit.map(|limit| client.env(LIMIT, limit));
    let out = world::finish(
        client
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?,
        PATIENCE,
    )?;
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let end = Instant::now() + Duration::from_secs(120);
    let missing = loop {
        let seen = std::fs::read_to_string(&seen)?;
        let missing: Vec<_> = ["commander", "developer", "qa", "check", "git"]
            .into_iter()
            .filter(|who| !seen.lines().any(|l| l.split(' ').next() == Some(who)))
            .collect();
        if missing.is_empty() || Instant::now() > end {
            break missing;
        }
        std::thread::sleep(Duration::from_millis(100));
    };
    let hosts = world.hosts()?;
    world.stop();
    let seen = std::fs::read_to_string(&seen)?;
    assert!(missing.is_empty(), "{missing:?} never ran");
    assert_eq!(hosts.len(), 1);
    let want = format!("{} unset", limit.unwrap_or("unset"));
    let other: Vec<_> = seen
        .lines()
        .filter(|l| l.split_once(' ').is_none_or(|(_, saw)| saw != want))
        .map(|l| l.split(' ').next())
        .collect();
    assert!(other.is_empty(), "saw another limit or mark: {other:?}");
    Ok(())
}

/// T10RSS-R-200: Linux tells a process that asked for it (`PR_SET_PDEATHSIG`) when the THREAD that started it ends. An
/// agent that asked is left alone for as long as its host only idles, and is told when the host dies.
#[test]
fn t10rss_r200_an_agent_lives_as_long_as_its_host_not_as_the_thread_that_started_it() -> R {
    /// More than the 10 s a blocking thread waits for work by tokio's default.
    const IDLE: Duration = Duration::from_secs(13);
    let world = world::World::new()?;
    let said = world.fakes().join("starter");
    // The first turn: it asks, and only waits then.
    let anchor = "append('turns.jsonl', dict(record, event='start', at_ns=time.time_ns()))";
    let asks = format!(
        "import ctypes, signal
    said = os.path.join(WORLD, 'starter')
    def say(what):
        with open(said, 'a') as f:
            f.write(what + '\\n')
    def told(*_):
        say('told')
        os._exit(1)
    if not os.path.exists(said):
        signal.signal(signal.SIGTERM, told)
        assert ctypes.CDLL(None).prctl(1, int(signal.SIGTERM), 0, 0, 0) == 0
        say('asked')
        time.sleep(120)
    {anchor}"
    );
    let agent = world.fake_agent_text()?;
    world.write_fake_agent(&agent.splice(anchor, &asks, "turn")?)?;
    world.commit_project(&world::fixture_spec())?;
    world.register()?;
    tokio::runtime::Runtime::new()?.block_on(world.init_store())?;
    world.seed_spec()?;
    let out = world.hoh(&["-p", "完成fixture目标", "--detach", "--output", "json"])?;
    assert!(out.status.success(), "the client: {}", out.status);
    let says = |what: &str, within: Duration| {
        let end = Instant::now() + within;
        loop {
            let said = std::fs::read_to_string(&said).unwrap_or_default();
            if said.lines().any(|l| l == what) {
                return true;
            }
            if Instant::now() > end {
                return false;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    };
    assert!(says("asked", PATIENCE), "no agent's turn began");
    let hosts = world.hosts()?;
    let [host] = hosts[..] else {
        return Err(format!("hosts: {hosts:?}").into());
    };
    let start = started(host)?;
    let asked = Instant::now();
    assert!(
        !says("told", IDLE),
        "the agent was told after {:?}, its host still runs: {}",
        asked.elapsed(),
        started(host).is_ok_and(|now| now == start)
    );
    assert!(world::stop_signal(host, &start, Signal::KILL)?);
    assert!(
        says("told", PATIENCE),
        "the host died, the agent was not told"
    );
    Ok(())
}

#[test]
fn t10rss_what_the_host_starts_never_sees_its_limit() -> R {
    children_see(None)
}

#[test]
fn t10rss_what_the_host_starts_sees_the_users_limit() -> R {
    children_see(Some("7"))
}

/// T10RSS-R-300: a start that hangs, one of a probe's here, holds back no other: meanwhile a Run is cancelled, and a host
/// stops while it discovers. Each in a process of its own, whose starts the hold point is for. Debug builds only have one.
#[cfg(debug_assertions)]
#[test]
fn t10rss_r300_a_start_that_hangs_holds_back_neither_a_cancel_nor_a_stop() -> R {
    let mut failed = Vec::new();
    for what in ["cancel", "stop"] {
        let child = Command::new(std::env::current_exe()?)
            .args(["--exact", "child_a_start_hangs", "--ignored"])
            .env(HANGS, what)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        let out = world::finish(child, Duration::from_secs(120))?;
        let said = String::from_utf8_lossy(&out.stdout);
        if !out.status.success() || !said.contains("1 passed") {
            let why = String::from_utf8_lossy(&out.stderr);
            failed.push(format!("{what}: {}: {said}{why}", out.status));
        }
    }
    assert!(failed.is_empty(), "{}", failed.join("\n"));
    Ok(())
}

/// What [`child_a_start_hangs`] does meanwhile; set for it alone.
#[cfg(debug_assertions)]
const HANGS: &str = "T10RSS_HANGS";

#[cfg(debug_assertions)]
#[test]
#[ignore = "run in a child process by its outer test"]
fn child_a_start_hangs() -> R {
    let Some(what) = std::env::var_os(HANGS) else {
        return Ok(());
    };
    hoh_core::spawn::start_on_own_threads();
    tokio::runtime::Runtime::new()?.block_on(while_a_start_hangs(what == "stop"))
}

#[cfg(debug_assertions)]
async fn while_a_start_hangs(stop: bool) -> R {
    use hoh_core::spawn::hold;
    use std::sync::{Arc, Mutex, PoisonError, mpsc};
    /// Far more than either takes, far less than the start hangs.
    const MEANWHILE: Duration = Duration::from_secs(10);
    let world = world::World::new()?;
    world.commit_project(&world::fixture_spec())?;
    world.init_store().await?;
    world.seed_spec()?;
    let host = world.start_plain_host(None).await?;
    let run = world::start_run(&host, "hangs", "fixture").await?;
    world.staff(&run)?;
    // The next start hangs: before the process is there, until this test lets it go or is gone.
    let (hangs, hanging) = mpsc::channel();
    let (go, going) = mpsc::channel::<()>();
    let next = Mutex::new(Some((hangs, going)));
    hold::set(Some(Arc::new(move |at| {
        let mut next = next.lock().unwrap_or_else(PoisonError::into_inner);
        let this = (at == hold::Point::Counted).then(|| next.take()).flatten();
        drop(next);
        if let Some((hangs, going)) = this {
            let _ = hangs.send(());
            let _ = going.recv_timeout(6 * MEANWHILE);
        }
    })));
    let registry = Arc::new(world.registry());
    registry.want([&"claude".to_owned()]);
    let probes = registry.clone();
    let probes = std::thread::spawn(move || probes.refresh());
    hanging.recv_timeout(PATIENCE)?;
    let sql = format!(
        "SELECT r.revision, s.sha256, b.role_epoch FROM runs r JOIN specs s ON s.spec_id = r.spec_id \
         JOIN role_bindings b ON b.run_id = r.run_id AND b.role = 'commander' WHERE r.run_id = '{run}'"
    );
    let is = &world.rows(&sql)?[0];
    let (revision, epoch) = (is["revision"].as_u64(), is["role_epoch"].as_u64());
    let (revision, epoch) = (revision.ok_or("revision")?, epoch.ok_or("epoch")?);
    if stop {
        let discover = hoh_core::decision::Proposal {
            decision_id: "discover".into(),
            run_id: run.clone(),
            expected_revision: revision,
            role_epoch: epoch,
            spec_sha256: is["sha256"].as_str().ok_or("digest")?.into(),
            candidate_id: None,
            causation_id: None,
            payload: hoh_core::protocol::decode(&world::transition("DISCOVERING"))?,
        };
        let context = hoh_core::decision::Context::default();
        let decided = host.store().decide(discover, context).await?;
        assert!(matches!(
            decided,
            hoh_core::persistence::Decided::Applied { .. }
        ));
        let baselines = "SELECT count(*) FROM events WHERE kind = 'run.baseline'";
        let discovered = world.until(baselines, "1", MEANWHILE).await;
        let stopped = tokio::time::timeout(MEANWHILE, host.shutdown()).await;
        registry.stop();
        drop(go);
        assert_eq!(stopped, Ok(true), "the host's stop; before: {discovered:?}");
        discovered?;
    } else {
        let cancel = json!({
            "schema_version": "1.0", "command_id": "c-cancel", "idempotency_key": "cancel",
            "expected_revision": revision, "run_id": run, "kind": "CancelRun",
            "payload": {"reason": "fixture"},
        });
        let (status, _) = world::exchange(&host, "POST", "/v1/commands", Some(&cancel)).await?;
        let state = format!("SELECT state FROM runs WHERE run_id = '{run}'");
        let cancelled = world.until(&state, "CANCELLED", MEANWHILE).await;
        registry.stop();
        drop(go);
        host.shutdown().await;
        assert_eq!(status, 202);
        cancelled?;
    }
    probes.join().map_err(|_| "the probes panicked")?;
    Ok(())
}
