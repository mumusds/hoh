//! Exact-resource ownership for the local-only measurement infrastructure.
use crate::Result;
use std::fs;
use std::io::{BufWriter, Read, Write};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Output, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

pub fn output(command: &mut Command) -> Result<Output> {
    let out = command.output()?;
    if !out.status.success() {
        return Err(format!(
            "{command:?}: {}: {}",
            out.status,
            String::from_utf8_lossy(&out.stderr)
        )
        .into());
    }
    Ok(out)
}

pub fn string(command: &mut Command) -> Result<String> {
    Ok(String::from_utf8(output(command)?.stdout)?
        .trim_end()
        .to_owned())
}

pub fn quote(path: impl AsRef<std::ffi::OsStr>) -> String {
    format!(
        "'{}'",
        path.as_ref().to_string_lossy().replace('\'', "'\\''")
    )
}

pub fn test_infra(root: &Path) -> Result<serde_json::Value> {
    let path = std::env::var_os("HOH_TEST_INFRA")
        .map(PathBuf::from)
        .unwrap_or_else(|| root.join(".hoh-dev/test-infra.json"));
    Ok(serde_json::from_slice(&fs::read(path)?)?)
}

#[derive(Debug)]
pub struct Temp {
    pub path: PathBuf,
    device: u64,
    inode: u64,
}

impl Temp {
    pub fn new(fallback_parent: &Path) -> Result<Self> {
        let path = PathBuf::from(string(
            Command::new("mktemp")
                .args(["-d", "-p"])
                .arg(development_parent(fallback_parent)?)
                .arg("m4t07-s4a-XXXXXXXX"),
        )?);
        let meta = fs::symlink_metadata(&path)?;
        let owned = Self {
            path,
            device: meta.dev(),
            inode: meta.ino(),
        };
        fs::write(
            owned.path.join("owner.json"),
            serde_json::to_vec(&serde_json::json!({
                "pid":std::process::id(), "start":start(std::process::id())?, "path":owned.path,
                "device":meta.dev(), "inode":meta.ino()
            }))?,
        )?;
        Ok(owned)
    }
}

pub fn development_parent(fallback_parent: &Path) -> Result<PathBuf> {
    if let Some(path) = std::env::var_os("HOH_WIDTH_TEMP_PARENT") {
        return Ok(PathBuf::from(path));
    }
    let common = Command::new("git")
        .args(["rev-parse", "--path-format=absolute", "--git-common-dir"])
        .output();
    let Ok(common) = common else {
        return Ok(fallback_parent.to_owned());
    };
    if !common.status.success() {
        return Ok(fallback_parent.to_owned());
    }
    let common = PathBuf::from(String::from_utf8(common.stdout)?.trim());
    Ok(common
        .parent()
        .and_then(Path::parent)
        .ok_or("set HOH_WIDTH_TEMP_PARENT to the development directory")?
        .to_owned())
}

impl Drop for Temp {
    fn drop(&mut self) {
        if let Ok(meta) = fs::symlink_metadata(&self.path)
            && meta.is_dir()
            && meta.dev() == self.device
            && meta.ino() == self.inode
            && let Err(error) = fs::remove_dir_all(&self.path)
        {
            let _ = writeln!(
                std::io::stderr(),
                "cannot remove owned directory {}: {error}",
                self.path.display()
            );
        }
    }
}

pub fn start(pid: u32) -> Result<String> {
    let stat = fs::read_to_string(format!("/proc/{pid}/stat"))?;
    Ok(stat
        .rsplit_once(") ")
        .ok_or("process stat")?
        .1
        .split_whitespace()
        .nth(19)
        .ok_or("process start time")?
        .to_owned())
}

#[derive(Debug)]
pub struct Process {
    pub child: Child,
    pub start: String,
}

