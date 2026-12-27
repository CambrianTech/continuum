//! The episodes each mind's dreams have digested, kept across a restart.
//!
//! It was a set in memory, called an optimization a restart rebuilds by dreaming everything once more. On the IntelMac
//! (2026-12-26 14:28Z to 12-27 18:21Z) every deploy began her whole history again: a cluster of 213 to 218 observations
//! was put to the engine nine times and no pass ended finished. One read of 955 observations took 885 s of prefill on
//! the M5 (card 1920596a).

use super::*;
use continuum_saved_state::{OwnedFile, Positional, Rebuildable, Retention, SavedState, Store};

pub(super) struct DigestedEpisodes;
impl SavedState for DigestedEpisodes {
    const KIND: &'static str = "digested-episodes";
    const FORMAT: u32 = 1;
    const RETENTION: Retention = Retention::PerKey { bound: "one file per mind, one id per episode she still holds" };
    type Key = Uuid;
    type Contract = ();
    type Value = Positional<HashSet<Uuid>>;
    type Medium = OwnedFile;
}
/// Absent or unreadable, she dreams her history again.
impl Rebuildable for DigestedEpisodes {}

/// Which episodes each mind has digested.
pub struct Digested {
    /// Unrooted with no continuum home: a restart dreams again.
    store: Store<DigestedEpisodes>,
    minds: Mutex<HashMap<Uuid, Arc<HashSet<Uuid>>>>,
}

impl Digested {
    /// This node's record.
    pub fn on_node() -> Self {
        Self::in_dir(crate::paths::continuum_home().ok().map(|home| home.join("state").join("digested-episodes")))
    }

    /// The record in `dir`; `None`: this process's only.
    pub fn in_dir(dir: Option<std::path::PathBuf>) -> Self {
        Self { store: Store::new(dir), minds: Mutex::default() }
    }

    /// What `persona` has digested.
    pub(super) fn of(&self, persona: Uuid) -> Arc<HashSet<Uuid>> {
        Arc::clone(self.minds.lock().entry(persona).or_insert_with(|| self.load(persona)))
    }

    /// `persona` has digested `shown`. An episode she no longer holds (`held`) is forgotten here too.
    pub(super) fn mark(&self, persona: Uuid, shown: &[Engram], held: &HashSet<Uuid>) {
        let mut minds = self.minds.lock();
        let set = minds.entry(persona).or_insert_with(|| self.load(persona));
        let next: HashSet<Uuid> = set.iter().filter(|id| held.contains(id)).copied().chain(shown.iter().map(|e| e.id)).collect();
        // saved under the lock: two marks of one mind land in order
        self.store.save_rebuildable(&persona, &(), &Positional(next.clone()));
        *set = Arc::new(next);
    }

    fn load(&self, persona: Uuid) -> Arc<HashSet<Uuid>> {
        Arc::new(self.store.load_rebuildable(&persona, &()).0.clone())
    }
}
