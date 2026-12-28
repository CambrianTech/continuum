//! A directory holding only what can be re-created (build targets, caches, downloaded models, probes) is kept out of
//! backups and indexers, so a user's backup and the OS indexer do not copy or index hundreds of gigabytes the core
//! regenerates. The marker every OS's backup tools honour is `CACHEDIR.TAG` (bford.info/cachedir); what differs by OS
//! is the native exclusion: macOS's Time Machine exclusion attribute, Windows's not-content-indexed attribute, none
//! on Linux (no system indexer).

use std::path::Path;

#[cfg_attr(unix, path = "unix.rs")]
#[cfg_attr(windows, path = "windows.rs")]
mod os;

/// The cachedir specification's signature line; a tool recognises the tag by these exact bytes.
const CACHEDIR_TAG: &[u8] = b"Signature: 8a477f597d28d172789f06886806bc55\n# This directory holds only what Continuum re-creates; backups and indexers may skip it.\n";

/// The tag's first line, by which any writer's tag is recognised (Cargo's included).
const SIGNATURE: &[u8] = b"Signature: 8a477f597d28d172789f06886806bc55";

/// Why a directory could not be marked.
#[derive(Debug)]
pub enum NotExcluded {
    Tag { path: std::path::PathBuf, source: std::io::Error },
    Native { path: std::path::PathBuf, source: std::io::Error },
}

impl std::fmt::Display for NotExcluded {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Tag { path, source } => write!(f, "writing CACHEDIR.TAG in {}: {source}", path.display()),
            Self::Native { path, source } => write!(f, "the OS exclusion on {}: {source}", path.display()),
        }
    }
}

impl std::error::Error for NotExcluded {}

/// Mark `dir` as derived. Idempotent: an existing tag is left as it is (Cargo writes its own in a target dir).
pub fn exclude(dir: &Path) -> Result<(), NotExcluded> {
    let tag = dir.join("CACHEDIR.TAG");
    if !tag.exists() {
        std::fs::write(&tag, CACHEDIR_TAG).map_err(|source| NotExcluded::Tag { path: tag, source })?;
    }
    os::exclude(dir).map_err(|source| NotExcluded::Native { path: dir.to_path_buf(), source })
}

/// The mirror of [`exclude`]: `dir` holds what cannot be re-created after all (a class found durable), so backups and
/// indexers see it again. Removes the tag only where it is the specification's (a tag file of other bytes is not one),
/// and the native exclusion, which travels with a moved directory. Idempotent: an unmarked directory is left as it is.
pub fn include(dir: &Path) -> Result<(), NotExcluded> {
    let tag = dir.join("CACHEDIR.TAG");
    match std::fs::read(&tag) {
        Ok(bytes) if bytes.starts_with(SIGNATURE) => {
            std::fs::remove_file(&tag).map_err(|source| NotExcluded::Tag { path: tag.clone(), source })?
        }
        Ok(_) => {}
        Err(missing) if missing.kind() == std::io::ErrorKind::NotFound => {}
        Err(source) => return Err(NotExcluded::Tag { path: tag, source }),
    }
    os::include(dir).map_err(|source| NotExcluded::Native { path: dir.to_path_buf(), source })
}

/// Keep a whole repository out of backups and cloud sync: everything in it is versioned by git and its remote, and a
/// copy of `.git` is the one thing a backup does worst. Only the native attribute: a tag file at a repository's root
/// would appear in its `git status`.
pub fn exclude_repository(root: &Path) -> Result<(), NotExcluded> {
    os::exclude(root).map_err(|source| NotExcluded::Native { path: root.to_path_buf(), source })
}

/// Whether `root` carries the native exclusion.
pub fn is_repository_excluded(root: &Path) -> bool {
    os::is_excluded(root)
}

/// Whether `dir` carries the native exclusion (and the tag).
pub fn is_excluded(dir: &Path) -> bool {
    dir.join("CACHEDIR.TAG").is_file() && os::is_excluded(dir)
}

#[cfg(test)]
mod tests {
    use super::*;

    // what this catches: a derived directory still copied by backups after the core marked it, or a second mark that
    // fails or rewrites a tag Cargo owns
    #[test]
    fn a_marked_directory_reads_excluded_and_marking_again_is_harmless() {
        let dir = tempfile::tempdir().unwrap();
        assert!(!is_excluded(dir.path()));
        exclude(dir.path()).unwrap();
        assert!(is_excluded(dir.path()));
        std::fs::write(dir.path().join("CACHEDIR.TAG"), b"Signature: 8a477f597d28d172789f06886806bc55\n").unwrap();
        exclude(dir.path()).unwrap();
        assert_eq!(std::fs::read(dir.path().join("CACHEDIR.TAG")).unwrap(), b"Signature: 8a477f597d28d172789f06886806bc55\n");
    }

    // what this catches: a class found durable (engine-train, 2026-12-08) still skipped by backups after it moved, because
    // the tag and the native exclusion travel with the directory; and an include that removes a tag file it does not own
    #[test]
    fn an_included_directory_reads_kept_and_including_again_is_harmless() {
        let dir = tempfile::tempdir().unwrap();
        exclude(dir.path()).unwrap();
        include(dir.path()).unwrap();
        assert!(!dir.path().join("CACHEDIR.TAG").exists() && !is_excluded(dir.path()));
        #[cfg(target_os = "macos")]
        assert!(!os::is_excluded(dir.path()), "Time Machine's exclusion is removed with the tag");
        include(dir.path()).unwrap();
        std::fs::write(dir.path().join("CACHEDIR.TAG"), b"not a cachedir tag\n").unwrap();
        include(dir.path()).unwrap();
        assert!(dir.path().join("CACHEDIR.TAG").exists(), "a file that is not the specification's tag is not ours to remove");
    }
}