impl Process {
    pub fn new(mut child: Child, dir: &Path, name: &str) -> Result<Self> {
        let started = match start(child.id()) {
            Ok(value) => value,
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(error);
            }
        };
        let registered = fs::write(
            dir.join(format!("{name}.owner.json")),
            serde_json::to_vec(&serde_json::json!({
                "pid":child.id(), "start":started, "name":name
            }))?,
        );
        if let Err(error) = registered {
            let _ = child.kill();
            let _ = child.wait();
            return Err(error.into());
        }
        Ok(Self {
            child,
            start: started,
        })
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        // An unreaped Child cannot have its PID reused. Also verify the registered kernel start time.
        if self.child.try_wait().ok().flatten().is_none() {
            if start(self.child.id()).is_ok_and(|at| at == self.start) {
                let _ = self.child.kill();
            }
            let _ = self.child.wait();
        }
    }
}

pub fn interrupted(stop: &Arc<AtomicBool>) -> Result {
    if stop.load(Ordering::SeqCst) {
        Err("measurement interrupted".into())
    } else {
        Ok(())
    }
}

pub fn digest(path: &Path) -> Result<String> {
    use sha2::{Digest, Sha256};
    let mut file = fs::File::open(path)?;
    let mut hash = Sha256::new();
    let mut buf = [0u8; 65536];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hash.update(&buf[..n]);
    }
    Ok(hash
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect())
}

/// Close the producer before reaping gzip, including on an error or cancellation. A killed compressor would discard
/// the very completed probes needed to diagnose a failed run; the process guard alone is not sufficient here.
#[derive(Debug)]
pub struct RawReport {
    input: Option<BufWriter<ChildStdin>>,
    process: Process,
    closed: bool,
}

impl RawReport {
    pub fn new(out: &Path, path: &str) -> Result<Self> {
        let file = fs::File::create(out.join(format!("raw/{path}.jsonl.gz")))?;
        let mut child = Command::new("gzip")
            .args(["-n", "-1", "-c"])
            .stdin(Stdio::piped())
            .stdout(file)
            .spawn()?;
        let input = child.stdin.take().ok_or("gzip input")?;
        Ok(Self {
            input: Some(BufWriter::new(input)),
            process: Process::new(child, out, "gzip")?,
            closed: false,
        })
    }

    pub fn record(&mut self, value: &impl serde::Serialize) -> Result {
        let input = self.input.as_mut().ok_or("raw report is closed")?;
        serde_json::to_writer(&mut *input, value)?;
        input.write_all(b"\n")?;
        Ok(())
    }

    pub fn finish(&mut self) -> Result {
        if self.closed {
            return Ok(());
        }
        self.closed = true;
        let flushed = self.input.take().map(|mut input| input.flush()).transpose();
        // Taking and dropping the writer sends EOF, so gzip finishes its trailer even after the caller failed.
        let status = self.process.child.wait()?;
        flushed?;
        if !status.success() {
            return Err(format!("raw report compressor: {status}").into());
        }
        Ok(())
    }
}

impl Drop for RawReport {
    fn drop(&mut self) {
        if let Err(error) = self.finish() {
            let _ = writeln!(std::io::stderr(), "raw report cleanup: {error}");
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn an_error_preserves_completed_raw_records_and_the_gzip_trailer() {
        let root = crate::repository_root(&std::env::current_dir().unwrap()).unwrap();
        let temp = Temp::new(root.parent().unwrap()).unwrap();
        fs::create_dir(temp.path.join("raw")).unwrap();
        let failed = (|| -> Result {
            let mut raw = RawReport::new(&temp.path, "synthetic").unwrap();
            raw.record(&serde_json::json!({"item":[65], "repetitions":[1,1]}))?;
            Err("deliberate failure after a completed probe".into())
        })();
        assert!(failed.is_err());
        let bytes = output(
            Command::new("gzip")
                .arg("-dc")
                .arg(temp.path.join("raw/synthetic.jsonl.gz")),
        )
        .unwrap()
        .stdout;
        let value: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(value["item"], serde_json::json!([65]));
        assert_eq!(value["repetitions"], serde_json::json!([1, 1]));
    }
}
