//! Runtime binding for the pure tool protocol component: her calls written as text, read against the
//! tools she was offered (`continuum_tool_protocol::parser::CallReader`), with this crate's wire-name
//! registry resolving a written name.
use super::types::{NativeToolSpec, ToolCall};
use continuum_tool_protocol::parser as syntax;
pub use syntax::{
    claims_past_tool_run, has_fenced_block, narrates_fenced_action, narrates_stage_direction,
    paren_call_args, render_tool_instructions, CallReader, Spelled,
};
/// The calls written in `text`, each argument typed by the schema of the tool she was offered.
pub fn read_calls<'a>(text: &str, offered: impl IntoIterator<Item = &'a NativeToolSpec>) -> Vec<ToolCall> {
    CallReader::new(offered, crate::ai::tool_dialect::resolve_wire_name).calls(text)
}
/// Whether `text` spells a call: for keeping a call's text out of what others read, never to run it.
pub fn spells_a_call(text: &str) -> bool {
    syntax::spells_a_call(text, crate::ai::tool_dialect::resolve_wire_name)
}
/// The names of the calls `text` spells, as written.
pub fn spelled_names(text: &str) -> Vec<String> {
    syntax::spelled_names(text, crate::ai::tool_dialect::resolve_wire_name)
}
pub fn attempted_tool_name(text: &str) -> Option<String> {
    syntax::attempted_tool_name(text, crate::ai::tool_dialect::resolve_wire_name)
}
pub fn nameless_args_fence(text: &str) -> Option<String> {
    syntax::nameless_args_fence(text, crate::ai::tool_dialect::resolve_wire_name)
}
pub fn without_calls(text: &str) -> String {
    syntax::without_calls(text, crate::ai::tool_dialect::resolve_wire_name)
}

use crate::model_registry::ToolProtocol;

/// The prompt block to inject when offering `tools` under `protocol`, or `None` when tools are
/// offered via the API `tools` param (native) or not at all. Empty `tools` → `None`.
pub fn tool_prompt(protocol: ToolProtocol, tools: &[NativeToolSpec]) -> Option<String> {
    match protocol {
        ToolProtocol::NativeFunctionCalling | ToolProtocol::None => None,
        ToolProtocol::JsonInPrompt if tools.is_empty() => None,
        ToolProtocol::JsonInPrompt => Some(render_tool_instructions(tools)),
    }
}

