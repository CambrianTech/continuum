//! The engine's contract with whoever serves it: the values a served model is described by and answers with. Serving
//! (the server process, its lifecycle and policy) names these; they name nothing of serving (MODULE-ARCHITECTURE.md
//! 9.0, crate cut 2).
mod control;
mod lease_kind;
mod prompt_cache;
mod stream_layout;
mod target;

pub use control::{
    AdapterChangeRefusal, Heartbeat, LlamaServerControl, LlamaServerError, ReadinessRefusal, ServingLifecycleCheck,
};
pub use lease_kind::LeaseKind;
pub use prompt_cache::{PromptCacheLimit, PromptCacheRefusal};
pub use stream_layout::StreamLayout;
pub use target::{cold_expert_offload_ot, AdapterEntry, LanePlacement, ServingTarget};
