//! No adapter yet. A file here is private only under a DACL that names this user alone, set before the first
//! byte and read back; the profile's inherited permissions are not that. Until it exists every call refuses.

use std::io;
use std::path::Path;

use cap_std::fs::{Dir, File};

use super::PrivateRefusal;

pub(super) fn private_dir(_path: &Path) -> Result<Dir, PrivateRefusal> {
    Err(PrivateRefusal::Unsupported)
}

pub(super) fn create_private(_dir: &Dir, _name: &str) -> io::Result<File> {
    Err(io::Error::new(io::ErrorKind::Unsupported, "no verified owner-only file on Windows yet"))
}

pub(super) fn open_private(_dir: &Dir, _name: &Path) -> Result<Option<(File, u64)>, PrivateRefusal> {
    Err(PrivateRefusal::Unsupported)
}
