//! The originals a migration keeps before it changes anything (slice B; Codex and Benchy, 2026-12-21): every file the
//! format-11 manifest names, and the manifest and served-rooms record themselves, copied into an archive directory and
//! proven by reading both back. A checksum written but never checked proves nothing, so each archived file is hashed
//! from the source and again from the archive by reading their bytes; a mismatch refuses the migration before any
//! block is touched. A rerun after an interruption finds its earlier copies and proves them again, never trusting them.

use std::path::{Path, PathBuf};

/// One original, archived and proven: its name, its length and the digest both copies read back to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::inference::backends::persona_scheduler) struct Archived {
    pub name: String,
    pub bytes: u64,
    pub sha256: [u8; 32],
}

/// Why the originals could not be kept: the migration does not start.
#[derive(Debug, thiserror::Error)]
pub(in crate::inference::backends::persona_scheduler) enum ArchiveRefused {
    #[error("archive directory {}: {source}", dir.display())]
    Dir { dir: PathBuf, source: std::io::Error },
    #[error("{name} could not be read: {source}")]
    Read { name: String, source: std::io::Error },
    #[error("{name} could not be archived: {source}")]
    Copy { name: String, source: std::io::Error },
    #[error("{name} reads back differently from its archive ({source_bytes} bytes against {archived_bytes})")]
    Differs { name: String, source_bytes: u64, archived_bytes: u64 },
}

/// Archive each of `names` (files in `from`) into `to`, then prove every one by reading both copies back.
pub(in crate::inference::backends::persona_scheduler) fn archive(from: &Path, names: &[&str], to: &Path) -> Result<Vec<Archived>, ArchiveRefused> {
    std::fs::create_dir_all(to).map_err(|source| ArchiveRefused::Dir { dir: to.to_path_buf(), source })?;
    names.iter().map(|&name| keep(from, name, to)).collect()
}

fn keep(from: &Path, name: &str, to: &Path) -> Result<Archived, ArchiveRefused> {
    let (source, kept) = (from.join(name), to.join(name));
    let read = |path: &Path| continuum_host::durable::digest(path).map_err(|source| ArchiveRefused::Read { name: name.to_owned(), source });
    if !kept.exists() {
        // a clone shares the blocks where the filesystem can; elsewhere the bytes are read across. Either way the
        // read-back below is the proof, not the copy's own success.
        match continuum_host::cow_clone::clone_file(&source, &kept) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::Unsupported => {
                continuum_host::durable::copy_read_new(&source, &kept).map_err(|source| ArchiveRefused::Copy { name: name.to_owned(), source })?;
            }
            Err(source) => return Err(ArchiveRefused::Copy { name: name.to_owned(), source }),
        }
        continuum_host::durable::fence_path(&kept).map_err(|source| ArchiveRefused::Copy { name: name.to_owned(), source })?;
    }
    let (original, archived) = (read(&source)?, read(&kept)?);
    if original != archived {
        return Err(ArchiveRefused::Differs { name: name.to_owned(), source_bytes: original.bytes, archived_bytes: archived.bytes });
    }
    Ok(Archived { name: name.to_owned(), bytes: original.bytes, sha256: original.sha256 })
}

#[cfg(test)]
mod tests {
    use super::*;

    // what this catches: an archive trusted without reading it back (a clone that carried none of a mapped file's bytes,
    // the M5 2026-12-18), an earlier interrupted run's partial copy accepted on a rerun, or an original changed by the
    // archive step.
    #[test]
    fn every_archived_file_is_proven_by_reading_both_copies_and_a_bad_copy_refuses() {
        let (from, to) = (tempfile::tempdir().expect("test: a temp dir"), tempfile::tempdir().expect("test: a temp dir")); // expect: the test's own precondition
        std::fs::write(from.path().join("a.cpb"), b"her record").expect("test: writes"); // expect: the test's own precondition
        std::fs::write(from.path().join("a.kv"), vec![7u8; 3 << 20]).expect("test: writes"); // expect: the test's own precondition
        let kept = archive(from.path(), &["a.cpb", "a.kv"], to.path()).expect("test: archives"); // expect: the test's own precondition
        assert_eq!(kept.iter().map(|a| (a.name.as_str(), a.bytes)).collect::<Vec<_>>(), vec![("a.cpb", 10), ("a.kv", 3 << 20)]);
        assert_eq!(std::fs::read(from.path().join("a.cpb")).expect("test: reads"), b"her record", "the original is untouched"); // expect: the test's own precondition

        // a rerun proves the earlier copies again and agrees
        assert_eq!(archive(from.path(), &["a.cpb", "a.kv"], to.path()).expect("test: a rerun archives"), kept); // expect: the test's own precondition

        // an interrupted run's torn copy is never trusted
        std::fs::write(to.path().join("a.kv"), vec![7u8; 1 << 20]).expect("test: tears"); // expect: the test's own precondition
        assert!(matches!(archive(from.path(), &["a.kv"], to.path()), Err(ArchiveRefused::Differs { source_bytes, archived_bytes, .. }) if source_bytes == 3 << 20 && archived_bytes == 1 << 20));
        // and a missing original refuses rather than archiving nothing
        assert!(matches!(archive(from.path(), &["gone.tok"], to.path()), Err(ArchiveRefused::Copy { .. } | ArchiveRefused::Read { .. })));
    }
}
