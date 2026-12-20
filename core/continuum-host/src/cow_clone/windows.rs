//! NTFS shares no blocks between files. ReFS can (`FSCTL_DUPLICATE_EXTENTS_TO_FILE`); no node keeps its state on it yet.

use std::io;
use std::path::Path;

pub fn cp_args() -> &'static [&'static str] {
    &["--reflink=auto", "-R"]
}

pub fn clone_file(_from: &Path, _to: &Path) -> io::Result<()> {
    Err(io::ErrorKind::Unsupported.into())
}
