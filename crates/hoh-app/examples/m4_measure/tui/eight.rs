//! The `detach` command (M4-T10 S3-A R4): one driver process for the round's eight TUIs. A thread per TUI, each today's
//! [`super::Section`] on its own PTY, scope, directory and journal, replayed as every other one; the main thread starts the ONE
//! proxy they share and writes its two lines into each journal. The proxy says of every connection which process made it, so
//! each run's requests are its own TUI's (tui_path.py). What a TUI's turn is: [`super::detach`].
use super::{Driver, Opt, Opts, Program, R, Takes, process, tui_command};
use crate::parts;
use crate::proxy_env;
use crate::tui_env::{Left, Live};
use std::os::fd::OwnedFd;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// `detach --dir D --project P --run RUN --hoh H --tui-units U1,..,U8 --slice S [--no-expansion] --plan F --arm FIFO --edge
/// FIFO`: D holds the proxy's files, D/1 to D/8 each TUI's.
const OPTIONS: [Opt; 10] = [
    Opt::required("dir", Takes::Text),
    Opt::required("project", Takes::Text),
    Opt::required("run", Takes::Text),
    Opt::required("hoh", Takes::Text),
    Opt::required("tui-units", Takes::Text),
    Opt::required("slice", Takes::Text),
    Opt::optional("no-expansion", Takes::Flag),
    Opt::required("plan", Takes::Text),
    Opt::required("arm", Takes::Text),
    Opt::required("edge", Takes::Text),
];

/// The `detach` command ([`OPTIONS`]): its status is the first one of its eight runs that is not 0.
pub fn run(argv: &[String]) -> R<i32> {
    let opts = Opts::parse(argv, &OPTIONS)?;
    let term = process()?;
    let dir = PathBuf::from(opts.get("dir")?);
    let project = PathBuf::from(opts.get("project")?);
    let plan = std::fs::read(opts.get("plan")?)?;
    if !matches!(
        Program::parse(&plan, &serde_json::from_slice(&plan)?)?,
        Program::Detach(_)
    ) {
        return Err("the detach's plan is another scenario's".into());
    }
    let admitted = |dir: PathBuf| {
        Driver::admitted(&opts, dir, &project, Arc::clone(&term), || Ok(plan.clone()))
    };
    let mut runs = Vec::new();
    for (k, unit) in opts.get("tui-units")?.split(',').enumerate() {
        let dir = dir.join((k + 1).to_string());
        std::fs::create_dir(&dir)?;
        let (d, start) = admitted(dir)?;
        runs.push((d, start, unit));
    }
    // The proxy's starter has no terminal and leaves no journal: the proxy's two lines go into each run's.
    let (mut root, _) = admitted(dir.clone())?;
    let ready = root.start_proxy(&opts, &project).map_err(|e| e.to_string());
    let link = |live: Live| -> R<Live> {
        let (arm, edge) = (opts.get("arm")?, opts.get("edge")?);
        Ok(live.linked(Link::open(Path::new(arm), Path::new(edge))?))
    };
    let (ready, link, opts, project) = (&ready, &link, &opts, &project);
    let ended = std::thread::scope(|scope| {
        let threads: Vec<_> = runs
            .into_iter()
            .map(|(mut d, start, unit)| {
                scope.spawn(move || -> R<(Driver, i32)> {
                    let live = ready
                        .as_ref()
                        .map_err(|e| e.clone().into())
                        .and_then(|ready| {
                            d.proxy_ready(ready);
                            let (master, slave) = super::open_pty(start.size)?;
                            d.opened = true;
                            let command = tui_command(opts, project, unit, slave)?;
                            d.released(start, master, command, unit.to_owned(), ready)
                        })
                        .and_then(link);
                    let (code, child) = d.attend(live)?;
                    d.reap(child);
                    Ok((d, code))
                })
            })
            .collect();
        threads
            .into_iter()
            .map(std::thread::ScopedJoinHandle::join)
            .collect::<Vec<_>>()
    });
    // Every TUI has ended: the one proxy's stop, its line in each journal, then each run's write-out.
    let proxy = root.stop_proxy();
    let refused = std::fs::read(dir.join(proxy_env::TOKEN_VERDICT)).unwrap_or_default();
    let refused = &refused;
    let status = std::thread::scope(|scope| {
        let threads: Vec<_> = ended
            .into_iter()
            .map(|run| {
                let (d, code) = run.map_err(|_| "a detach's thread panicked")??;
                d.proxy_ended(proxy.clone());
                Ok(scope.spawn(move || d.finish(code, refused, None)))
            })
            .collect::<Vec<R<_>>>();
        threads
            .into_iter()
            .map(|t| {
                t?.join()
                    .map_err(|_| "a detach's write-out panicked".into())
            })
            .collect::<Vec<R<i32>>>()
    });
    status
        .into_iter()
        .collect::<R<Vec<_>>>()
        .map(|all| all.into_iter().find(|s| *s != 0).unwrap_or(0))
}

