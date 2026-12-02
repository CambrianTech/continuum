//! Her continuous seat (MIND-PARTS §8c point 0): her own self gene, seated when she becomes resident
//! and trained by her prefill rows as she serves, whether or not any credit waits. Before this, a seat
//! existed only for a bucket with a pending lesson, so a mind with no staged credit never learned at
//! all (the M5, 2026-11-30: zero `learning.*` probes in three hours).
//!
//! Her identity is her persona id (Fable, 2026-11-30): the gene is keyed by it, its provenance names
//! it, and a reader that shows her name resolves it from the persona registry.

use super::*;
use crate::genome::learner::policy::{learn_policy, LearnPolicy};

/// The trait her continuous self gene is keyed under, beside the traits her credit trains.
pub(crate) const CONTINUOUS_TRAIT: &str = "continuous";

/// The blocks her continuous shadow adapts, counted from the top. Measured (Fable, 2026-11-30,
/// WALK_LESSON_COST on the 0.8B hybrid, Metal, flash q8, one-row steps over ~7 ms served): the shadow
/// on every block added +191 ms at 8k cached and +672 ms at 32k; on the top 4, +36 and +111 ms
/// (5-6x cheaper, the backward stopping there); the top 1 cost the same as the top 4.
const CONTINUOUS_TOP_LAYERS: u32 = 4;

impl TrainingTriggerState {
    /// Seat `persona`'s continuous self gene on the served engine: her newest continuous generation
    /// when she has one, else a fresh shadow of the trainer's default geometry. Idempotent under her
    /// bucket's gate, so every swap-in after the first finds her seated and does nothing.
    pub(crate) async fn seat_resident(self: &Arc<Self>, persona: Uuid) -> Result<(), OnEngineError> {
        let (Some(port), Some(served)) = (port(), served_model().await) else {
            return Ok(()); // no learning engine serves here: nothing to seat her on
        };
        self.seat_resident_on(&port, &continuous_key(persona, &served)).await
    }

    /// [`Self::seat_resident`] on `port`, for her continuous bucket `key`.
    pub(crate) async fn seat_resident_on(self: &Arc<Self>, port: &Arc<dyn LearnPort>, key: &BucketKey) -> Result<(), OnEngineError> {
        let (persona, key) = (key.persona_id, key.clone());
        let port = Arc::clone(port);
        let _gate = self.submit_gates.acquire(&key).await;
        if self.on_engine.seated(&key) || self.on_engine.holds(&key, &port) {
            return Ok(());
        }
        let store = self.durable.require().map_err(OnEngineError::Journal)?;
        let generation = store.checkpoint_of(&key).await.map_err(OnEngineError::Journal)?;
        // her prefill trains it every duty cycle as she serves, so its geometry is the measured cheap one
        let policy = LearnPolicy { top_layers: CONTINUOUS_TOP_LAYERS, ..learn_policy(None, None).map_err(OnEngineError::Journal)? };
        let checkpointed: HashMap<Uuid, u32> = generation.iter().flat_map(|g| g.positions.iter()).map(|p| (p.submission, p.learned)).collect();
        let from_generation = generation.is_some();
        let begin = BeginSeat {
            key: &key,
            generation: generation.as_ref(),
            policy,
            sizing: Sizing::Continuous,
            signature: None,
            persona_name: persona.to_string(),
            checkpointed,
        };
        let seat = self.begin_seat(&port, begin)?;
        continuum_base::probe!(class = "training.on_engine.resident_seat_told", persona = %persona, seat = %seat.0, from_generation,
            "her continuous seat was measured on the node engine as she became resident; its Measured (or Refused) is what follows");
        Ok(())
    }
}

/// Her continuous self gene's bucket on the engine serving `base_model`.
pub(crate) fn continuous_key(persona: Uuid, base_model: &str) -> BucketKey {
    BucketKey { persona_id: persona, trait_kind: CONTINUOUS_TRAIT.to_owned(), base_model: base_model.to_owned() }
}

#[cfg(test)]
#[path = "resident/tests.rs"]
mod tests;
