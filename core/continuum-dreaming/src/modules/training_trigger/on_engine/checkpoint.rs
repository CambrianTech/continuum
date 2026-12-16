//! Publish a saved generation and advance its journal positions together.

use std::path::PathBuf;
use std::sync::Arc;

use continuum_kernel::system_resources::disk_reporters::ClassWriter;
use uuid::Uuid;

use super::super::durable::Generation;
use super::super::ENGINE_TRAIN;
use super::{bucket_stem, port, BucketKey, EngineSeat, LearnPort, OnEngineError, Position, Saved, SeatId, TrainingTriggerState};

/// Tell `held` to save what it learned as a new generation in the engine train dir.
pub(super) fn checkpoint(port: &dyn LearnPort, held: &mut EngineSeat) -> Result<(), OnEngineError> {
    let train = ClassWriter::of(ENGINE_TRAIN).map_err(OnEngineError::TrainDir)?;
    let name = format!("{}-{}.gguf", bucket_stem(&held.key), Uuid::new_v4().simple());
    let into = train.dir().join(format!("{name}.checkpoint"));
    held.run.checkpoint(port, into, Arc::clone(&held.binding))?;
    held.checkpoint_told_at = Some(tokio::time::Instant::now());
    held.names.push_back(name);
    Ok(())
}

impl TrainingTriggerState {
    /// At save: checkpoint every ready seat that holds progress (its Saved commits it, as any other).
    /// A seat with a lesson in flight is left to it: its progress is learned again from the journal
    /// if the core stops before the next checkpoint. The count told.
    pub(crate) fn checkpoint_seats(&self) -> Result<u32, OnEngineError> {
        let Some(port) = port() else { return Ok(0) };
        let mut told = 0u32;
        for held in self.on_engine.seats.lock().values_mut() {
            if held.run.ready() && !held.run.progress().is_empty() {
                checkpoint(port.as_ref(), held)?;
                told = told.saturating_add(1);
            }
        }
        Ok(told)
    }

    /// Commit a saved generation: its manifest, then the durable checkpoint that moves the journal's
    /// cursor to its positions.
    pub(super) async fn commit(self: &Arc<Self>, seat: SeatId, key: &BucketKey, saved: Saved) -> Result<(), OnEngineError> {
        let Saved { into, steps, positions } = saved;
        let (name, binding, persona_name, signature, mut consumed) = {
            let mut seats = self.on_engine.seats.lock();
            let held = seats.get_mut(&seat).ok_or(OnEngineError::Unanswered("the seat left before its generation was committed"))?;
            let name = held.names.pop_front().ok_or(OnEngineError::Unanswered("a Saved answers no Checkpoint told"))?;
            (name, Arc::clone(&held.binding), held.persona_name.clone(), held.signature.clone(), held.checkpointed.clone())
        };
        // the manifest records what the generation consumed (ONE-RESIDENT 9.2): each submission and how
        // many of its examples, merged over the generations before it
        for position in &positions {
            let held = consumed.entry(position.submission).or_default();
            *held = (*held).max(position.learned);
        }
        let consumed: Vec<Position> = consumed.into_iter().map(|(submission, learned)| Position { submission, learned }).collect();
        let provenance = serde_json::json!({
            "personaId": key.persona_id, "traitKind": key.trait_kind, "baseModel": key.base_model,
            "consumed": consumed, "signature": signature.as_ref().map(|sig| sig.corpus.content_hash.clone()),
        });
        let manifest = serde_json::json!({ "binding": &*binding, "steps": steps, "provenance": provenance });
        let bytes = serde_json::to_vec_pretty(&manifest).map_err(OnEngineError::Manifest)?;
        let relative = PathBuf::from(format!("{name}.checkpoint")).join("manifest.json");
        let train = ClassWriter::of(ENGINE_TRAIN).map_err(OnEngineError::TrainDir)?;
        tokio::task::spawn_blocking(move || train.publish_new(&relative, &bytes)).await.map_err(OnEngineError::Write)?.map_err(OnEngineError::TrainDir)?;
        let generation = Generation {
            name,
            path: into.to_string_lossy().into_owned(), // a path the trainer built under the continuum home
            binding: binding.to_string(),
            steps: i64::try_from(steps).map_err(|_| OnEngineError::Unanswered("a generation's step count past i64"))?,
            provenance,
            persona_name,
            signature,
        };
        let store = self.durable.require().map_err(OnEngineError::Journal)?;
        store.commit_checkpoint(key, generation, &positions).await.map_err(OnEngineError::Journal)?;
        if let Some(held) = self.on_engine.seats.lock().get_mut(&seat) {
            for position in &positions {
                let floor = held.checkpointed.entry(position.submission).or_default();
                *floor = (*floor).max(position.learned);
            }
        }
        Ok(())
    }
}