/// The driver's ends of the two FIFOs to the lock poller (`lock_poll.py`), each a line of ASCII numbers: `<pid>` asks,
/// `<pid> <poll>` answers. Opened for both directions, so neither side's end is the other's end of file.
#[derive(Debug)]
pub struct Link {
    pub arm: OwnedFd,
    pub edge: OwnedFd,
}

impl Link {
    pub fn open(arm: &Path, edge: &Path) -> rustix::io::Result<Link> {
        use rustix::fs::{Mode, OFlags};
        let flags = OFlags::RDWR | OFlags::NONBLOCK | OFlags::CLOEXEC;
        Ok(Link {
            arm: rustix::fs::open(arm, flags, Mode::empty())?,
            edge: rustix::fs::open(edge, flags, Mode::empty())?,
        })
    }
}

fn timespec(ns: i64) -> rustix::event::Timespec {
    rustix::event::Timespec {
        tv_sec: ns / 1_000_000_000,
        tv_nsec: ns % 1_000_000_000,
    }
}

/// The poller's next word on its FIFO, within `wait_ns`: one whole line (a write this short is never cut).
pub fn poller_word(edge: &OwnedFd, wait_ns: i64) -> Result<Option<(u64, u64)>, String> {
    let mut fds = [rustix::event::PollFd::new(
        edge,
        rustix::event::PollFlags::IN,
    )];
    match rustix::event::poll(&mut fds, Some(&timespec(wait_ns))) {
        Ok(0) | Err(rustix::io::Errno::INTR) => return Ok(None),
        Ok(_) => {}
        Err(e) => return Err(e.to_string()),
    }
    let mut buf = [0u8; 64];
    let n = rustix::io::read(edge, &mut buf).map_err(|e| e.to_string())?;
    let word = std::str::from_utf8(&buf[..n]).ok();
    word.and_then(|w| w.strip_suffix('\n')?.split_once(' '))
        .and_then(|(who, poll)| Some((who.parse().ok()?, poll.parse().ok()?)))
        .map(Some)
        .ok_or_else(|| "the lock poller's word is not one line of two numbers".to_owned())
}

/// The end of the driver's own child `pid` within `limit_ns`: seen on its pidfd, read without reaping it, so its start time
/// is still /proc's.
pub fn child_end(pid: u32, limit_ns: i64) -> Result<Option<Left>, String> {
    use rustix::process::{Pid, PidfdFlags, WaitId, WaitIdOptions, pidfd_open, waitid};
    let why = |e: rustix::io::Errno| e.to_string();
    let pid = i32::try_from(pid).ok().and_then(Pid::from_raw);
    let pid = pid.ok_or("no pid")?;
    let fd = pidfd_open(pid, PidfdFlags::empty()).map_err(why)?;
    let end = parts::mono_ns().saturating_add(limit_ns);
    loop {
        let mut fds = [rustix::event::PollFd::new(
            &fd,
            rustix::event::PollFlags::IN,
        )];
        let left = end.saturating_sub(parts::mono_ns()).max(0);
        match rustix::event::poll(&mut fds, Some(&timespec(left))) {
            Ok(0) => return Ok(None),
            Ok(_) => break,
            Err(rustix::io::Errno::INTR) => {}
            Err(e) => return Err(why(e)),
        }
    }
    let options = WaitIdOptions::EXITED | WaitIdOptions::NOWAIT | WaitIdOptions::NOHANG;
    let status = waitid(WaitId::Pid(pid), options)
        .map_err(why)?
        .ok_or("the TUI ended and has no status")?;
    let start = crate::tui::start_time(pid.as_raw_nonzero().get().unsigned_abs());
    Ok(Some(Left {
        exit: status.exit_status(),
        signal: status.terminating_signal(),
        start_time: start.map_err(|e| e.to_string())?,
    }))
}
