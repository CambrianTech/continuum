//! The embedder this node recalls with: the embedding model opened from its own file, else word overlap. What an embedder is,
//! the cache and the vector math are `continuum-embedding`'s, named here until this crate's callers name it there.

use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use async_trait::async_trait;

use crate::ai::adapter::AIProviderAdapter;

pub use continuum_embedding::{
    cosine_similarity, global_embedding_cache, measure_unrelated_null, probe_indicates_usable, spawn_embedding_cache_persistence,
    vector_math, CachingEmbeddingProvider, EmbedUnavailable, Embedded, EmbeddingCache, EmbeddingProvider, LexicalEmbedder,
    NeuralEmbeddingProvider, Null, TailBasis, CALIBRATION_PAIRS, CANONICAL_EMBED_DIM, CANONICAL_EMBED_MODEL,
};
#[cfg(any(test, feature = "test-fixtures"))]
pub use continuum_embedding::CountingEmbedder;

mod local_model;
pub use local_model::embedder_to_fetch;
use local_model::local_embed_adapter;
mod try_neural_embedder;
pub use try_neural_embedder::*;

#[cfg(test)]
mod tests;
