//! What the trial file says, known to the whole process: read once, said as a state, and read again only when it changes on
//! disk, whoever wrote it. A turn composes from it without touching the disk, and a turn that waits for a damaged file to be
//! put right is woken by that file, never by a timer or by something else moving (Codex, card 10503fbf).
//!
//! Every reading and its saying happen under one lock, so a read that began before a save can never be said after a later one.

use std::collections::HashMap;
use std::ffi::OsStr;
use std::io::ErrorKind;
use std::path::PathBuf;
use std::sync::{Arc, LazyLock, OnceLock};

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
    path: PathBuf,
    source: Mutex<Said>,
    /// What was said last, read without the lock a reading of the disk is made under.
    reader: Reader<Reading>,
    /// The OS's word of changes. Empty where it gives none: then each composition reads the file itself, and asks again.
    changes: OnceLock<FileChanges>,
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
        let source = Source::of_its_owner(TRIALS, "genome.trials");
        let reader = source.reader();
        let this = Arc::new(Self { path: path.clone(), source: Mutex::new(Said { source, stood: false }), reader, changes: OnceLock::new() });
        let unwatched = this.watch().err(); // before the first reading, so a change between the two is told
        this.read_again(unwatched);
        known.insert(path, Arc::clone(&this));
        this
    }

    /// Read the file and say what it holds. One read decides it: a file deleted meanwhile is missing, never empty. A damaged
    /// file nobody will tell of says that too: a turn waiting for it is woken only by another that composes.
    fn read_again(&self, unwatched: Option<file_changes::Error>) {
        let mut said = self.source.lock();
        let read = std::fs::read(&self.path);
        let missing = matches!(&read, Err(e) if e.kind() == ErrorKind::NotFound);
        let at = self.path.display();
        let reading = match read {
            Ok(body) => serde_json::from_slice::<Vec<GeneTrial>>(&body).map(Arc::from).map_err(|e| damaged(format!("gene trials {at} unreadable: {e}"))),
            Err(_) if missing && !said.stood => Ok(Arc::from([])),
            Err(e) => Err(damaged(format!("gene trials {at}: {e}"))),
        };
        said.stood |= !missing;
        let reading = match unwatched {
            Some(why) => reading.map_err(|Damaged(is)| damaged(format!("{is}; and the OS will not tell of a repair: {why}"))),
            None => reading,
        };
        said.source.say(reading);
    }

    /// Ask the OS to tell of changes to the file. Its directory is what is watched: a file replaced whole is another file.
    fn watch(self: &Arc<Self>) -> Result<(), file_changes::Error> {
        let (dir, name) = self.path.parent().zip(self.path.file_name()).ok_or_else(file_changes::Error::path_not_found)?;
        let (known, name) = (Arc::downgrade(self), name.to_owned());
        let told = move |event: Result<file_changes::Event, file_changes::Error>| {
            if let Some(known) = known.upgrade().filter(|_| concerns(&event, &name)) {
                known.read_again(None);
            }
        };
        std::fs::create_dir_all(dir).map_err(file_changes::Error::io)?;
        drop(self.changes.set(file_changes::watch(dir, RecursiveMode::NonRecursive, told)?)); // set already: another composition asked first, and one is enough
        Ok(())
    }

    /// What the file says, for a turn composing: where the OS tells of no changes it is read again here, and said.
    pub fn read(self: &Arc<Self>) -> Reading {
        if self.changes.get().is_none() {
            let unwatched = self.watch().err();
            self.read_again(unwatched);
        }
        self.said()
    }

    /// What was said of the file last. It reads nothing and says nothing, so whoever waits on [`Self::reader`] can ask it
    /// without waking itself.
    pub fn said(&self) -> Reading {
        self.reader.latest().map_or_else(|| Err(damaged("gene trials were never read")), |said| Reading::clone(&said.value)) // map_or_else: `of` reads before it hands one out
    }

    /// For whoever waits on it.
    pub fn reader(&self) -> Reader<Reading> {
        self.reader.clone()
    }
}

/// Whether `event` can have changed the file called `name`: a feed that lost track may have, a read cannot.
fn concerns(event: &Result<file_changes::Event, file_changes::Error>, name: &OsStr) -> bool {
    match event {
        Ok(event) if event.need_rescan() || event.paths.is_empty() => true,
        Ok(event) => !matches!(event.kind, EventKind::Access(_)) && event.paths.iter().any(|path| path.file_name() == Some(name)),
        Err(_) => true,
    }
}

/// Why a file was not read, as this owner says it.
pub fn damaged(why: impl Into<Arc<str>>) -> Damaged {
    Damaged(why.into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;
    use uuid::Uuid;

    // what this catches (Codex, card 10503fbf): a file put right with nothing else going on, which wakes nobody; a file missing
    // for the moment it is replaced, an empty list included, read as a mind with no genes; a gene adopted here that no later
    // turn is told of; and every file written beside it read as a change of this one.
    #[tokio::test]
    async fn a_file_put_right_is_said_to_whoever_waits() {
        let dir = tempfile::tempdir().expect("test: dir");
        let file = GeneTrials::at(dir.path().join("trials.json"));
        let known = Known::of(&file);
        assert_eq!(known.read().expect("test: read").len(), 0, "no file yet is no trials");
        std::fs::write(file.path(), "[]").expect("test: an empty list");
        known.read_again(None);
        std::fs::remove_file(file.path()).expect("test: gone");
        known.read_again(None);
        assert!(known.read().is_err(), "an empty list stood here, and is gone");
        let beside = |name: &str| Ok(file_changes::Event::new(EventKind::Any).add_path(dir.path().join(name)));
        assert!(concerns(&beside("trials.json"), OsStr::new("trials.json")) && !concerns(&beside("manifest.json"), OsStr::new("trials.json")));
        file.open(Uuid::from_u128(1), "code", Path::new("/genes/code.gguf"), "base", 1).expect("test: saved");
        let mut reader = known.reader();
        reader.wait_for(|said| said.as_ref().is_ok_and(|trials| trials.len() == 1)).await.expect("test: a gene adopted here is said");

        let whole = std::fs::read(file.path()).expect("test: bytes");
        std::fs::write(file.path(), &whole[..whole.len() / 2]).expect("test: damaged");
        reader.wait_for(|said| said.is_err()).await.expect("test: the damage is said");
        std::fs::remove_file(file.path()).expect("test: gone");
        known.read_again(None);
        assert!(known.read().is_err(), "gone where one stood is not a mind with no genes");
        let beside = dir.path().join("beside");
        std::fs::write(&beside, &whole).expect("test: written");
        std::fs::rename(&beside, file.path()).expect("test: put back whole");
        let said = reader.wait_for(|said| said.is_ok()).await.expect("test: put right, and said with nothing else going on");
        assert_eq!(said.value.as_ref().as_ref().expect("test: read").len(), 1);
    }
}
