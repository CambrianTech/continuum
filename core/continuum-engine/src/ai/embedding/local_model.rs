//! The embedding model opened from its own file on this node.

use std::sync::Arc;

use crate::ai::adapter::AIProviderAdapter;

/// The registry's row of the embedding model this process loads itself.
fn embed_row() -> Option<&'static crate::model_registry::Model> {
    crate::model_registry::try_global()?
        .models_for_provider(crate::inference::llamacpp_adapter::LLAMACPP_PROVIDER_ID)
        .find(|model| model.capabilities.contains(&crate::model_registry::Capability::Embedding))
}

/// The repository the embedding model is fetched from, when this node has a row for it and no file. Read from the disk
/// each time, so a file that has arrived since boot counts.
pub fn embedder_to_fetch() -> Option<&'static str> {
    let row = embed_row()?;
    if crate::model_registry::artifacts::resolve_gguf_for_model(row).is_some() {
        return None;
    }
    row.gguf_hint.as_deref()
}

/// The embedding model from its own file, whatever model serves chat. `None` before the registry is up and while the file
/// is not here: [`shared_in_process_embedder`] asks again.
pub(super) fn local_embed_adapter() -> Option<(Arc<dyn AIProviderAdapter>, String)> {
    let row = embed_row()?;
    let path = crate::model_registry::artifacts::resolve_gguf_for_model(row)?;
    let adapter = crate::inference::llamacpp_adapter::LlamaCppAdapter::with_model_id(path, row.id.clone());
    Some((Arc::new(adapter), row.id.clone()))
}
