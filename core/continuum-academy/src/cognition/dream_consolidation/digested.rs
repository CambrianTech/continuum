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
    minds: Mutex<HashMap<Uuid, Arc<Episodes>>>,
}

impl Digested {
    /// The episodes `persona` has digested, of the engrams she holds.
    pub(super) async fn of(&self, persona: Uuid, mind: &AdmissionState) -> Result<HashSet<Uuid>, OrmStoreError> {
        Ok(self.known(persona, mind).await?.keys().copied().collect())
    }

    async fn known(&self, persona: Uuid, mind: &AdmissionState) -> Result<Arc<Episodes>, OrmStoreError> {
        let known = self.minds.lock().get(&persona).map(Arc::clone);
        if let Some(known) = known {
            return Ok(known);
        }
        let mut kept = match row(persona, mind) {
            Some(row) => row.load().await?,
            None => Episodes::new(), // no disk: nothing was digested before this process
        };
        let held = mind.engram_ids();
        kept.retain(|_, fact| fact.is_none_or(|fact| held.contains(&fact)));
        kept.values_mut().for_each(|fact| *fact = None); // found: the fact may fade from here
        Ok(self.publish(persona, kept))
    }

    /// `persona` has digested `shown` into `fact`. An episode she no longer holds is forgotten, one let go of while the
    /// dream read it included. Known only once her row is written: refused, the episodes stay fresh. One pass runs for a
    /// mind at a time, so nothing else writes between the read and the write here.
    pub(super) async fn mark(&self, persona: Uuid, shown: &[Engram], fact: Uuid, mind: &AdmissionState) -> Result<(), OrmStoreError> {
        let known = self.known(persona, mind).await?;
        let held = mind.engram_ids();
        let shown = shown.iter().map(|episode| (episode.id, Some(fact)));
        let next: Episodes = known.iter().map(|(episode, fact)| (*episode, *fact)).chain(shown).filter(|(episode, _)| held.contains(episode)).collect();
        if let Some(row) = row(persona, mind) {
            row.keep(&next).await?;
        }
        self.publish(persona, next);
        Ok(())
    }

    fn publish(&self, persona: Uuid, episodes: Episodes) -> Arc<Episodes> {
        let episodes = Arc::new(episodes);
        self.minds.lock().insert(persona, Arc::clone(&episodes));
        episodes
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
