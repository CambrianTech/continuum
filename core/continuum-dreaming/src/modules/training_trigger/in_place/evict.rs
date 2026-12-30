//! A bucket's superseded generations, deleted from the engine's train dir (card 4114a2c6).
//!
//! Every confirmed checkpoint publishes a generation (`<stem>-<id>.gguf.checkpoint`, `stem` naming
//! the whole bucket key: `in_place::bucket_stem`). Only the bucket's committed one is read again
//! (a reseat restores it), and a candidate gene is a copy in the genome store
//! (`snapshot::place_gene`), so the bucket's other generations, but those set aside
//! (`durable::set_aside`), go on every candidate sweep, under
//! the bucket's own gate: no save or restore of this bucket runs while it does. A name that is not
//! exactly this bucket's stem and a generation suffix is never touched.
//!
//! Shadows (`<stem>-<seat>.gguf` and their `.pending` save dirs) are NOT this sweep's: a shadow
//! absent from the trigger's seated minds may still be loaded and held in custody after an
//! unconfirmed stop, so its file goes only behind custody's fence (owed, card 4114a2c6; Codex on
//! f13a6abea).

use std::io;
use std::path::{Path, PathBuf};

use uuid::Uuid;

/// PURE: the id in `name` when it is exactly `<stem>-<32 hex>.gguf` (a generation's bare name, as
/// its checkpoint row holds it), else None.
pub(crate) fn named_id(stem: &str, name: &str) -> Option<Uuid> {
    let (owner, id) = name.strip_suffix(".gguf")?.rsplit_once('-')?;
    (owner == stem && id.len() == 32).then(|| Uuid::try_parse(id).ok()).flatten()
}

/// PURE: the generation id in train-dir entry `name` when it is exactly one of `stem`'s
/// generations (`<stem>-<32 hex>.gguf.checkpoint`), else None.
pub(crate) fn generation_id(stem: &str, name: &str) -> Option<Uuid> {
    named_id(stem, &format!("{}.gguf", name.strip_suffix(".gguf.checkpoint")?))
}

/// Every generation of `stem` in `dir` but `newest`. Blocking: run off the runtime's threads.
pub(crate) fn superseded(dir: &Path, stem: &str, newest: Uuid) -> io::Result<Vec<PathBuf>> {
    let mut found = Vec::new();
    for item in std::fs::read_dir(dir)? {
        let item = item?;
        if item.file_name().to_str().and_then(|name| generation_id(stem, name)).is_some_and(|id| id != newest) {
            found.push(item.path());
        }
    }
    Ok(found)
}

/// Delete `generations`; the count deleted, one already gone not counted. Blocking, as above.
pub(crate) fn delete(generations: &[PathBuf]) -> io::Result<usize> {
    let mut deleted = 0;
    for generation in generations {
        match std::fs::remove_dir_all(generation) {
            Ok(()) => deleted += 1,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
    }
    Ok(deleted)
}

/// Why a bucket's superseded generations were not all deleted.
#[derive(Debug, thiserror::Error)]
pub(crate) enum EvictFailed {
    #[error("the engine train dir: {0}")]
    TrainDir(#[from] io::Error),
    #[error("whether one was set aside could not be read: {0}")]
    Store(#[from] crate::orm::store::OrmStoreError),
    #[error("its file work ended early: {0}")]
    Ended(#[from] tokio::task::JoinError),
}
