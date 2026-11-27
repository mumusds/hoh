//! Descriptor-relative access: registered paths never follow intermediate or final symlinks.
use rustix::fs::{Mode, OFlags, open, openat};
use std::io;
use std::path::{Component, Path};

pub(super) fn parent(
    root: &Path,
    path: &str,
) -> io::Result<(rustix::fd::OwnedFd, std::ffi::OsString)> {
    let components = Path::new(path).components().collect::<Vec<_>>();
    if components.is_empty()
        || components
            .iter()
            .any(|c| !matches!(c, Component::Normal(_)))
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "object path must be project-relative normal components",
        ));
    }
    let mut dir = open(
        root,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
    )?;
    for c in &components[..components.len() - 1] {
        dir = openat(
            &dir,
            c.as_os_str(),
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )?;
    }
    Ok((dir, components[components.len() - 1].as_os_str().to_owned()))
}

pub fn open_relative(root: &Path, path: &str) -> io::Result<std::fs::File> {
    let (dir, name) = parent(root, path)?;
    let file = std::fs::File::from(openat(
        &dir,
        name,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::empty(),
    )?);
    if !file.metadata()?.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "object is not a regular file",
        ));
    }
    Ok(file)
}

/// The GC's only unlink operation, limited to its object tree and staging directory.
pub(crate) fn remove_managed(root: &Path, path: &str, dev: u64, ino: u64) -> io::Result<bool> {
    use std::os::unix::fs::MetadataExt;
    if !(path.starts_with(".hoh/objects/sha256/") || path.starts_with(".hoh/objects/staging/")) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "outside the managed object tree",
        ));
    }
    let (dir, name) = parent(root, path)?;
    let file = std::fs::File::from(openat(
        &dir,
        &name,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::empty(),
    )?);
    let m = file.metadata()?;
    if !m.is_file() || m.dev() != dev || m.ino() != ino {
        return Ok(false);
    }
    rustix::fs::unlinkat(&dir, name, rustix::fs::AtFlags::empty())?;
    rustix::fs::fsync(&dir)?;
    Ok(true)
}
