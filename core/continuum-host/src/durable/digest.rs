//! A file's length and SHA-256, read in bounded pieces: the one place a file on disk is hashed (a migration's archived
//! originals, an installed binary against its slot, an image recorded at teardown). Never a whole-file read into memory:
//! a mind's KV file is gigabytes.

use std::io::Read;
use std::path::Path;

use sha2::{Digest, Sha256};

/// What a file's bytes read back to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileDigest {
    pub bytes: u64,
    pub sha256: [u8; 32],
}

impl FileDigest {
    /// The digest as lowercase hex, for a human or a record that names it in text.
    pub fn hex(&self) -> String {
        self.sha256.iter().map(|b| format!("{b:02x}")).collect()
    }
}

/// One read of [`digest`]: 1 MiB, so a gigabyte file is a thousand reads and one buffer.
const PIECE: usize = 1 << 20;

/// Hash the file at `path` by reading it.
pub fn digest(path: &Path) -> std::io::Result<FileDigest> {
    let mut file = std::fs::File::open(path)?;
    let mut hash = Sha256::new();
    let mut piece = vec![0u8; PIECE]; // cold: one buffer per hashed file
    let mut bytes = 0u64;
    loop {
        let read = match file.read(&mut piece) {
            Ok(0) => break,
            Ok(read) => read,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        let part = piece.get(..read).ok_or_else(|| std::io::Error::other("a read returned more than its buffer"))?;
        hash.update(part);
        bytes += read as u64;
    }
    Ok(FileDigest { bytes, sha256: hash.finalize().into() })
}

#[cfg(test)]
mod tests {
    use super::*;

    // what this catches: a digest that differs from SHA-256 of the whole file when it spans several pieces, or a length
    // that miscounts a short final read.
    #[test]
    fn a_file_over_several_pieces_hashes_as_its_whole_bytes() {
        let dir = tempfile::tempdir().expect("test: a temp dir"); // expect: the test's own precondition
        let bytes: Vec<u8> = (0..(PIECE * 2 + 17)).map(|i| (i % 251) as u8).collect();
        let path = dir.path().join("f");
        std::fs::write(&path, &bytes).expect("test: writes"); // expect: the test's own precondition
        let got = digest(&path).expect("test: hashes"); // expect: the test's own precondition
        let want: [u8; 32] = Sha256::digest(&bytes).into();
        assert_eq!((got.bytes, got.sha256), (bytes.len() as u64, want));
        assert_eq!(got.hex().len(), 64);
    }
}
