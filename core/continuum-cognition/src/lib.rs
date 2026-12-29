//! continuum-cognition: a mind's thinking, cut out of continuum-mind below persona
//! (MODULE-ARCHITECTURE.md section 9.2). It depends on the engine, the live crate (which carries
//! the kernel), the hands, and the crates cut out of the mind before it: perception (and
//! rag), genome, memory and experience (and recipe), re-exported here under their old paths so
//! every `crate::` path inside cognition resolves. continuum-mind re-exports `cognition`.
#![cfg_attr(not(test), deny(clippy::unwrap_used, clippy::expect_used, clippy::panic))]
#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]
#![deny(clippy::await_holding_lock)] // clean on 2026-11-08 (#5858 CI); CI's clippy step enforces it

pub use continuum_hands::code;
pub use continuum_engine::{
    ai, capacity, inference, inference_capability, model_registry, plasticity, sensory, serving_pin_store,
    serving_tier_down,
};
pub use continuum_live::*;
pub use continuum_genome::genome;
pub use continuum_memory::memory;
pub use continuum_experience::{experience, recipe};
pub use continuum_perception::perception;

pub mod cognition;
pub mod commands;
