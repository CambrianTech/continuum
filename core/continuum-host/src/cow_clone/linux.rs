//! btrfs and XFS: `FICLONE` for one file, `cp --reflink` for a tree.

use std::io;
use std::path::Path;

pub fn cp_args() -> &'static [&'static str] {
    &["--reflink=auto", "-R"]
}

pub fn clone_file(from: &Path, to: &Path) -> io::Result<()> {
    use std::os::fd::AsRawFd;
    let source = std::fs::File::open(from)?;
    let made = std::fs::OpenOptions::new().write(true).create_new(true).open(to)?;
    // SAFETY: both descriptors are open for the call, which takes the source's as its one argument.
    if unsafe { libc::ioctl(made.as_raw_fd(), libc::FICLONE, source.as_raw_fd()) } == 0 {
        return Ok(());
    }
    let why = io::Error::last_os_error();
    drop(made);
    std::fs::remove_file(to)?;
    match why.raw_os_error() {
        // a filesystem without the call answers any of the three (ioctl_ficlone(2))
        Some(libc::EOPNOTSUPP | libc::EINVAL | libc::ENOTTY) => Err(io::ErrorKind::Unsupported.into()),
        Some(_) | None => Err(why),
    }
}
