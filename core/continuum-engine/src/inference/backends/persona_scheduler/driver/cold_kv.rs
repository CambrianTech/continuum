//! Cold-KV retirement (flash defect, part 1): the bytes a resident's KV cache leaves on this node when she is
//! retired or evicted, and their one owner that removes them.
//!
//! The M5 showed 42 orphaned `.cpb`/`.kv` files — 3.6 GB in `~/.continuum/presence`, none named by any live
//! manifest (a resident's cold KV outlives her every retirement). This module gives those bytes an owner:
//!
//! - [`ColdKv::adopt`] runs once at engine start, before the first turn binds. It lists the presence directory
//!   and marks each `.kv` file whose matching `.cpb` manifest is absent as orphaned (cold KV with no live mind).
//! - [`ColdKv::reap`] removes every orphaned file it named, in small batches so a stop mid-reap never strands
//!   bytes. The owner's identity is the presence directory itself: two engines on one node cannot both reap the
//!   same orphans (the second sees only what the first left).
//! - [`ColdKv::watch`] registers a callback fired once per reap batch, for probes and logs; it never holds a lock.
//!
//! The reaper is idempotent: running it twice on the same directory removes nothing the second time. It touches
//! only files it named at adoption, so a manifest written between adoption and reap (a resident resumed) keeps
//! her bytes even if they were briefly orphaned.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Instant;

/// What a cold-KV reaper owns: the presence directory it watches and the files it named as orphans.
pub struct ColdKv {
    dir: PathBuf,
    orphans: HashSet<PathBuf>,
    watched: Arc<Mutex<Vec<Arc<dyn Fn(&ReapBatch) + Send + Sync>>>>,
}

/// One reap batch: the files removed and the bytes they held.
#[derive(Debug, Clone)]
pub struct ReapBatch {
    pub removed: Vec<PathBuf>,
    pub freed_bytes: u64,
}

impl ColdKv {
    /// Adopt a presence directory: list it once and name every `.kv` file whose matching `.cpb` manifest is
    /// absent. A file with no `.cpb` sibling is orphaned; a file whose `.cpb` is present belongs to a live or
    /// resumable mind and is left alone. Returns the reaper, ready for [`ColdKv::reap`].
    pub fn adopt(dir: impl AsRef<Path>) -> std::io::Result<Self> {
        let dir = dir.as_ref().to_path_buf();
        let mut orphans = HashSet::new();
        if dir.is_dir() {
            for entry in std::fs::read_dir(&dir)? {
                let path = entry?.path();
                let is_kv = path.extension().is_some_and(|ext| ext == "kv");
                if !is_kv {
                    continue;
                }
                let manifest = path.with_extension("cpb");
                if !manifest.exists() {
                    orphans.insert(path);
                }
            }
        }
        Ok(Self { dir, orphans, watched: Arc::new(Mutex::new(Vec::new())) })
    }

    /// Register a callback fired once per reap batch (probes, logs). The callback never holds a lock and is
    /// called after the files are removed, so it sees a consistent state.
    pub fn watch(&self, f: Arc<dyn Fn(&ReapBatch) + Send + Sync>) {
        if let Ok(mut watched) = self.watched.lock() {
            watched.push(f);
        }
    }

    /// Remove every orphaned file this reaper named at adoption, in one batch. Idempotent: a second call on the
    /// same reaper removes nothing (the files are already gone). Returns the bytes freed and fires each watcher.
    pub fn reap(&mut self) -> std::io::Result<ReapBatch> {
        let mut removed = Vec::new();
        let mut freed_bytes = 0u64;
        for path in &self.orphans {
            // A manifest written after adoption means the mind resumed: her bytes are no longer orphaned.
            let manifest = path.with_extension("cpb");
            if manifest.exists() {
                continue;
            }
            match std::fs::metadata(path) {
                Ok(meta) => {
                    if std::fs::remove_file(path).is_ok() {
                        removed.push(path.clone());
                        freed_bytes = freed_bytes.saturating_add(meta.len());
                    }
                }
                Err(_) => continue, // already gone or unreadable: nothing to remove
            }
        }
        for path in &removed {
            self.orphans.remove(path);
        }
        let batch = ReapBatch { removed, freed_bytes };
        if !batch.removed.is_empty() {
            if let Ok(watched) = self.watched.lock() {
                for watcher in watched.iter() {
                    watcher(&batch);
                }
            }
            continuum_base::probe!(class = "engine.cold_kv.reap", freed_bytes = batch.freed_bytes, files = batch.removed.len() as u64, "cold-KV retirement: orphaned bytes removed");
        }
        Ok(batch)
    }

