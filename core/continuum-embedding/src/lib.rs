//! continuum-embedding: a text's place in meaning. What an embedder is (`provider`), word overlap (`lexical`), an embedding
//! model behind any adapter (`neural`), the one cache every mind shares (`cache`), the measured null (`null`) and the vector
//! math; `module` and `commands` are the `embedding/*` domain. It sits on the kernel and `continuum-types`; opening the model
//! from its file is the engine's.
#![cfg_attr(not(test), deny(clippy::unwrap_used, clippy::expect_used, clippy::panic))]
#![deny(clippy::await_holding_lock, clippy::significant_drop_in_scrutinee, clippy::let_underscore_must_use)] // clean on 2026-11-08 (#5858 CI); CI's clippy step enforces it

pub use continuum_kernel::{
    concurrency, docker_tier, docker_tier_pool, entity_schemas, gpu, identity, logging, orm,
    paths, policy, probe_query, probe_stream, resource_broker, resources, routing, runtime,
    sdk_codegen, system_resources, ConcurrencyPolicy, TokioConcurrencyPolicy,
};
pub use continuum_machine::{governor, paging};
pub use continuum_kernel::{
    action_command, clog_debug, clog_error, clog_info, clog_warn, log_debug, log_error, log_info,
    log_warn, register_command, register_event, register_outcome, register_stateless_command,
    stack, time_async, time_section,
};

pub mod commands;
pub mod module;

mod cache;
mod deterministic;
mod lexical;
mod neural;
mod null;
mod provider;
mod similarity;
pub mod vector_math;

pub use cache::*;
pub use deterministic::DeterministicEmbeddingProvider;
pub use lexical::LexicalEmbedder;
pub use neural::*;
pub use null::{Null, TailBasis};
pub use provider::*;
pub use similarity::cosine_similarity;

#[cfg(any(test, feature = "test-fixtures"))]
mod counting_embedder;
#[cfg(any(test, feature = "test-fixtures"))]
pub use counting_embedder::CountingEmbedder;

#[cfg(test)]
mod tests;
