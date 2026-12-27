//! The OS's word that something under a path changed (FSEvents, inotify, ReadDirectoryChangesW, through `notify`): one
//! owner of asking for it, so nothing polls a file to learn that it moved.

use std::path::Path;

use notify::{RecommendedWatcher, Watcher};
pub use notify::{Error, Event, EventKind, RecursiveMode};

/// The changes under one path, told for as long as this is held.
pub struct FileChanges {
    _watcher: RecommendedWatcher,
}

/// Tell `changed` of every event under `path`, on the feed's own thread. A path that does not exist cannot be watched.
pub fn watch(path: &Path, mode: RecursiveMode, changed: impl FnMut(Result<Event, Error>) + Send + 'static) -> Result<FileChanges, Error> {
    let mut watcher = notify::recommended_watcher(changed)?;
    watcher.watch(path, mode)?;
    Ok(FileChanges { _watcher: watcher })
}
