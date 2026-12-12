//! The OS change feed for a tracked class (FSEvents, inotify, ReadDirectoryChangesW, through `notify`): every changed
//! path dirties the node of the class's size tree that holds it, so the scanner re-walks only that node. The feed's
//! own overflow, or an error, dirties the whole class: what was missed is measured by a walk, never assumed unchanged.

use super::TrackedDir;
use notify::{Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use std::sync::{Arc, Weak};

/// The watch on one class's root, held for as long as the class is watched.
pub(crate) struct ChangeFeed {
    _watcher: RecommendedWatcher,
}

/// Watch `dir`'s root. A root that does not exist yet cannot be watched; the scanner asks again on its next pass
/// and walks the class whole meanwhile.
pub(crate) fn watch(dir: &Arc<TrackedDir>) -> Result<ChangeFeed, notify::Error> {
    let weak: Weak<TrackedDir> = Arc::downgrade(dir);
    let mut watcher = notify::recommended_watcher(move |event: notify::Result<Event>| {
        let Some(dir) = weak.upgrade() else { return }; // the class is gone: nothing to mark
        dir.changed(event);
    })?;
    watcher.watch(dir.path(), RecursiveMode::Recursive)?;
    Ok(ChangeFeed { _watcher: watcher })
}

/// What one event from the feed means for the class's size.
pub(crate) enum Change<'a> {
    /// These paths changed.
    Paths(&'a [std::path::PathBuf]),
    /// The feed lost track (an overflow, a rescan flag, an error): every node is dirty.
    Everything,
    /// A read: nothing changed size.
    Nothing,
}

pub(crate) fn classify(event: &notify::Result<Event>) -> Change<'_> {
    match event {
        Err(_) => Change::Everything,
        Ok(event) if event.need_rescan() => Change::Everything,
        Ok(Event { kind: EventKind::Access(_), .. }) => Change::Nothing,
        Ok(event) if event.paths.is_empty() => Change::Everything,
        Ok(event) => Change::Paths(&event.paths),
    }
}
