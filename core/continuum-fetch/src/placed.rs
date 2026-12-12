//! The two fetches a repo's small and already-present files need, beside the ranged one:
//!
//! - [`Downloader::fetch_git_blob`]: a file kept in git (config, tokenizer) has no content
//!   sha256, only its git object id, the sha1 of `blob <len>\0` followed by its bytes. It is
//!   kilobytes, so it is read whole, checked against that id, and placed.
//! - [`place_local`]: bytes already on this node (a model hf-hub pulled before into its cache,
//!   where an LFS blob is named by its sha256) are linked into place instead of downloaded
//!   again. The local tier is the cheapest source (GENOME-FOUNDRY-SENTINEL.md Part 10, point 5);
//!   the caller's verified fetch then checks the placed bytes like any others.

use std::path::Path;

use continuum_proving_types::closed::GitSha;
use sha1::Digest;

use crate::downloader::{part_path, DownloadError, Downloader};

/// The git object id of `bytes` as a blob: lowercase hex sha1 of `blob <len>\0` + bytes.
pub fn git_blob_id(bytes: &[u8]) -> String {
    let mut hasher = sha1::Sha1::new();
    hasher.update(format!("blob {}\0", bytes.len()).as_bytes());
    hasher.update(bytes);
    hasher.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

impl Downloader {
    /// Fetch a file kept in git into `dest`, placed only when its bytes are the blob `id` names.
    /// A present `dest` that already is that blob is a hit with no network.
    pub async fn fetch_git_blob(&self, url: &str, dest: &Path, id: &GitSha) -> Result<u64, DownloadError> {
        let expected = String::from(id.clone());
        let io = |path: &Path| {
            let path = path.to_path_buf();
            move |source| DownloadError::Io { path, source }
        };
        if let Ok(present) = tokio::fs::read(dest).await {
            if git_blob_id(&present) == expected {
                return Ok(present.len() as u64);
            }
        }
        let http = |source| DownloadError::Http { url: url.to_string(), source };
        let bytes = self.client.get(url).send().await.and_then(|r| r.error_for_status()).map_err(http)?.bytes().await.map_err(http)?;
        let actual = git_blob_id(&bytes);
        if actual != expected {
            return Err(DownloadError::Checksum { url: url.to_string(), expected, actual });
        }
        if let Some(parent) = dest.parent() {
            tokio::fs::create_dir_all(parent).await.map_err(io(parent))?;
        }
        let part = part_path(dest);
        tokio::fs::write(&part, &bytes).await.map_err(io(&part))?;
        tokio::fs::rename(&part, dest).await.map_err(io(&part))?;
        Ok(bytes.len() as u64)
    }
}

/// Put the local file `from` at `dest` without downloading it: a hard link on the same volume
/// (no bytes copied, no second copy on disk), a copy when `dest` is on another volume. A `dest`
/// already present is left alone. The bytes are not trusted here: the caller's verified fetch
/// hashes `dest` next and re-fetches over it if it is not the file it wants.
pub fn place_local(from: &Path, dest: &Path) -> Result<(), DownloadError> {
    let io = |path: &Path| {
        let path = path.to_path_buf();
        move |source| DownloadError::Io { path, source }
    };
    if dest.exists() {
        return Ok(());
    }
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent).map_err(io(parent))?;
    }
    match std::fs::hard_link(from, dest) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::CrossesDevices => {
            let part = part_path(dest);
            std::fs::copy(from, &part).map_err(io(&part))?;
            std::fs::rename(&part, dest).map_err(io(&part))
        }
        Err(e) => Err(DownloadError::Io { path: dest.to_path_buf(), source: e }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // what this catches: the blob id is git's own, so a config file verifies against the oid
    // HF's tree lists for it (`git hash-object` of "hello\n" is ce0136…).
    #[test]
    fn a_git_blob_id_is_gits_own() {
        assert_eq!(git_blob_id(b"hello\n"), "ce013625030ba8dba906f756967f9e9ca394464a");
        assert_eq!(git_blob_id(b""), "e69de29bb2d1d6434b8b29ae775ad8c2e48c5391");
    }

    // what this catches: a present file that is the wanted blob is a hit with no network (the
    // URL here would fail if dialed), and one that is not is never taken for it.
    #[tokio::test]
    async fn a_present_blob_is_a_hit_and_another_file_is_not() {
        let dir = tempfile::tempdir().expect("test: tempdir");
        let dest = dir.path().join("config.json");
        std::fs::write(&dest, b"hello\n").expect("test: write");
        let id = GitSha::try_from("ce013625030ba8dba906f756967f9e9ca394464a".to_string()).expect("test: id");
        let got = Downloader::default().fetch_git_blob("http://0.0.0.0:1/never-dialed", &dest, &id).await;
        assert_eq!(got.expect("test: a hit"), 6);
        std::fs::write(&dest, b"other\n").expect("test: write");
        assert!(Downloader::default().fetch_git_blob("http://0.0.0.0:1/never-dialed", &dest, &id).await.is_err());
    }

    // what this catches: a local file is placed as a link (same bytes, no second copy), and a
    // present destination is never overwritten by it.
    #[test]
    fn a_local_file_is_linked_into_place_and_never_over_a_present_one() {
        let dir = tempfile::tempdir().expect("test: tempdir");
        let from = dir.path().join("blobs").join("abc");
        std::fs::create_dir_all(from.parent().expect("test: parent")).expect("test: dir");
        std::fs::write(&from, b"weights").expect("test: write");
        let dest = dir.path().join("models").join("m").join("m.gguf");
        place_local(&from, &dest).expect("test: place");
        assert_eq!(std::fs::read(&dest).expect("test: read"), b"weights");
        std::fs::write(&from, b"changed").expect("test: write");
        assert_eq!(std::fs::read(&dest).expect("test: read"), b"changed", "a link, not a copy");
        let other = dir.path().join("other");
        std::fs::write(&other, b"other").expect("test: write");
        place_local(&other, &dest).expect("test: present is left alone");
        assert_eq!(std::fs::read(&dest).expect("test: read"), b"changed");
    }
}
