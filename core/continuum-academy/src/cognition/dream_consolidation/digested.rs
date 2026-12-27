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
use crate::cognition::digested_episodes::{Digested as Episodes, DigestedStore};
use crate::orm::OrmStoreError;

/// Which episodes each mind has digested, as this process knows it; each mind's row is in her own store, beside her
/// facts. The lock is held for a lookup only, never across a read or write of a row, so no mind waits for another's disk.
#[derive(Default)]
pub struct Digested {
    minds: Mutex<HashMap<Uuid, Episodes>>,
}

impl Digested {
    /// The episodes `persona` has digested, of the engrams she holds.
    pub(super) async fn of(&self, persona: Uuid, mind: &AdmissionState) -> Result<HashSet<Uuid>, OrmStoreError> {
        let known = || self.minds.lock().get(&persona).map(|known| known.keys().copied().collect());
        if let Some(known) = known() {
            return Ok(known);
        }
        if let Some(row) = row(persona, mind) {
            let mut kept = row.load().await?;
            let held = mind.engram_ids();
            kept.retain(|_, fact| fact.is_none_or(|fact| held.contains(&fact)));
            kept.values_mut().for_each(|fact| *fact = None); // found: the fact may fade from here
            self.minds.lock().entry(persona).or_insert(kept);
        }
        Ok(known().unwrap_or_default()) // unwrap_or_default: a mind with no disk has digested nothing before this process
    }

    /// `persona` has digested `shown` into `fact`. An episode she no longer holds is forgotten, one let go of while the
    /// dream read it included. Her row is written before this returns; one pass runs for a mind at a time, so in order.
    pub(super) async fn mark(&self, persona: Uuid, shown: &[Engram], fact: Uuid, mind: &AdmissionState) -> Result<(), OrmStoreError> {
        self.of(persona, mind).await?;
        let held = mind.engram_ids();
        let newest = {
            let mut minds = self.minds.lock();
            let known = minds.entry(persona).or_default();
            known.extend(shown.iter().map(|episode| (episode.id, Some(fact))));
            known.retain(|episode, _| held.contains(episode));
            known.clone()
        };
        match row(persona, mind) {
            Some(row) => row.keep(newest).await,
            None => Ok(()),
        }
    }
}

fn row(persona: Uuid, mind: &AdmissionState) -> Option<DigestedStore> {
    mind.digested().map(|store| DigestedStore::new(Arc::clone(store), persona))
}

/// Her row did not answer: said once here for a read and a write alike.
pub(super) fn unanswered(persona: Uuid, error: &OrmStoreError) {
    continuum_base::probe!(class = "dream.digested.unanswered", persona = %persona, error = %error,
        "the row of her digested episodes was not read or written");
}
