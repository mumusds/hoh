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

    /// Runs `command`, its stderr in the file `said`, until its host has announced itself.
    fn start(&self, command: &mut Command) -> R<Host> {
        let said = self.path("said");
        let child = command.stderr(std::fs::File::create(&said)?).spawn()?;
        let mut host = Host {
            // Read before the host can have run itself again, or just after: it must be the same.
            started: started(child.id())?,
            child,
        };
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

    /// How many program images started as process `pid`.
    fn starts(&self, pid: u32) -> R<usize> {
        let all = std::fs::read_to_string(self.path("starts"))?;
        Ok(all.lines().filter(|l| *l == pid.to_string()).count())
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
    let mark = OsString::from(format!("{MARK}={pid}"));
    let (own, rest): (Vec<_>, Vec<_>) = environment(pid)?.into_iter().partition(|set| {
        let set = set.as_encoded_bytes();
        set.starts_with(LIMIT.as_bytes()) || set.starts_with(MARK.as_bytes())
    });
    let few = |set: &OsString| {
        let set = set.to_str().and_then(|s| s.strip_prefix(LIMIT));
        let set = set.and_then(|s| s.strip_prefix('='));
        set.and_then(|n| n.parse().ok())
            .is_some_and(|n: usize| (2..=8).contains(&n))
    };
    assert!(
        matches!(&own[..], [marked, limit] if *marked == mark && few(limit)),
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
    // An agent installed on this machine is never the one looked at.
    std::fs::create_dir(env.path("agents"))?;
    for agent in ["codex", "claude", "pi"] {
        installed::script(
            &env.path("agents").join(agent),
            "#!/bin/sh\necho 'fake agent 0.0.0'\n",
        )?;
    }
    let mut path = env.path("agents").into_os_string();
    path.push(":/usr/bin:/bin");
    let mut client = env.command(HOH);
    client
        .args(["-p", "x", "--detach", "--output", "json"])
        .current_dir(&env.project)
        .env("PATH", path);
    env.refused(&mut client)?;
    let pid = env.announced().ok_or("no host")?;
    // The host outlives its client: its stop is by the pid it announced, whose command line names this project.
    let line = std::fs::read(format!("/proc/{pid}/cmdline"))?;
    let project = std::fs::canonicalize(&env.project)?;
    assert_eq!(
        line,
        [
            HOH.as_bytes(),
            b"__host",
            project.as_os_str().as_bytes(),
            b""
        ]
        .join(&0)
    );
    let id = i32::try_from(pid).ok().and_then(Pid::from_raw);
    let _stops = Stops(id.ok_or("no pid")?, started(pid)?);
    let limits = environment(pid)?;
    let limits = limits
        .iter()
        .filter(|set| set.as_encoded_bytes().starts_with(LIMIT.as_bytes()));
    assert_eq!(limits.count(), 1, "host {pid} has no limit");
    assert_eq!(env.starts(pid)?, 2);
    Ok(())
}

/// Stops the process it names, SIGTERM and SIGKILL after 15 s, each only while its start time is the one it had.
struct Stops(Pid, String);

impl Drop for Stops {
    fn drop(&mut self) {
        let runs = || started(self.0.as_raw_pid().unsigned_abs()).is_ok_and(|s| s == self.1);
        for signal in [Signal::TERM, Signal::KILL] {
            let end = Instant::now() + Duration::from_secs(15);
            if runs() {
                let _ = kill_process(self.0, signal);
            }
            while runs() && Instant::now() < end {
                std::thread::sleep(Duration::from_millis(20));
            }
        }
    }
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
