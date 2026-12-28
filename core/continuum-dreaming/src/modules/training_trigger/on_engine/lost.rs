//! Her newest generation at seating: a generation whose files are gone is lost, never a seat refused for good. What it
//! held is learning she no longer has, so its lessons return to pending and the row naming it goes, in one commit
//! (`DurableStore::forget_lost`): she learns them again fresh, her next generation never claims them, and the loss is
//! reported once (the M5 12-08: ~/.continuum/cache/engine-train vanished, every seat of hers refused at measure_adapter,
//! then the same loss was reported again at every reseat).

use super::super::durable::{DurableStore, LearnCheckpoint};
use super::super::BucketKey;
use super::super::ENGINE_TRAIN;
use super::OnEngineError;
use continuum_kernel::system_resources::disk_reporters::ClassWriter;

/// Her newest generation, as seating finds it.
pub(super) enum Newest {
    /// On disk (or none committed yet): she seats from it.
    Kept(Option<LearnCheckpoint>),
    /// Its files were gone: its lessons are pending again, so her rows must be counted again before she seats fresh.
    Lost,
}

/// Whether `generation`, `key`'s newest as decided, is still on disk; when it is not, forget it.
pub(super) async fn newest(store: &DurableStore, key: &BucketKey, generation: Option<LearnCheckpoint>) -> Result<Newest, OnEngineError> {
    let Some(lost) = generation else { return Ok(Newest::Kept(None)) };
    // only an answer that it is not there is a loss: a read that failed (a permission, an I/O error) forgets
    // nothing, and the seat is refused until the train dir answers
    if tokio::fs::try_exists(&lost.path).await.map_err(OnEngineError::TrainDir)? {
        return Ok(Newest::Kept(Some(lost)));
    }
    // its class moved (engine-train left cache/ on 2026-12-08; boot moved the files): the row follows them
    let train = ClassWriter::of(ENGINE_TRAIN).map_err(OnEngineError::TrainDir)?;
    let moved = train.dir().join(format!("{}.checkpoint", lost.name));
    if tokio::fs::try_exists(&moved).await.map_err(OnEngineError::TrainDir)? {
        return Ok(Newest::Kept(store.relocate_generation(key, &lost.name, &moved).await?));
    }
    let forgotten = store.forget_lost(key, &lost.name).await?;
    continuum_base::probe!(class = "training.on_engine.generation_lost", persona = %key.persona_id, path = %lost.path,
        returned = forgotten.returned, purged = forgotten.purged, owned_elsewhere = forgotten.owned_elsewhere, row_removed = forgotten.row,
        "her newest generation's files are gone: its lessons are pending again and she seats fresh");
    Ok(Newest::Lost)
}
