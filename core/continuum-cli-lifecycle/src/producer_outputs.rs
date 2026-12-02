//! A build script's produced outputs, walked and digested once. The one owner of reading a native producer's
//! children (`build/`, `lib/` under its OUT_DIR): the cache custody receipt hashes this walk
//! (`cargo_cache_custody`), and the node's native build cache restores and publishes from it (`llama/native_cache`).
//! Both read every file through here, so a file is read and digested once per build, never by two walkers.
//!
//! Included by path into the llama build script as well as compiled into this crate, so it depends only on what a
//! build script can: std, sha2 and continuum-host's link check.

use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

/// One entry under a producer's children, relative to its OUT_DIR, `/`-separated.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub relative: String,
    pub kind: Kind,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Kind {
    Dir,
    File { len: u64, digest: [u8; 32] },
}

/// Every entry under `out`'s `children`, in sorted order, each file digested. A link, or anything that is neither a
/// file nor a directory, is refused: a producer owns only what it wrote.
pub fn walk(out: &Path, children: &[&str]) -> io::Result<Vec<Entry>> {
    let mut entries = Vec::new();
    for child in children {
        visit(&out.join(child), out, &mut entries)?;
    }
    Ok(entries)
}

fn visit(path: &Path, root: &Path, entries: &mut Vec<Entry>) -> io::Result<()> {
    let metadata = fs::symlink_metadata(path)?;
    if continuum_host::link_kind::is_link(&metadata) || (!metadata.is_file() && !metadata.is_dir()) {
        return Err(io::Error::other(NotOwned { path: path.to_path_buf() }));
    }
    let relative = path.strip_prefix(root).map_err(io::Error::other)?.to_string_lossy().replace('\\', "/");
    if metadata.is_dir() {
        entries.push(Entry { relative, kind: Kind::Dir });
        let mut children = fs::read_dir(path)?.map(|entry| entry.map(|entry| entry.path())).collect::<io::Result<Vec<PathBuf>>>()?;
        children.sort();
        for child in children {
            visit(&child, root, entries)?;
        }
    } else {
        entries.push(Entry { relative, kind: Kind::File { len: metadata.len(), digest: digest_file(path)? } });
    }
    Ok(())
}

/// A link, or an entry that is neither a file nor a directory, under a producer's children: not the producer's.
#[derive(Debug)]
pub struct NotOwned {
    pub path: PathBuf,
}

impl std::fmt::Display for NotOwned {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} is not an entry the producer owns", self.path.display())
    }
}

impl std::error::Error for NotOwned {}

/// One file's sha256, streamed.
pub fn digest_file(path: &Path) -> io::Result<[u8; 32]> {
    let mut file = fs::File::open(path)?;
    let mut hash = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        hash.update(&buffer[..n]);
    }
    Ok(hash.finalize().into())
}

/// Hex of a digest, for a manifest line or a receipt.
pub fn hex(digest: &[u8; 32]) -> String {
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}
