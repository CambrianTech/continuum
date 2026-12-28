//! A request, an answer, and what an adapter that turns one into the other must do.

pub mod adapter;
pub mod embed_unavailable;
pub mod engine_cause;
pub mod fresh_provenance;
pub mod generated_span;
pub mod grant_lease;
pub mod inference_error;
mod model_info;
pub mod page_key;
pub mod refusals;
pub mod stream_sinks;
pub mod template_measurement;
pub mod think;
pub mod types;
