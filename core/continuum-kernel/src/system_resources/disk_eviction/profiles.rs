//! The Cargo profiles inside one owned target tree.
//!
//! Cargo writes each profile into its own directory under the target root (`debug`, `release`, and
//! one per custom profile: this workspace declares `dev-fast`), and takes that directory's
//! `.cargo-lock` while it builds there. The pool once knew two names. On the M5 (2026-12-23) a
//! volume at High asked `cargo-target` for 107 GB and got 0, 32 times: 17 GB of it sat under
//! `dev-fast`, 7.5 GB of that incremental state, on no rung and under no lock the pool took.
//!
//! So the profiles are read from the tree. What the pool may cut from one depends on what it knows
//! of it ([`Custody`]): a profile it does not know gives only its incremental state, which Cargo
//! itself treats as disposable, and never the debug cut merely for holding a `deps/` (Codex on card
//! d1f79005: #5765's custody of what a build leaves holds for every profile).

use std::path::{Path, PathBuf};

/// What the pool may cut from a profile's directory.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Custody {
    /// `debug`: all of it is build output, cut while no image under it executes.
    Debug,
    /// `release`: incremental state, and the outputs a producer declared static.
    Release,
    /// Any other profile: incremental state only.
    IncrementalOnly,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Profile {
    pub(super) dir: PathBuf,
    pub(super) custody: Custody,
}

impl Profile {
    /// The file Cargo locks while it builds this profile.
    pub(super) fn lock(&self) -> PathBuf {
        self.dir.join(".cargo-lock")
    }

    /// The whole directory, as a rung.
    fn whole(&self) -> PathBuf {
        self.dir.to_path_buf()
    }

    pub(super) fn incremental(&self) -> PathBuf {
        self.dir.join("incremental")
    }
}

/// The profiles directly under `root`, by name. `debug` and `release` are Cargo's own and count
/// whenever present; any other real directory is a profile only if it holds Cargo's lock file, so a
/// directory that merely looks like one (`tests`, `cxxbridge`, `tmp`) is never cut as one. A link is
/// never followed: a profile is a directory in this tree or it is nothing.
pub(super) fn found(root: &Path) -> std::io::Result<Vec<Profile>> {
    let mut profiles = Vec::new();
    for entry in std::fs::read_dir(root)? {
        let entry = entry?;
        if !entry.file_type()?.is_dir() {
            continue;
        }
        let dir = entry.path();
        let custody = match entry.file_name().to_str() {
            Some("debug") => Custody::Debug,
            Some("release") => Custody::Release,
            _ if std::fs::symlink_metadata(dir.join(".cargo-lock")).is_ok_and(|lock| lock.is_file()) => Custody::IncrementalOnly,
            _ => continue,
        };
        profiles.push(Profile { dir, custody });
    }
    profiles.sort_by(|a, b| a.dir.cmp(&b.dir));
    Ok(profiles)
}

/// `tests/` as loose output the pool may cut whole, which it is only when it is not a profile. Asked
/// through the very path that would be cut, so a name that differs only by case or normalization on a
/// filesystem that folds them cannot hide a profile behind it; anything but a plain absence of the lock
/// (a lock, a link, a directory, an unreadable entry) keeps the directory. Cut as loose output, a
/// profile named `tests` lost its lock file and every output with it, and a second build could then
/// lock a new file over the tree being deleted (Codex on #6530).
fn loose_tests(root: &Path) -> Option<PathBuf> {
    let tests = root.join("tests");
    match std::fs::symlink_metadata(tests.join(".cargo-lock")) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Some(tests),
        Ok(_) | Err(_) => None,
    }
}

/// The rungs of one tree, freed in order: every profile's incremental state, the loose test
/// output, then the profiles the pool knows whole. Profile rungs keep their custody and
/// installation inputs (`CargoTargetPool::free_rung`).
pub(super) fn ladder(root: &Path, profiles: &[Profile]) -> Vec<PathBuf> {
    let mut rungs: Vec<PathBuf> = profiles.iter().map(Profile::incremental).collect();
    rungs.extend(loose_tests(root));
    for known in [Custody::Debug, Custody::Release] {
        rungs.extend(profiles.iter().filter(|profile| profile.custody == known).map(Profile::whole));
    }
    rungs
}
