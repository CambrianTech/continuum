//! What an adapter that turns a request into an answer must do, whatever runs behind it.

use crate::model_registry::{Capability, ToolProtocol};
use async_trait::async_trait;
use std::collections::BTreeSet;
use std::sync::Arc;

use super::types::{
    EmbeddingRequest, EmbeddingResponse, HealthStatus, ModelInfo, TextGenerationRequest,
    TextGenerationResponse,
};

mod inference_device;
pub use inference_device::*;
mod dispatch_terms;
mod selection_error;
pub use dispatch_terms::{generate_without_thinking, refuse_continuation, refuse_reading, refuse_schema, refuse_unenforceable_admission, Dispatched, DispatchTermsPolicy};
