//! What the trial file says, known to the whole process: read once, said as a state, and read again only when it changes on
//! disk, whoever wrote it. A turn composes from it without touching the disk, and a turn that waits for a damaged file to be
//! put right is woken by that file, never by a timer or by something else moving (Codex, card 10503fbf).
//!
//! Every reading and its saying happen under one lock, so a read that began before a save can never be said after a later one.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Weak};

use continuum_flow::dataflow::{Reader, TopicName};
use continuum_kernel::file_changes::{self, EventKind, FileChanges, RecursiveMode};
use continuum_sage::component::Source;
use parking_lot::Mutex;

use super::gene_trial::{GeneTrial, GeneTrials};

const TRIALS: TopicName = TopicName("genome.trials");

/// The file is there, or was, and does not say what the trials are.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct Damaged(Arc<str>);

/// Every trial, or why the file could not be read.
pub type Reading = Result<Arc<[GeneTrial]>, Damaged>;

/// One trial file, as this process knows it.
pub struct Known {
    file: GeneTrials,
    said: Mutex<Said>,
    /// `None` where the OS gives no word of changes: then each composition reads the file itself.
    changes: Mutex<Option<FileChanges>>,
}

struct Said {
    source: Source<Reading>,
    /// There was a file here once: gone, it is being replaced or was lost, and that is not a mind with no genes.
    stood: bool,
}

/// The one [`Known`] of each trial file: the node's, and in tests each home's own.
static KNOWN: LazyLock<Mutex<HashMap<PathBuf, Arc<Known>>>> = LazyLock::new(Mutex::default);

impl Known {
    /// What is known of `file`, read now if nobody asked before.
    pub fn of(file: &GeneTrials) -> Arc<Self> {
        let mut known = KNOWN.lock();
        if let Some(known) = known.get(file.path()) {
            return Arc::clone(known);
        }
        let path = file.path().to_path_buf();
        let said = Mutex::new(Said { source: Source::unnamed(TRIALS, "genome.trials"), stood: false });
        let this = Arc::new(Self { file: GeneTrials::at(&path), said, changes: Mutex::new(None) });
        // the directory, before the first reading: a file replaced whole is another file, and a change between the two is told
        *this.changes.lock() = path.parent().and_then(|dir| watch(dir, Arc::downgrade(&this)));
        this.read_again();
        known.insert(path, Arc::clone(&this));
        this
    }

    /// Read the file and say what it holds.
    fn read_again(&self) {
        let mut said = self.said.lock();
        let reading = match std::fs::exists(self.file.path()) {
            Ok(false) if said.stood => Err(damaged(format!("gene trials {} are gone", self.file.path().display()))),
            _ => self.file.load().map(Arc::from).map_err(damaged),
        };
        said.stood |= !matches!(&reading, Ok(trials) if trials.is_empty());
        said.source.say(reading);
    }

    /// What the file says now.
    pub fn now(&self) -> Reading {
        if self.changes.lock().is_none() {
            self.read_again();
        }
        self.reader().latest().map_or_else(|| Err(damaged("gene trials were never read")), |said| Reading::clone(&said.value)) // map_or_else: `of` reads before it hands one out
    }

    /// For whoever waits on it.
    pub fn reader(&self) -> Reader<Reading> {
        self.said.lock().source.reader()
    }
}

/// Why a file was not read, as this owner says it.
pub fn damaged(why: impl Into<Arc<str>>) -> Damaged {
    Damaged(why.into())
}

fn watch(dir: &Path, known: Weak<Known>) -> Option<FileChanges> {
    std::fs::create_dir_all(dir).ok()?;
    let changed = move |event: Result<file_changes::Event, file_changes::Error>| {
        if matches!(&event, Ok(event) if matches!(event.kind, EventKind::Access(_))) {
            return; // our own reading
        }
        if let Some(known) = known.upgrade() {
            known.read_again();
        }
    };
    file_changes::watch(dir, RecursiveMode::NonRecursive, changed).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    // what this catches (Codex, card 10503fbf): a file put right with nothing else going on, which wakes nobody; a file missing
    // for the moment it is replaced read as a mind with no genes; and a gene adopted here that no later turn is told of.
    #[tokio::test]
    async fn a_file_put_right_is_said_to_whoever_waits() {
        let dir = tempfile::tempdir().expect("test: dir");
        let file = GeneTrials::at(dir.path().join("trials.json"));
        let known = Known::of(&file);
        assert_eq!(known.now().expect("test: read").len(), 0, "no file yet is no trials");
        file.open(Uuid::from_u128(1), "code", Path::new("/genes/code.gguf"), "base", 1).expect("test: saved");
        let mut reader = known.reader();
        reader.wait_for(|said| said.as_ref().is_ok_and(|trials| trials.len() == 1)).await.expect("test: a gene adopted here is said");

        let whole = std::fs::read(file.path()).expect("test: bytes");
        std::fs::write(file.path(), &whole[..whole.len() / 2]).expect("test: damaged");
        reader.wait_for(|said| said.is_err()).await.expect("test: the damage is said");
        std::fs::remove_file(file.path()).expect("test: gone");
        known.read_again();
        assert!(known.now().is_err(), "gone where one stood is not a mind with no genes");
        let beside = dir.path().join("beside");
        std::fs::write(&beside, &whole).expect("test: written");
        std::fs::rename(&beside, file.path()).expect("test: put back whole");
        let said = reader.wait_for(|said| said.is_ok()).await.expect("test: put right, and said with nothing else going on");
        assert_eq!(said.value.as_ref().as_ref().expect("test: read").len(), 1);
    }
}
