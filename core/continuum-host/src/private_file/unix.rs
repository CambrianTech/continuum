use std::io;
use std::os::unix::fs::DirBuilderExt;
use std::path::Path;

use cap_std::fs::{Dir, File, MetadataExt, OpenOptions, OpenOptionsExt};

use super::{PrivateRefusal, Why};

/// Ours, and no permission bit for group or other.
fn ours_alone(mode: u32, uid: u32) -> Result<(), Why> {
    // SAFETY: geteuid has no preconditions and cannot fail.
    if uid != unsafe { libc::geteuid() } {
        return Err(Why::NotOurs);
    }
    if mode & 0o077 != 0 {
        return Err(Why::OpenToOthers);
    }
    Ok(())
}

pub(super) fn private_dir(path: &Path) -> Result<Dir, PrivateRefusal> {
    match std::fs::DirBuilder::new().mode(0o700).create(path) {
        Ok(()) => {}
        Err(there) if there.kind() == io::ErrorKind::AlreadyExists => {}
        Err(failed) => return Err(failed.into()),
    }
    // the name itself, not what a link at it points to; then the handle we hold must be that same directory
    let named = std::fs::symlink_metadata(path)?;
    if !named.is_dir() {
        return Err(Why::NotADirectory.into());
    }
    let dir = Dir::open_ambient_dir(path, cap_std::ambient_authority())?;
    let held = dir.dir_metadata()?;
    if (held.dev(), held.ino()) != (std::os::unix::fs::MetadataExt::dev(&named), std::os::unix::fs::MetadataExt::ino(&named)) {
        return Err(Why::NotADirectory.into());
    }
    ours_alone(held.mode(), held.uid())?;
    Ok(dir)
}

/// A staging file nobody else can read, from its first byte.
pub(super) fn create_private(dir: &Dir, name: &str) -> io::Result<File> {
    dir.open_with(name, OpenOptions::new().write(true).create_new(true).mode(0o600))
}

/// The private file at `name` and how many names it has, or `None` when nothing is there.
pub(super) fn open_private(dir: &Dir, name: &Path) -> Result<Option<(File, u64)>, PrivateRefusal> {
    let named = match dir.symlink_metadata(name) {
        Ok(named) => named,
        Err(absent) if absent.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(failed) => return Err(failed.into()),
    };
    if !named.is_file() {
        return Err(Why::NotAFile.into());
    }
    let file = dir.open(name)?;
    let held = file.metadata()?;
    if (held.dev(), held.ino()) != (named.dev(), named.ino()) {
        return Err(Why::NotAFile.into());
    }
    ours_alone(held.mode(), held.uid())?;
    Ok(Some((file, held.nlink())))
}
