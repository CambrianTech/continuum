//! Her newest generation at seating: a generation whose files are gone is lost, never a seat refused for good. What it
//! held is learning she no longer has, so its lessons return to pending and the row naming it goes, in one commit
//! (`DurableStore::forget_lost`): she learns them again fresh, her next generation never claims them, and the loss is
//! reported once (the M5 12-08: ~/.continuum/cache/engine-train vanished, every seat of hers refused at measure_adapter,
//! then the same loss was reported again at every reseat).
//!
//! A generation whose adapter names no lineage is not lost, and she learns into it no more: the engine cannot tell whether she
//! already wears a version of it, and refuses, at every seat. It is set aside (`durable::set_aside`), its files kept where
//! they are, and its lessons are pending again. One whose adapter cannot be read, or names something that is no lineage,
//! changes nothing: her seat is refused with that until someone looks.

use super::super::durable::{DurableStore, Forgotten, LearnCheckpoint};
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
    resolve_generation(store, key, generation, || ClassWriter::of(ENGINE_TRAIN)).await
}

async fn resolve_generation(
    store: &DurableStore,
    key: &BucketKey,
    generation: Option<LearnCheckpoint>,
    train: impl FnOnce() -> std::io::Result<ClassWriter>,
) -> Result<Newest, OnEngineError> {
    let Some(lost) = generation else { return Ok(Newest::Kept(None)) };
    // only an answer that it is not there is a loss: a read that failed (a permission, an I/O error) forgets
    // nothing, and the seat is refused until the train dir answers
    if tokio::fs::try_exists(&lost.path).await.map_err(OnEngineError::TrainDir)? {
        return hers_to_learn_into(store, key, lost).await;
    }
    // its class moved (engine-train left cache/ on 2026-12-08; boot moved the files): the row follows them
    let train = train().map_err(OnEngineError::TrainDir)?;
    let moved = train.dir().join(format!("{}.checkpoint", lost.name));
    if tokio::fs::try_exists(&moved).await.map_err(OnEngineError::TrainDir)? {
        return match store.relocate_generation(key, &lost.name, &moved).await? {
            Some(found) => hers_to_learn_into(store, key, found).await,
            None => Ok(Newest::Kept(None)),
        };
    }
    let forgotten = store.forget_lost(key, &lost.name).await?;
    said(key, &lost, "files_gone", forgotten);
    Ok(Newest::Lost)
}

/// `found` is on disk: she seats from it when its adapter names a lineage, and sets it aside when it names none.
async fn hers_to_learn_into(store: &DurableStore, key: &BucketKey, found: LearnCheckpoint) -> Result<Newest, OnEngineError> {
    let adapter = std::path::Path::new(&found.path).join("adapter.gguf");
    let read = super::super::off_thread(move || crate::inference::learning::lineage_of_file(&adapter)).await;
    if read.map_err(|ended| OnEngineError::TrainDir(std::io::Error::other(ended)))??.is_some() {
        return Ok(Newest::Kept(Some(found)));
    }
    let forgotten = store.set_aside(key, &found.name).await?;
    said(key, &found, "no_lineage", forgotten);
    Ok(Newest::Lost)
}

fn said(key: &BucketKey, generation: &LearnCheckpoint, why: &'static str, forgotten: Forgotten) {
    continuum_base::probe!(class = "training.on_engine.generation_lost", persona = %key.persona_id, path = %generation.path, why = why,
        returned = forgotten.returned, purged = forgotten.purged, owned_elsewhere = forgotten.owned_elsewhere, row_removed = forgotten.row,
        "her newest generation is learned into no more: its lessons are pending again and she seats fresh");
}

#[cfg(test)]
mod tests {
    use super::super::super::durable::Generation;
    use super::*;

    /// An adapter file of no tensors, saying `lineage` when it is given one.
    fn adapter(lineage: Option<&str>) -> Vec<u8> {
        let mut file = b"GGUF".to_vec();
        file.extend(3u32.to_le_bytes());
        file.extend(0u64.to_le_bytes()); // tensors
        file.extend(u64::from(lineage.is_some()).to_le_bytes()); // keys
        if let Some(lineage) = lineage {
            let key = b"adapter.lineage";
            file.extend((key.len() as u64).to_le_bytes());
            file.extend(key);
            file.extend(8u32.to_le_bytes()); // text
            file.extend((lineage.len() as u64).to_le_bytes());
            file.extend(lineage.as_bytes());
        }
        file
    }

    // what this catches (Codex): a generation whose files moved seated without its adapter being read; one of no lineage
    // seated from, so every lesson of hers is refused; and a damaged one taken for an old one, its lessons learned twice.
    #[tokio::test]
    async fn she_seats_only_from_a_generation_that_names_its_lineage() {
        let home = tempfile::tempdir().expect("test: home");
        let class = continuum_kernel::system_resources::disk_reporters::TrackedDir::new(ENGINE_TRAIN, home.path().join("train"));
        let (db, _db) = crate::orm::store::fresh_adapter().await;
        let store = DurableStore::new(db).await.expect("test: store");
        let train = class.writer().dir();
        let named = "123456789abcdef0123456789abcdef0";
        for (trait_kind, file, moved) in [
            ("named", adapter(Some(named)), false),
            ("named-moved", adapter(Some(named)), true),
            ("old", adapter(None), false),
            ("old-moved", adapter(None), true),
            ("damaged", adapter(Some("c0ffee")), false),
            ("damaged-moved", b"no adapter".to_vec(), true),
        ] {
            let key = BucketKey { persona_id: uuid::Uuid::from_u128(7), trait_kind: trait_kind.into(), base_model: "qwen".into() };
            let at = train.join(format!("{trait_kind}.checkpoint"));
            std::fs::create_dir_all(&at).expect("test: dir");
            std::fs::write(at.join("adapter.gguf"), file).expect("test: file");
            let path = if moved { format!("/nowhere/{trait_kind}.checkpoint") } else { at.to_str().expect("test: utf8").to_owned() };
            let generation = Generation { name: trait_kind.into(), path, binding: "b".into(), steps: 1, provenance: serde_json::json!({}), persona_name: "Kimi".into(), signature: None };
            store.commit_checkpoint(&key, generation, &[]).await.expect("test: committed");
            let row = store.checkpoint_of(&key).await.expect("test: read");
            let found = resolve_generation(&store, &key, row, || Ok(class.writer())).await;
            let still_hers = store.checkpoint_of(&key).await.expect("test: read").is_some();
            let aside = store.is_set_aside(&key, trait_kind).await;
            match trait_kind.split('-').next().expect("test: a kind") {
                "named" => assert!(matches!(found, Ok(Newest::Kept(Some(_)))) && still_hers && !aside, "{trait_kind}"),
                "old" => assert!(matches!(found, Ok(Newest::Lost)) && !still_hers && aside, "{trait_kind}"),
                _ => assert!(matches!(found, Err(OnEngineError::Unread(_))) && still_hers && !aside, "{trait_kind}"),
            }
            assert!(at.join("adapter.gguf").exists(), "{trait_kind}: its file is never deleted");
        }
    }
}
