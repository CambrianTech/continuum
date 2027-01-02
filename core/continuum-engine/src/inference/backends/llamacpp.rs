//! llama.cpp backend — wraps our owned `llama` crate.
//!
//! The `llama` crate vendors llama.cpp source and builds it via cmake with
//! platform-specific features (metal/cuda). This backend is the adapter
//! between Continuum's TextGenerationRequest pipeline and the safe Rust API.
//!
//! Architecture: ONE `Context` driven by the persona scheduler (see `persona_scheduler`): one mind
//! decodes at a time, each persona keeps her blocks between turns, and a turn prefills only what her
//! blocks do not hold. A switch is the persona engine's native bind. Measured on the M5: four minds
//! decoding at once ran 2 tok/s each; one at a time runs at the full rate.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Instant;

use llama::{FlashAttn, KvCacheType, Model, ModelParams};

use super::persona_scheduler::{GenerationRequest, Prompt, Scheduler, Selection, TurnRequest, SchedulerConfig, SchedulerError, TokenEvent, TurnEnd, TurnFacts};
use super::SamplingConfig;
use crate::runtime;

mod validate_embedding_model;
pub use validate_embedding_model::*;
mod llama_cpp_backend;
pub use llama_cpp_backend::{Answer, PromptText, TurnAnswer, TurnPrompt, Vocabulary};
mod declared;
mod embedding_lane;
mod embedding_batch;
mod learn_port;
mod model_encoder;
pub use model_encoder::ModelEncoder;
mod turn_blocks;
mod gene_load;
pub use gene_load::{GeneLoadRefused, GENES_CONSUMER_ID};
pub(crate) use gene_load::GeneTable;
pub use turn_blocks::{TurnBlockRefused, TurnBlocks};
pub(crate) use turn_blocks::place_refused;
pub(crate) use embedding_batch::{ContextBytes, EmbedWindow, EmbeddingBatch, NO_TRAINED_CONTEXT};

#[cfg(test)]
mod tests;
