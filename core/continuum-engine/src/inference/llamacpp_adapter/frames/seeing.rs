//! The door frames go through. A mind's request is a wire type; her camera views are leases on this node's memory and
//! never ride it. They travel beside the request, through a verb only the in-process engine has: a lane that reaches
//! a peer or a cloud has no such verb, so no code that compiles can hand it a frame, and none is acquired for it.

use super::FrameInputs;
use crate::ai::adapter::{refuse_unenforceable_admission, Dispatched, GenerationChunk};
use crate::ai::inference_error::InferenceError;
use crate::ai::types::{DispatchTerms, TextGenerationRequest, TextGenerationResponse};
use crate::inference::llamacpp_adapter::LlamaCppAdapter;

/// A lane that takes camera views with a turn. The same admission, terms and sink as `generate_admitted`.
#[async_trait::async_trait]
pub trait SeesFrames: Send + Sync {
    async fn generate_admitted_seeing(
        &self,
        request: TextGenerationRequest,
        frames: FrameInputs,
        terms: DispatchTerms,
        sink: tokio::sync::mpsc::UnboundedSender<GenerationChunk>,
    ) -> Result<TextGenerationResponse, InferenceError>;
}

#[async_trait::async_trait]
impl SeesFrames for LlamaCppAdapter {
    async fn generate_admitted_seeing(
        &self,
        request: TextGenerationRequest,
        frames: FrameInputs,
        terms: DispatchTerms,
        sink: tokio::sync::mpsc::UnboundedSender<GenerationChunk>,
    ) -> Result<TextGenerationResponse, InferenceError> {
        refuse_unenforceable_admission(&request, &terms)?;
        self.generate_seeing(request, Some(frames), sink, Dispatched::under(&terms)).await
    }
}
