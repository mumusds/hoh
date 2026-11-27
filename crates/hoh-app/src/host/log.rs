//! Byte-bounded host diagnostics. Attempt logs are evidence and never enter this writer.

use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Debug)]
pub struct RotatingLog {
    file: File,
    path: PathBuf,
    bytes: u64,
    limit: u64,
    segments: u32,
}

impl RotatingLog {
    pub fn open(path: &Path, segment_bytes: u64, segments: u32) -> io::Result<Self> {
        if path.file_name().is_none_or(|n| n != "host.log")
            || segment_bytes == 0
            || !(2..=64).contains(&segments)
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "host.log requires a positive segment size and 2..64 segments",
            ));
        }
        let file = open(path)?;
        let bytes = file.metadata()?.len();
        let mut log = Self {
            file,
            path: path.to_owned(),
            bytes,
            limit: segment_bytes,
            segments,
        };
        let mut old = Vec::new();
        for n in (0..64).rev() {
            let name = if n == 0 {
                path.to_owned()
            } else {
                log.segment(n)
            };
            let input = OpenOptions::new()
                .read(true)
                .custom_flags(
                    (rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK).bits() as i32,
                )
                .open(&name);
            match input {
                Ok(file) if file.metadata()?.is_file() => old.push((name, file)),
                Ok(_) => {
                    return Err(io::Error::other(
                        "host diagnostic segment is not a regular file",
                    ));
                }
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => return Err(e),
            }
        }
        if old
            .iter()
            .any(|(_, file)| file.metadata().is_ok_and(|m| m.len() > segment_bytes))
        {
            // Repartition old diagnostics after a size change; open descriptors preserve their byte stream.
            for (name, _) in &old {
                remove_if_present(name)?;
            }
            log.file = open(path)?;
            log.bytes = 0;
            for (_, mut input) in old {
                io::copy(&mut input, &mut log)?;
            }
        } else {
            for n in segments..64 {
                remove_if_present(&log.segment(n))?;
            }
        }
        Ok(log)
    }

    fn segment(&self, n: u32) -> PathBuf {
        self.path.with_file_name(format!("host.log.{n}"))
    }

    fn rotate(&mut self) -> io::Result<()> {
        self.file.flush()?;
        remove_if_present(&self.segment(self.segments - 1))?;
        for n in (1..self.segments - 1).rev() {
            match std::fs::rename(self.segment(n), self.segment(n + 1)) {
                Ok(()) => {}
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => return Err(e),
            }
        }
        std::fs::rename(&self.path, self.segment(1))?;
        self.file = open(&self.path)?;
        self.bytes = 0;
        Ok(())
    }
}

fn open(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .custom_flags((rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK).bits() as i32)
        .open(path)
}

fn remove_if_present(path: &Path) -> io::Result<()> {
    match std::fs::remove_file(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        other => other,
    }
}

impl Write for RotatingLog {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.is_empty() {
            return Ok(0);
        }
        if self.bytes == self.limit {
            self.rotate()?;
        }
        let n = bytes.len().min((self.limit - self.bytes) as usize);
        let written = self.file.write(&bytes[..n])?;
        self.bytes += written as u64;
        Ok(written)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}

/// Owns the fd-2 redirect and its drain thread. Shutdown restores stderr before draining the pipe.
#[derive(Debug)]
pub struct StderrLog {
    original: rustix::fd::OwnedFd,
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<io::Result<()>>>,
}

impl StderrLog {
    pub fn start(path: &Path, segment_bytes: u64, segments: u32) -> io::Result<Self> {
        let mut log = RotatingLog::open(path, segment_bytes, segments)?;
        let original = rustix::io::dup(std::io::stderr())?;
        rustix::io::fcntl_setfd(&original, rustix::io::FdFlags::CLOEXEC)?;
        let fallback = rustix::io::dup(&original)?;
        rustix::io::fcntl_setfd(&fallback, rustix::io::FdFlags::CLOEXEC)?;
        let (input, output) = rustix::pipe::pipe_with(rustix::pipe::PipeFlags::CLOEXEC)?;
        rustix::fs::fcntl_setfl(&input, rustix::fs::OFlags::NONBLOCK)?;
        let stop = Arc::new(AtomicBool::new(false));
        let stopping = stop.clone();
        let thread = std::thread::Builder::new()
            .name("hoh-host-log".into())
            .spawn(move || {
                let mut input = File::from(input);
                let mut fallback = File::from(fallback);
                let mut failure = None;
                let mut buf = [0; 65536];
                let mut deadline = None;
                loop {
                    if stopping.load(Ordering::Acquire) && deadline.is_none() {
                        deadline =
                            Some(std::time::Instant::now() + std::time::Duration::from_secs(2));
                    }
                    if deadline.is_some_and(|d| std::time::Instant::now() >= d) {
                        return Err(io::Error::new(
                            io::ErrorKind::TimedOut,
                            "host diagnostic pipe still receiving during shutdown",
                        ));
                    }
                    match input.read(&mut buf) {
                        Ok(0) => break,
                        Ok(n) => {
                            if failure.is_none() {
                                if let Err(error) = log.write_all(&buf[..n]) {
                                    // Restore a live sink before the pipe reader can disappear. Descendants that
                                    // already inherited the pipe are still drained; never log recursively to fd 2.
                                    let _ = rustix::stdio::dup2_stderr(&fallback);
                                    let _ = writeln!(
                                        fallback,
                                        "hoh host: diagnostic log failed: {error}; stderr restored"
                                    );
                                    let _ = fallback.write_all(&buf[..n]);
                                    failure = Some(error);
                                }
                            } else {
                                let _ = fallback.write_all(&buf[..n]);
                            }
                        }
                        Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                        Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                            if deadline.is_some() {
                                break;
                            }
                            let mut fds = [rustix::event::PollFd::new(
                                &input,
                                rustix::event::PollFlags::IN,
                            )];
                            let timeout = rustix::event::Timespec {
                                tv_sec: 0,
                                tv_nsec: 100_000_000,
                            };
                            match rustix::event::poll(&mut fds, Some(&timeout)) {
                                Ok(_) | Err(rustix::io::Errno::INTR) => {}
                                Err(e) => return Err(e.into()),
                            }
                        }
                        Err(e) => return Err(e),
                    }
                }
                if let Some(error) = failure {
                    Err(error)
                } else {
                    log.flush()
                }
            })?;
        if let Err(e) = rustix::stdio::dup2_stderr(&output) {
            drop(output);
            stop.store(true, Ordering::Release);
            let _ = thread.join();
            return Err(e.into());
        }
        Ok(Self {
            original,
            stop,
            thread: Some(thread),
        })
    }

    pub fn finish(mut self) -> io::Result<()> {
        self.close()
    }

    fn close(&mut self) -> io::Result<()> {
        let Some(thread) = self.thread.take() else {
            return Ok(());
        };
        let restored = rustix::stdio::dup2_stderr(&self.original);
        self.stop.store(true, Ordering::Release);
        let drained = thread
            .join()
            .map_err(|_| io::Error::other("host log thread panicked"))?;
        restored?;
        drained
    }
}

impl Drop for StderrLog {
    fn drop(&mut self) {
        if let Err(e) = self.close() {
            eprintln!("hoh host: diagnostic log: {e}");
        }
    }
}