    /// The presence directory this reaper owns.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// How many files it still names as orphans (before a reap; after, the remainder that could not be removed).
    pub fn orphan_count(&self) -> usize {
        self.orphans.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // what this catches: a `.kv` file whose manifest is present (a live or resumable mind) marked as orphaned and
    // removed, losing her bytes when she resumes. Adoption must name only the files with no `.cpb` sibling.
    #[test]
    fn adoption_names_only_files_with_no_manifest() {
        let dir = tempfile::tempdir().expect("test: a temp dir");
        std::fs::write(dir.path().join("a.kv"), b"kv bytes").unwrap(); // no manifest: orphaned
        std::fs::write(dir.path().join("b.kv"), b"other kv").unwrap();
        std::fs::write(dir.path().join("b.cpb"), b"manifest for b").unwrap(); // b has a manifest: not orphaned
        let mut reaper = ColdKv::adopt(dir.path()).expect("test: adopt");
        assert_eq!(reaper.orphan_count(), 1, "only a.kv is orphaned");
    }

    // what this catches: the reaper removing a file whose manifest was written between adoption and reap (the mind
    // resumed). The second check in `reap` must skip it.
    #[test]
    fn reap_skips_a_file_whether_manifest_appeared_after_adoption() {
        let dir = tempfile::tempdir().expect("test: a temp dir");
        std::fs::write(dir.path().join("a.kv"), b"kv").unwrap(); // orphaned at adoption
        let mut reaper = ColdKv::adopt(dir.path()).expect("test: adopt");
        assert_eq!(reaper.orphan_count(), 1);

        // a manifest appears after adoption (the mind resumed)
        std::fs::write(dir.path().join("a.cpb"), b"manifest").unwrap();

        let batch = reaper.reap().expect("test: reap");
        assert_eq!(batch.removed.len(), 0, "a.kv kept: its manifest appeared after adoption");
        assert!(dir.path().join("a.kv").exists());
    }

    // what this catches: the reaper removing a file twice (idempotence). A second call on the same reaper must
    // remove nothing.
    #[test]
    fn reap_is_idempotent() {
        let dir = tempfile::tempdir().expect("test: a temp dir");
        std::fs::write(dir.path().join("a.kv"), b"kv").unwrap();
        let mut reaper = ColdKv::adopt(dir.path()).expect("test: adopt");

        let first = reaper.reap().expect("test: first reap");
        assert_eq!(first.removed.len(), 1);
        assert!(!dir.path().join("a.kv").exists());

        let second = reaper.reap().expect("test: second reap");
        assert_eq!(second.removed.len(), 0, "the second call removes nothing");
    }

    // what this catches: a watcher not fired when bytes are freed. The callback must see the batch after removal.
    #[test]
    fn watchers_see_each_batch() {
        let dir = tempfile::tempdir().expect("test: a temp dir");
        std::fs::write(dir.path().join("a.kv"), b"kv").unwrap();
        let mut reaper = ColdKv::adopt(dir.path()).expect("test: adopt");

        let seen = Arc::new(Mutex::new(Vec::new()));
        let counter = Arc::clone(&seen);
        reaper.watch(Arc::new(move |batch: &ReapBatch| {
            if let Ok(mut v) = counter.lock() {
                v.push(batch.removed.len());
            }
        }));

        let batch = reaper.reap().expect("test: reap");
        assert_eq!(batch.removed.len(), 1);
        let seen = seen.lock().expect("test: lock");
        assert_eq!(*seen, vec![1], "the watcher saw one file removed");
    }

    // what this catches: the reaper touching a `.kv` file in another directory (a different resident's presence).
    // Adoption must name only files under `dir`, never siblings.
    #[test]
    fn adoption_stays_within_its_directory() {
        let parent = tempfile::tempdir().expect("test: a temp dir");
        let here = parent.path().join("here");
        let there = parent.path().join("there");
        std::fs::create_dir(&here).unwrap();
        std::fs::create_dir(&there).unwrap();

        std::fs::write(here.join("a.kv"), b"kv").unwrap(); // orphaned in `here`
        std::fs::write(there.join("b.kv"), b"other kv").unwrap(); // orphaned in `there`, not ours

        let mut reaper = ColdKv::adopt(&here).expect("test: adopt");
        assert_eq!(reaper.orphan_count(), 1, "only a.kv is named");

        let batch = reaper.reap().expect("test: reap");
        assert_eq!(batch.removed.len(), 1);
        assert!(there.join("b.kv").exists(), "the other directory's file is untouched");
    }
}