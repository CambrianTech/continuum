//! The replay's home: a copy-on-write clone of the node's (`continuum_host::cow_clone`), so the engine resumes every
//! mind from her own preserved files and writes only to the clone. Nothing is shared back: the node's minds, captures and
//! account are read, never changed.
//!
//! Left out: what the engine does not read and would only cost the clone's walk, namely derived caches (`cache`, where
//! the clones themselves live), the model store (`genome`: the model is named by path), archives, and installed binaries.

use std::path::{Path, PathBuf};

/// Top-level entries of a home a replay does not clone.
const LEFT_OUT: [&str; 4] = ["cache", "genome", "archive", "bin"];

#[derive(Debug, thiserror::Error)]
pub enum HomeRefused {
    #[error("{0} could not be read: {1}")]
    Unread(PathBuf, std::io::Error),
    #[error("{0} could not be made: {1}")]
    Unmade(PathBuf, std::io::Error),
    #[error("cloning {0} did not finish: {1}")]
    Unfinished(PathBuf, String),
}

/// A new clone of `source`, under `source/cache/replay/<id>`.
pub fn clone_of(source: &Path) -> Result<PathBuf, HomeRefused> {
    let clone = source.join("cache").join("replay").join(uuid::Uuid::now_v7().to_string());
    std::fs::create_dir_all(&clone).map_err(|why| HomeRefused::Unmade(clone.clone(), why))?;
    let listed = std::fs::read_dir(source).map_err(|why| HomeRefused::Unread(source.to_path_buf(), why))?;
    for entry in listed {
        let entry = entry.map_err(|why| HomeRefused::Unread(source.to_path_buf(), why))?;
        let name = entry.file_name();
        if LEFT_OUT.iter().any(|left| name == *left) {
            continue;
        }
        let from = entry.path();
        let cloned = std::process::Command::new("cp")
            .args(continuum_host::cow_clone::cp_args())
            .arg(&from)
            .arg(clone.join(&name))
            .output()
            .map_err(|why| HomeRefused::Unfinished(from.clone(), why.to_string()))?;
        if !cloned.status.success() {
            return Err(HomeRefused::Unfinished(from, String::from_utf8_lossy(&cloned.stderr).into_owned()));
        }
    }
    Ok(clone)
}
