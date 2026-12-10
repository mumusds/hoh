//! An owned, pinned staging file for bounded object producers. Publication still uses put_file_checked.
use super::{STAGED, pins, stage_pin, state_dir};
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;

#[derive(Debug)]
pub struct StagedFile {
    project: PathBuf,
    relative: String,
    path: PathBuf,
    file: std::fs::File,
    identity: (u64, u64),
    removed: bool,
    _pin: pins::Pin,
}
impl StagedFile {
    pub fn create(project: &Path) -> io::Result<Self> {
        state_dir(project)?;
        let staging = project.join(".hoh/objects/staging");
        std::fs::create_dir_all(&staging)?;
        for _ in 0..1_000 {
            let relative = format!(
                ".hoh/objects/staging/.{}.{}",
                std::process::id(),
                STAGED.fetch_add(1, Ordering::Relaxed)
            );
            let path = project.join(&relative);
            let pin = stage_pin(project, &path)?;
            let file = match std::fs::File::create_new(&path) {
                Ok(file) => file,
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(error),
            };
            let metadata = file.metadata()?;
            return Ok(Self {
                project: project.to_owned(),
                relative,
                path,
                file,
                identity: (metadata.dev(), metadata.ino()),
                removed: false,
                _pin: pin,
            });
        }
        Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "no unused staging name",
        ))
    }
    pub fn file(&mut self) -> &mut std::fs::File {
        &mut self.file
    }
    pub fn path(&self) -> &Path {
        &self.path
    }
    pub fn remove(&mut self) -> io::Result<()> {
        if self.removed {
            return Ok(());
        }
        match super::paths::remove_managed(
            &self.project,
            &self.relative,
            self.identity.0,
            self.identity.1,
        ) {
            Ok(true) => {
                self.removed = true;
                Ok(())
            }
            // Never remove a file that replaced the one this instance created.
            Ok(false) => Err(io::Error::other("staging file identity changed")),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                self.removed = true;
                Ok(())
            }
            Err(error) => Err(error),
        }
    }
}
impl Drop for StagedFile {
    fn drop(&mut self) {
        let _ = self.remove();
    }
}
