//! continuum-memory: a mind's memory (the hippocampus: per-persona corpus, multi-layer
//! recall, consolidation, embeddings), cut out of continuum-mind (card 03e2a1c8). Depends
//! only on the engine and below; continuum-mind re-exports it under its old path. `commands` are the typed
//! `memory/<verb>` commands (all but `consolidate`, which submits training and stays in
//! core) and `state` is the `MemoryState` they share.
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
pub mod memory;
pub mod state;
