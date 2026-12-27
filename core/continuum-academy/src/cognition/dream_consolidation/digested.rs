//! The episodes each mind's dreams have digested, kept across a restart.
//!
//! It was a set in memory, called an optimization a restart rebuilds by dreaming everything once more. On the IntelMac
//! (2026-12-26 14:28Z to 12-27 18:21Z) every deploy began her whole history again: a cluster of 213 to 218 observations
//! was put to the engine nine times and no pass ended finished. One read of 955 observations took 885 s of prefill on
//! the M5 (card 1920596a).
//!
//! An episode is recorded with the fact it went into. The fact is saved by another task, which can fail or be cut by a
//! stop (the M5's disk refused writes for 35 minutes on 2026-12-27), so after a restart an episode whose fact she does
//! not hold is fresh again (Fable on #6664). Once a restart has found the fact, the episode stays digested whatever
//! becomes of the fact: a belief that later fades is not dreamed anew.

use super::*;
use continuum_saved_state::{OwnedFile, Positional, Rebuildable, Retention, SavedState, Store};

pub(super) struct DigestedEpisodes;

/// Each digested episode with the fact it went into; `None` once a restart has found that fact kept.
type Episodes = HashMap<Uuid, Option<Uuid>>;

impl SavedState for DigestedEpisodes {
    const KIND: &'static str = "digested-episodes";
    const FORMAT: u32 = 1;
    const RETENTION: Retention = Retention::PerKey { bound: "one file per mind, one id per episode she still holds" };
    type Key = Uuid;
    type Contract = ();
    type Value = Positional<Episodes>;
    type Medium = OwnedFile;
}
/// Absent or unreadable, she dreams her history again.
impl Rebuildable for DigestedEpisodes {}

/// One mind's record. A read of `known` never waits for the disk, and no mind waits for another's.
#[derive(Default)]
struct Mind {
    /// `None` until it is read from the disk.
    known: Mutex<Option<Episodes>>,
    /// Held across this mind's reads and writes of her file, on a blocking thread only.
    disk: Mutex<()>,
}

/// Which episodes each mind has digested.
pub struct Digested {
    /// Unrooted with no continuum home: a restart dreams again.
    store: Arc<Store<DigestedEpisodes>>,
    minds: Mutex<HashMap<Uuid, Arc<Mind>>>,
}

impl Digested {
    /// This node's record.
    pub fn on_node() -> Self {
        Self::in_dir(crate::paths::continuum_home().ok().map(|home| home.join("state").join("digested-episodes")))
    }

    /// The record in `dir`; `None`: this process's only.
    pub fn in_dir(dir: Option<std::path::PathBuf>) -> Self {
        Self { store: Arc::new(Store::new(dir)), minds: Mutex::default() }
    }

    fn mind(&self, persona: Uuid) -> Arc<Mind> {
        Arc::clone(self.minds.lock().entry(persona).or_default())
    }

    /// The episodes `persona` has digested, of the engrams she holds (`held`).
    pub(super) async fn of(&self, persona: Uuid, held: &AdmissionState) -> HashSet<Uuid> {
        let mind = self.mind(persona);
        if let Some(known) = mind.known.lock().as_ref() {
            return known.keys().copied().collect();
        }
        let (store, held) = (Arc::clone(&self.store), held.engram_ids());
        let read = tokio::task::spawn_blocking(move || {
            let _disk = mind.disk.lock();
            let on_disk = || {
                let kept = store.load_rebuildable(&persona, &());
                kept.0.iter().filter(|(_, fact)| fact.is_none_or(|fact| held.contains(&fact))).map(|(episode, _)| (*episode, None)).collect()
            };
            mind.known.lock().get_or_insert_with(on_disk).keys().copied().collect()
        });
        // the runtime is stopping: nothing is known, and no dream runs to ask
        read.await.unwrap_or_default()
    }

    /// `persona` has digested `shown` into `fact`. An episode she no longer holds is forgotten, one let go of while the
    /// dream read it included.
    pub(super) async fn mark(&self, persona: Uuid, shown: &[Engram], fact: Uuid, held: &AdmissionState) {
        self.of(persona, held).await;
        let mind = self.mind(persona);
        {
            let ids = held.engram_ids();
            let mut known = mind.known.lock();
            let known = known.get_or_insert_default();
            known.extend(shown.iter().map(|episode| (episode.id, Some(fact))));
            known.retain(|episode, _| ids.contains(episode));
        }
        let store = Arc::clone(&self.store);
        let save = tokio::task::spawn_blocking(move || {
            let _disk = mind.disk.lock();
            // the newest, whichever mark asked: saves of one mind that waited here write what they were all heading for
            let newest = mind.known.lock().clone();
            if let Some(newest) = newest {
                store.save_rebuildable(&persona, &(), &Positional(newest));
            }
        });
        if save.await.is_err() {
            continuum_base::probe!(class = "dream.digested.unsaved", persona = %persona,
                "the runtime stopped before her digested episodes were saved: they are dreamed again");
        }
    }

    /// Her disk, held: a test's slow one.
    #[cfg(test)]
    pub(super) fn slow_disk(&self, persona: Uuid) -> SlowDisk {
        let mind = self.mind(persona);
        let (release, held) = std::sync::mpsc::channel::<()>();
        let (taken, is_taken) = std::sync::mpsc::channel();
        let holder = std::thread::spawn(move || {
            let _disk = mind.disk.lock();
            let _told = taken.send(());
            let _released = held.recv();
        });
        let _held = is_taken.recv();
        SlowDisk { release: Some(release), holder: Some(holder) }
    }
}

/// Dropped, the disk answers again.
#[cfg(test)]
pub(super) struct SlowDisk {
    release: Option<std::sync::mpsc::Sender<()>>,
    holder: Option<std::thread::JoinHandle<()>>,
}

#[cfg(test)]
impl Drop for SlowDisk {
    fn drop(&mut self) {
        drop(self.release.take());
        if let Some(holder) = self.holder.take() {
            let _joined = holder.join();
        }
    }
}
