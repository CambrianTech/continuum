//! AI Provider Module - Unified AI Integration Layer in Rust
//!
//! Provides adapter-based AI provider system similar to ORM adapter pattern.
//! Supports multiple providers with consistent interface and tool calling.
//!
//! Architecture:
//! - `adapter.rs` - The adapter trait (like StorageAdapter for ORM)
//! - `types.rs` - Shared types including tool calling
//! - `openai_adapter.rs` - OpenAI-compatible providers (DeepSeek, Together, Groq, etc.)
//! - `anthropic_adapter.rs` - Anthropic Claude models
//!
//! Usage (init-then-register pattern, task #162):
//! ```rust
//! let mut registry = AdapterRegistry::new();
//!
//! let mut deepseek = OpenAICompatibleAdapter::from_registry("deepseek");
//! deepseek.initialize().await?;
//! registry.register(Arc::new(deepseek), 0);
//!
//! let mut anthropic = AnthropicAdapter::new()?;
//! anthropic.initialize().await?;
//! registry.register(Arc::new(anthropic), 1);
//!
//! let (provider_id, adapter) = registry.select(None, Some("deepseek-chat"), InferenceDevice::Auto).unwrap();
//! // Every generation states its think (`DispatchTerms`); the terms-less paths are the engine's.
//! let response = adapter.generate_under(request, DispatchTerms::thinking(Think::ModelDefault)).await?;
//! ```

pub mod adapter;
pub mod anthropic_adapter;
pub mod embedding;
// HeuristicInferenceAdapter is gated behind `cfg(any(test, feature =
// "test-fixtures"))`. Production binaries built without the feature
// do not contain it at all — the compiler enforces what the doctrine
// requires per [[no-fallbacks-ever]] and [[no-if-statements-use-llms-
// for-cognition]]. Joel (2026-06-01): "You mix this fake shit in and
// it's going live ALL THE TIME. The fake shit is a CHOSEN model
// adapter no other form. Declaration." cfg gating IS the declaration.
#[cfg(any(test, feature = "test-fixtures"))]
pub mod heuristic_adapter;
pub mod json_in_prompt_tools;
pub mod openai_adapter;
pub use crate::model_registry::openai_endpoints;
pub mod provenance;
pub mod registry_bridge;
pub mod tool_dialect;
pub mod tool_usage;
pub(crate) mod transport_diagnostic;

// What everything says is `continuum-types`'; named here until this crate's callers name it there (cut 1, card dee88481).
pub use continuum_types::ai::{fresh_provenance, generated_span, inference_error, stream_sinks, think, types};

// Re-export commonly used types
pub use adapter::{
    AIProviderAdapter, AdapterCapabilities, AdapterConfig, AdapterRegistry, AdapterSelectionError,
    ApiStyle, LoRAAdapterInfo, LoRACapabilities,
};
pub use anthropic_adapter::AnthropicAdapter;
#[cfg(any(test, feature = "test-fixtures"))]
pub use heuristic_adapter::{
    HeuristicInferenceAdapter, HEURISTIC_DEFAULT_MODEL, HEURISTIC_PROVIDER_ID,
};
pub use openai_adapter::OpenAICompatibleAdapter;
pub use types::{
    ActiveAdapterRequest, ChatMessage, ContentPart, EmbeddingInput, EmbeddingRequest,
    EmbeddingResponse, FinishReason, HealthState, HealthStatus, MessageContent, ModelInfo,
    NativeToolSpec, RequestId, RoutingInfo, TextGenerationRequest, TextGenerationResponse, ToolCall,
    ToolChoice, ToolInputSchema, ToolResult, UsageMetrics,
};

/// Her sampler refused: the engine's own error, kept as the cause.
pub(crate) fn sampler_refused(refused: llama::ChatRefusal) -> inference_error::InferenceError {
    inference_error::InferenceError::Sampler(continuum_types::ai::engine_cause::EngineCause::of(refused))
}
