//! continuum-engine: cut out of continuum-core (MICROKERNEL-DECOMPOSITION.md). Depends only on the
//! kernel and crates below it; core re-exports these modules under their old names.
#![allow(clippy::disallowed_methods)] // clippy.toml names the fallback methods; each clean module denies them
#![deny(clippy::await_holding_lock)] // clean on 2026-11-08 (#5858 CI); CI's clippy step enforces it

pub use continuum_kernel::{
    concurrency, docker_tier, docker_tier_pool, entity_schemas, gpu, identity, logging, orm,
    paths, policy, probe_query, probe_stream, resource_broker, resources, routing, runtime,
    sdk_codegen, system_resources, ConcurrencyPolicy, TokioConcurrencyPolicy,
};
pub use continuum_machine::{governor, paging};
/// What the hardware of a node and a model file say can run where: its own crate.
pub use continuum_capability as inference_capability;
/// The one source of model and provider facts: its own crate.
pub use continuum_model_registry as model_registry;

pub use continuum_types::dispatch_without_thinking;

pub mod ai;
pub mod capacity;
pub mod inference;
pub mod plasticity;
pub mod sensory;
pub mod serving_pin_store;
pub mod serving_tier_down;

pub use continuum_kernel::{
    action_command, clog_debug, clog_error, clog_info, clog_warn, log_debug, log_error, log_info,
    log_warn, register_command, register_event, register_outcome, register_stateless_command,
    stack, time_async, time_section,
};
