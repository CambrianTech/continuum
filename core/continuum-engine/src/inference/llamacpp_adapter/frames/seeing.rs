//! The door frames go through. A mind's request is a wire type; her camera views are leases on this node's memory and
//! never ride it. They travel beside the request, through a verb of the lanes that can show them: the in-process
//! engine, which reads them where they lie, and a peer that takes them ([`super::carried`]). [`door`] says which a lane
//! is, and no frame is acquired before it has answered.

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

/// The door camera views go through on `lane`: this node's engine while it can show them, or a peer that says it can.
pub fn door(lane: &std::sync::Arc<dyn crate::ai::adapter::AIProviderAdapter>) -> Option<std::sync::Arc<dyn SeesFrames>> {
    if let Some(own) = crate::inference::in_process_engine::node_engine().and_then(|engine| engine.seeing(lane)) {
        return Some(own);
    }
    let peer = std::sync::Arc::clone(lane).beside()?.downcast::<crate::inference::airc_remote::AircRemoteInferenceAdapter>().ok()?;
    peer.seat_sees().then_some(peer as std::sync::Arc<dyn SeesFrames>)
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
