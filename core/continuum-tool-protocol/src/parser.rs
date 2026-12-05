//! Prompt-based tool calling (`JsonInPrompt`) — model-agnostic tools for models
//! whose gateway does NOT implement native OpenAI function-calling.
//!
//! PROVEN 2026-06-21: llama-server + the qwen GGUF ignores the `tools`/`tool_choice`
//! params (returns `tool_calls: null`, the model just narrates). Many local models
//! are like this until fine-tuned. So instead of relying on native function
//! calling, we describe the tools IN THE PROMPT and ask the model to emit a strict
//! JSON tool call, then PARSE it back into the same [`ToolCall`] the agent loop
//! already executes — i.e. we make prompt-based tools look native to the rest of
//! cognition.
//!
//! This is one half of the adapter strategy: the adapter picks the tool protocol
//! by MODEL (native when the model+gateway truly do it, JsonInPrompt otherwise),
//! and either way returns `FinishReason::ToolUse` + `tool_calls`. Never hardcoded
//! to one model — the protocol is a per-adapter property.
//!
//! The pure pieces (called by the adapter):
//!   - [`render_tool_instructions`] — the prompt block injected when offering tools.
//!   - [`CallReader`] — the one reader of calls written in her text: format leaves report what
//!     they find, the reader types each argument by the offered tool's schema.

use serde::Deserialize;
use serde_json::Value;

use crate::NativeToolSpec;
#[cfg(test)]
use crate::ToolCall;

mod reader;
pub use reader::{spelled_names, spells_a_call, CallReader, Spelled, Spelling};
use reader::TextArguments;

mod resolve_name;
mod without_calls;
pub use without_calls::without_calls;
pub use resolve_name::*;
mod cli_flag_format;
use cli_flag_format::*;
mod narrated_write_format;
pub use narrated_write_format::*;

#[cfg(test)]
mod tests;
