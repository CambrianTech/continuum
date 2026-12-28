//! A class whose root moved (a cache found durable, a relocated home): its files move from the old root into the class's
//! registered one once, at boot, before any writer of the class starts. Entry by entry, by rename (same volume, no
//! bytes copied), so a move interrupted by a crash resumes at the next boot and a root both an older and a newer build
//! wrote into merges; a name in both is refused, never overwritten. A kept class's root is then readable by backups
//! again: the old root's derived marks travel with a renamed directory, and are removed (`derived_dir::include`).

use std::path::{Path, PathBuf};

/// The classes whose root moved, with the root they had: boot moves each once (`relocate_classes`).
pub fn moved_classes(continuum: &Path) -> Vec<(&'static str, PathBuf)> {
    // engine-train was registered at cache/engine-train until 2026-12-08, a cache backups skipped, while it held her
    // learned generations (the M5, Fable)
    vec![("engine-train", continuum.join("cache").join("engine-train"))]
}

/// What one class's move did.
#[derive(Debug, PartialEq, Eq)]
pub enum Relocated {
    /// The old root is absent: nothing was ever written there, or an earlier boot finished the move.
    Nothing,
    /// `moved` entries now live in the class's root, and the old root is gone.
    Moved { moved: usize },
}

/// Why a class's files stay (or partly stay) at the old root. Each names the path, so the operator can finish by hand.
#[derive(Debug, thiserror::Error)]
pub enum RelocateRefused {
    #[error("disk class {0} is not registered in this process: boot installs the classes first")]
    Unregistered(&'static str),
    #[error("{name} is in both {from} and {to}: neither is overwritten")]
    Collision { name: String, from: PathBuf, to: PathBuf },
    #[error("moving {from} to {to}: {source}")]
    Io { from: PathBuf, to: PathBuf, source: std::io::Error },
    #[error("the moved root stays marked derived: {0}")]
    Marked(#[source] continuum_host::derived_dir::NotExcluded),
}

/// Move class `name`'s files from `from` into its registered root.
pub fn relocate_class(name: &'static str, from: &Path) -> Result<Relocated, RelocateRefused> {
    let class = super::tracked_dir(name).ok_or(RelocateRefused::Unregistered(name))?;
    relocate_into(from, class.path(), class.is_derived())
}

/// Move every [`moved_classes`] row, each reported whatever the others did.
pub fn relocate_classes(continuum: &Path) -> Vec<(&'static str, Result<Relocated, RelocateRefused>)> {
    moved_classes(continuum).into_iter().map(|(name, from)| (name, relocate_class(name, &from))).collect()
}

fn relocate_into(from: &Path, to: &Path, derived: bool) -> Result<Relocated, RelocateRefused> {
    let io = |source| RelocateRefused::Io { from: from.to_path_buf(), to: to.to_path_buf(), source };
    let entries = match std::fs::read_dir(from) {
        Ok(entries) => entries,
        Err(absent) if absent.kind() == std::io::ErrorKind::NotFound => return Ok(Relocated::Nothing),
        Err(failed) => return Err(io(failed)),
    };
    std::fs::create_dir_all(to).map_err(io)?;
    let mut moved = 0;
    for entry in entries {
        let entry = entry.map_err(io)?;
        let name = entry.file_name();
        if name == "CACHEDIR.TAG" && !derived {
            continue; // the old root's derived mark, removed with the root below
        }
        let target = to.join(&name);
        if target.symlink_metadata().is_ok() {
            return Err(RelocateRefused::Collision { name: name.to_string_lossy().into_owned(), from: from.to_path_buf(), to: to.to_path_buf() });
        }
        std::fs::rename(entry.path(), &target).map_err(io)?;
        moved += 1;
    }
    if !derived {
        continuum_host::derived_dir::include(from).map_err(RelocateRefused::Marked)?;
        continuum_host::derived_dir::include(to).map_err(RelocateRefused::Marked)?;
    }
    std::fs::remove_dir(from).map_err(io)?; // empty now: a file written meanwhile refuses here, and the next boot moves it
    Ok(Relocated::Moved { moved })
}

#[cfg(test)]
mod tests {
    use super::*;

    // what this catches: her learned generations left behind in a cache root nothing reads (or still marked derived),
    // a second boot failing on a finished move, and a move that overwrites a file a newer build already wrote
    #[test]
    fn a_kept_class_moves_once_unmarked_and_never_overwrites() {
        let home = tempfile::tempdir().expect("test: home");
        let (from, to) = (home.path().join("cache/engine-train"), home.path().join("engine-train"));
        std::fs::create_dir_all(from.join("her-1.gguf.checkpoint")).expect("test: generation");
        std::fs::write(from.join("her-1.gguf.checkpoint/adapter.gguf"), b"weights").expect("test: adapter");
        std::fs::write(from.join("shadow-2.gguf"), b"shadow").expect("test: shadow");
        continuum_host::derived_dir::exclude(&from).expect("test: marked as the cache it was");

        assert_eq!(relocate_into(&from, &to, false).expect("test: moved"), Relocated::Moved { moved: 2 });
        assert_eq!(std::fs::read(to.join("her-1.gguf.checkpoint/adapter.gguf")).expect("test: moved generation"), b"weights");
        assert!(!from.exists(), "the old root is gone");
        assert!(!continuum_host::derived_dir::is_excluded(&to) && !to.join("CACHEDIR.TAG").exists(), "backups see her generations");
        assert_eq!(relocate_into(&from, &to, false).expect("test: again"), Relocated::Nothing, "a finished move is nothing");

        // an older build wrote into the old root again, once with a name the new root already holds
        std::fs::create_dir_all(&from).expect("test: old root again");
        std::fs::write(from.join("shadow-3.gguf"), b"older build").expect("test: new name");
        std::fs::write(from.join("shadow-2.gguf"), b"older build").expect("test: same name");
        assert!(matches!(relocate_into(&from, &to, false), Err(RelocateRefused::Collision { .. })));
        assert_eq!(std::fs::read(to.join("shadow-2.gguf")).expect("test: kept"), b"shadow", "never overwritten");
        assert!(from.join("shadow-2.gguf").exists(), "the colliding file stays where it was, for the operator");
    }
}
