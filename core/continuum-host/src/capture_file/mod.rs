//! A file one capture owns for a child's output (`bounded_command::capture`), never a pipe: nothing stalls on a full
//! pipe, a descendant that inherits the stream cannot hold the capture past its deadline, and no reader thread leaks.
//! The bytes never persist, by the OS itself: Unix unlinks the file the moment it opens (the open handle keeps it, and an
//! unlink that fails refuses the capture rather than writing to a named file); Windows opens it delete-on-close, so the
//! file goes when its last handle closes, a forced exit included. What differs by OS is only that open. The snapshot
//! reads by position: on Unix that leaves the shared write offset alone, so a surviving descendant keeps appending;
//! on Windows `seek_read` moves it, which is harmless only because a probe there must not fork (nothing writes on).

use std::fs::File;
use std::path::PathBuf;
use std::process::Stdio;

#[cfg_attr(unix, path = "unix.rs")]
#[cfg_attr(windows, path = "windows.rs")]
mod os;

pub struct CaptureFile {
    file: File,
}

impl CaptureFile {
    pub fn new() -> std::io::Result<Self> {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let path: PathBuf =
            std::env::temp_dir().join(format!("continuum-capture-{}-{n}", std::process::id()));
        Ok(Self {
            file: os::open_anonymous(&path)?,
        })
    }

    /// A handle a child writes its stream through.
    pub fn stdio(&self) -> std::io::Result<Stdio> {
        self.file.try_clone().map(Stdio::from)
    }

    /// At most `limit` bytes from the start, and whether the file held more.
    pub fn snapshot(&self, limit: usize) -> (String, bool) {
        let mut bytes = vec![0u8; limit + 1];
        let mut filled = 0;
        while filled < bytes.len() {
            match crate::positioned::read_at(&self.file, &mut bytes[filled..], filled as u64) {
                Ok(0) | Err(_) => break,
                Ok(n) => filled += n,
            }
        }
        let truncated = filled > limit;
        bytes.truncate(filled.min(limit));
        (String::from_utf8_lossy(&bytes).into_owned(), truncated)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    // what this catches: a snapshot that loses the bytes written through the child's handle, or misreports the cap.
    #[test]
    fn a_snapshot_reads_what_was_written_and_says_when_it_was_cut() {
        let capture = CaptureFile::new().expect("test: a capture file");
        let mut writer = capture.file.try_clone().expect("test: a writer");
        writer.write_all(b"hello world").expect("test: write");
        assert_eq!(capture.snapshot(64), ("hello world".to_string(), false));
        assert_eq!(capture.snapshot(5), ("hello".to_string(), true));
    }
}
