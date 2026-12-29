//! What everything says to everything: a request, an answer, a model, an adapter (MODULE-ARCHITECTURE.md 9.0). No http, no
//! airc, no llama: a crate that only speaks to a mind or a room depends on this and on no engine.

pub mod ai;
pub mod model_registry;
pub mod resource_kind;
pub mod volume;
