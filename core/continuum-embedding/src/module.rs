//! EmbeddingModule: the embedding service module.
//!
//! The `embedding/*` commands (similarity, similarity-matrix, top-k, cluster) are typed
//! stateless `ActionCommand`s under `commands/embedding/*`; the vector math they call (the
//! SIMD kernels, top-k, `detect_clusters`) lives with the embedding
//! owner in `ai::embedding::vector_math`. This module's `handle_command` exists only
//! to fail loud if a typed registration is ever missing.
//!
//! Vectors are made by the one embedder, [`crate::ai::embedding::resolve_recall_embedder`].
//!
//! Priority: Normal — similarity math is CPU-bound but not time-critical.

use crate::runtime::{CommandResult, ModuleConfig, ModuleContext, ModulePriority, ServiceModule};
use async_trait::async_trait;
use serde_json::Value;
use std::any::Any;

use std::sync::Arc;

pub struct EmbeddingModule {
    /// The ONE process-wide embedding space (the memory manager's lazy recall
    /// embedder), handed in at registration. The text-level commands
    /// (`embedding/similar`, `embedding/groups`) score in it; the vector-math
    /// commands stay stateless.
    embedder: Arc<dyn crate::ai::embedding::EmbeddingProvider>,
}

impl EmbeddingModule {
    pub fn new(embedder: Arc<dyn crate::ai::embedding::EmbeddingProvider>) -> Self {
        Self { embedder }
    }
}

#[async_trait]
impl ServiceModule for EmbeddingModule {
    fn config(&self) -> ModuleConfig {
        ModuleConfig {
            name: "embedding",
            priority: ModulePriority::Normal,
            command_prefixes: &["embedding/"],
            event_subscriptions: &[],
            needs_dedicated_thread: false,
            // Pure CPU similarity math (Rayon). Serialize at the runtime level
            // so concurrent matrix/cluster requests don't multiply Rayon
            // threadpools during persona bursts.
            max_concurrency: 1,
            tick_interval: None,
        }
    }

    async fn initialize(&self, _ctx: &ModuleContext) -> Result<(), String> {
        Ok(())
    }

    fn commands(&self) -> Vec<Arc<dyn crate::sdk_codegen::DynCommand>> {
        vec![
            Arc::new(crate::commands::similar::EmbeddingSimilar {
                embedder: self.embedder.clone(),
            }),
            Arc::new(crate::commands::groups::EmbeddingGroups {
                embedder: self.embedder.clone(),
            }),
        ]
    }

    async fn handle_command(&self, command: &str, _params: Value) -> Result<CommandResult, String> {
        // The vector-math commands (similarity / matrix / top-k / cluster) are now
        // typed stateless ActionCommands under `commands/embedding/*` — the executor
        // routes them via the typed path (`route_object`) before it ever reaches a
        // module's legacy handler. If one lands here, the typed registration is
        // missing: fail loud rather than silently re-implement it.
        Err(format!(
            "'{command}' did not resolve on the typed command registry. Embedding \
             vector math is served by the stateless `commands/embedding/*` commands; \
             embedding *generation* is adapter-routed (ai/* via /v1/embeddings). This \
             module no longer carries a legacy handler — this error means the typed \
             command failed to register, not that the command is unknown."
        ))
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}
