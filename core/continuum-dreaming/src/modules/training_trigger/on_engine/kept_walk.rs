//! A lesson's walk across a stop, the trainer's side (IN-PROCESS-LEARNING.md, "Across a stop"; card 667eda27).
//!
//! The walk is kept in the directory of the generation it was computed on. That generation is what its shadow is, so a
//! walk is never beside another one, and its lifetime has an owner already: when the lesson lands, its save is a new
//! generation, and the sweep that follows deletes the old one with the walk in it. At most one walk a bucket.
//!
//! A bucket with no generation yet keeps none: nothing on the drive names the shadow a restart would load.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use super::super::seat_run::Across;
use super::super::{off_runtime, BucketKey, TrainingTriggerState};
use crate::inference::learning::{Basis, Keeping, Keeps, KeptWalk, MemoryRole, MemoryRow, SeatId};
use crate::inference::serving_lifecycle::Admission;
use crate::resources::ResourceKind;

/// The committed generation a seat's shadow is at between lessons.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Home {
    dir: PathBuf,
    shadow: Basis,
}

impl Home {
    pub(super) fn of(name: &str, steps: i64, dir: &Path) -> Self {
        Self { dir: dir.to_path_buf(), shadow: Basis::of(&[name.as_bytes(), &steps.to_le_bytes()]) }
    }
}

/// The host bytes a walk of the seat keeps its gradient in, as the engine measured its workspace: the most its frontier
/// can be.
pub(super) fn frontier_bytes(workspace: &[MemoryRow]) -> u64 {
    workspace.iter().filter(|row| row.role == MemoryRole::WalkHost).map(|row| row.bytes).sum()
}

/// The walk kept in `dir`. One that cannot be read is said and deleted: its lesson is learned from its first unit.
fn read(dir: &Path) -> Option<KeptWalk> {
    let why = match KeptWalk::read(dir) {
        Ok(kept) => return kept,
        Err(why) => why,
    };
    let forgotten = KeptWalk::forget(dir);
    continuum_base::probe!(class = "training.on_engine.walk_unread", dir = %dir.display(), reason = %why, forgotten = ?forgotten,
        "a walk kept at a stop could not be read back: its lesson is learned from its first unit");
    None
}

impl TrainingTriggerState {
    /// What `seat`'s next lesson carries across a stop: the walk kept on the generation its shadow is at, and memory
    /// for its own frontier, both absent for a seat whose shadow no generation holds.
    pub(super) async fn across(&self, seat: SeatId, key: &BucketKey) -> Across {
        let home = self.on_engine.seats.lock().get(&seat).and_then(|held| held.home.clone().map(|home| (home, held.frontier_bytes)));
        let Some((home, bytes)) = home else { return Across::default() };
        let dir = home.dir;
        // the whole block is read and its digest checked: off the runtime's threads
        let kept = off_runtime(move || read(&dir)).await.ok().flatten(); // a read that panicked read nothing: from its first unit
        let keeps = self.memory_for(key, bytes).map(|memory| Keeps { memory, shadow: home.shadow });
        Across { kept: kept.map(|walk| (walk, home.shadow)), keeps }
    }

    /// `bytes` of host memory leased as the seat's other memory is, for as long as the lesson holds it. `None` is said,
    /// and the lesson runs with its walk not kept: it never waits for this.
    fn memory_for(&self, key: &BucketKey, bytes: u64) -> Option<Arc<Keeping>> {
        if bytes == 0 {
            return None; // its reply runs untiled: there is no walk
        }
        let unkept = |why: &dyn std::fmt::Display| {
            continuum_base::probe!(class = "training.on_engine.walk_unkept", persona = %key.persona_id, bytes, reason = %why,
                "no memory for this lesson's frontier: a stop inside it loses the lesson");
        };
        let consumer = format!("learning:{}:{}:frontier", key.persona_id, key.trait_kind);
        let asked = crate::inference::training_admission::try_training_memory(&self.authority.resources, Admission::Free(&self.authority.serving), &consumer, ResourceKind::Ram, bytes);
        let lease = match asked {
            Ok(Ok(lease)) => lease,
            Ok(Err(waiting)) => { unkept(&waiting); return None }
            Err(refused) => { unkept(&refused); return None }
        };
        let granted = usize::try_from(bytes).map_err(|past| unkept(&past)).ok()?;
        Keeping::granted(granted, lease).map_err(|why| unkept(&why)).ok()
    }

    /// At a stop, before the seats are let go: the frontier of every lesson still open, written into its generation off
    /// the runtime's threads and beside each other. How many were written.
    pub(crate) async fn keep_walks(&self) -> usize {
        let open: Vec<(uuid::Uuid, PathBuf, Arc<Keeping>)> = self.on_engine.seats.lock().values()
            .filter_map(|held| Some((held.key.persona_id, held.home.as_ref()?.dir.clone(), Arc::clone(held.walk.as_ref()?))))
            .collect();
        let writes = open.into_iter().map(|(persona, dir, walk)| async move {
            let unkept = match off_runtime(move || walk.write(&dir)).await {
                Ok(Ok(Some(written))) => {
                    continuum_base::probe!(class = "training.on_engine.walk_kept", persona = %persona, units = written.frontier.units, bytes = written.frontier.bytes.get() as u64,
                        ms = written.took.as_millis() as u64, "a lesson open at the stop is kept: its next start goes on from here");
                    return true;
                }
                Ok(Ok(None)) => "no unit of its reverse had ended, or it ended first".to_owned(),
                Ok(Err(why)) => why.to_string(),
                Err(ended) => ended.to_string(),
            };
            continuum_base::probe!(class = "training.on_engine.walk_unkept", persona = %persona, reason = unkept, "a lesson open at the stop was not kept");
            false
        });
        futures::future::join_all(writes).await.into_iter().filter(|kept| *kept).count()
    }
}

#[cfg(test)]
mod tests;
