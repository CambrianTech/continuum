//! A log file one process appends to. The only two opens a log needs: the owner's own appends,
//! and the handle a child is handed as its stdout/stderr. Neither replaces bytes, so neither is a
//! placement; they live beside it so `OpenOptions` chains that write have one owner.

use std::fs::{File, OpenOptions};
use std::io::{self, Seek, SeekFrom};
use std::path::Path;

/// The parent's OWN notes: `.append(true)` is the atomic append (FILE_APPEND_DATA positions every
/// write at the end, whoever else is writing). Only a CHILD needs [`open_for_child`] (Fable, #4233).
pub fn open_append(path: &Path) -> io::Result<File> {
    OpenOptions::new().create(true).append(true).open(path)
}

/// A log handle a CHILD can be handed as its stdout/stderr. NOT `.append(true)`: on Windows that
/// opens the handle with FILE_APPEND_DATA and no FILE_WRITE_DATA, and an MSYS bash handed such a
/// handle as its stdout exits 1 before running a line (every unattended deploy on the 5090 died in
/// one second with an EMPTY log, 2026-09-19). Full write access, positioned at the end: the same
/// append, in a handle every child accepts.
pub fn open_for_child(path: &Path) -> io::Result<File> {
    let mut file = OpenOptions::new().create(true).write(true).open(path)?;
    file.seek(SeekFrom::End(0))?;
    Ok(file)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};

    // what this catches: a child handle that truncates the log or starts at the front would
    // overwrite the consumer's earlier notes.
    #[test]
    fn child_handle_continues_after_existing_bytes() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("log");
        open_append(&path).expect("append").write_all(b"one\n").expect("write");
        open_for_child(&path).expect("child").write_all(b"two\n").expect("write");
        let mut text = String::new();
        File::open(&path).expect("open").read_to_string(&mut text).expect("read");
        assert_eq!(text, "one\ntwo\n");
    }
}
