//! Bounding a file that ANOTHER process holds open for append, as launchd does the core's stderr. Replacing it would
//! leave that process writing to a file with no name, so it is emptied in place and its open handle goes on writing.

use std::fs::{File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

/// Keep the newest `bytes` of `path` beside it as `<path>.1` and empty `path` in place, when it holds more than
/// `bytes`. Nothing bounded the core's stderr file: 1.9 GB on the M5 (2026-12-17).
pub fn keep_newest_beside(path: &Path, bytes: u64) -> io::Result<()> {
    let len = match std::fs::metadata(path) {
        Ok(meta) => meta.len(),
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    if len <= bytes {
        return Ok(());
    }
    let mut kept = path.as_os_str().to_os_string();
    kept.push(".1");
    let mut from = File::open(path)?;
    from.seek(SeekFrom::Start(len - bytes))?;
    io::copy(&mut from.take(bytes), &mut File::create(PathBuf::from(kept))?)?;
    OpenOptions::new().write(true).open(path)?.set_len(0)
}
