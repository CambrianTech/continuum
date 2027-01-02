//! The model's own chat handling, through `chat_boundary.cpp` (llama.cpp common/chat): render a
//! conversation through the GGUF's template with its tools and reasoning, and parse what the model
//! writes into content, reasoning and tool calls. This is what llama-server does for an OpenAI
//! request, in-process, so an in-process mind keeps native tool calls (her hands) and reasoning.
//!
//! A [`ChatRender`] is one turn: upstream's `common_chat_session` built with the model's vocabulary, owning the
//! prompt, the template's parser and the sampling the template asks for. What it holds is read through views
//! (never serialized), and what she wrote reaches its parser as [`Said`]: her text with the ids that spell it,
//! because the parser matches a template's markers by token id. The request crosses in the OpenAI shape upstream
//! parses. A C++ exception is caught on the native side and comes back as a [`ChatRefusal`], never an unwind
//! across Rust.

mod declares;
mod message;
mod read_back;
mod render;
#[cfg(test)]
mod tests;
mod turn_sampler;

pub use message::{ChatCall, ChatMessage};
pub use read_back::{Part, ReadBack, ReadBackMiss};
pub use render::{ChatRender, Said};
pub use turn_sampler::{SamplingKnobs, TurnSampler};

use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::ptr::NonNull;

use super::Model;
use crate::sys;

extern "C" {
    fn continuum_chat_init(model: *const sys::llama_model, override_template: *const c_char, reply: *mut Reply) -> c_int;
    fn continuum_chat_free(chat: *mut c_void);
    fn continuum_chat_render_messages(chat: *const c_void, request: *const c_char, reasoning: c_int, shown: *const u32, count: usize, reply: *mut Reply) -> c_int;
}

/// A view into a native object, valid while that object lives.
#[repr(C)]
#[derive(Clone, Copy)]
struct View {
    text: *const c_char,
    length: usize,
}

impl View {
    /// The viewed bytes, borrowed for as long as `_owner` (the native object holding them) is.
    fn bytes<O>(self, _owner: &O) -> &[u8] {
        // A view's pointer is a live std::string's data (never null) and its length that string's size.
        unsafe { std::slice::from_raw_parts(self.text.cast::<u8>(), self.length) }
    }

    /// The viewed text, refused when it is not UTF-8 (`what` names it).
    fn text<'o, O>(self, owner: &'o O, step: &'static str, what: &str) -> Result<&'o str, ChatRefusal> {
        std::str::from_utf8(self.bytes(owner)).map_err(|refused| ChatRefusal { step, message: format!("{what} is not UTF-8: {refused}") })
    }
}

/// What every native call hands back: its result (a handle) or its error text.
#[repr(C)]
struct Reply {
    out: *mut c_void,
    error: [c_char; 512],
}

impl Reply {
    fn new() -> Self {
        Self { out: std::ptr::null_mut(), error: [0; 512] }
    }

    /// The handle the call returned, or the refusal it reported.
    fn taken(self, step: &'static str, status: c_int) -> Result<NonNull<c_void>, ChatRefusal> {
        if status != 0 {
            return Err(self.refusal(step));
        }
        NonNull::new(self.out).ok_or_else(|| ChatRefusal { step, message: "the native side returned nothing".into() })
    }

    /// The refusal a failed call reported.
    fn refusal(&self, step: &'static str) -> ChatRefusal {
        // The native guard writes with snprintf into a nonempty, zero-initialized buffer.
        let message = unsafe { CStr::from_ptr(self.error.as_ptr()) }.to_string_lossy().into_owned();
        ChatRefusal { step, message }
    }
}

/// The chat handling refused: which step, and what the native side said.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("chat {step} refused: {message}")]
pub struct ChatRefusal {
    pub step: &'static str,
    pub message: String,
}

/// How the model's reasoning comes back from a parse. Typed at the boundary, so an unknown format is
/// unrepresentable rather than defaulted (Codex on #6142).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReasoningFormat {
    /// Reasoning stays in the content.
    None,
    /// The template's own reasoning split, into `reasoning_content`.
    Auto,
    /// Thinking-tag contents into `reasoning_content`, in streamed updates too.
    Deepseek,
    /// Thinking-tag contents into `reasoning_content`, left inline while streaming.
    DeepseekLegacy,
}

impl ReasoningFormat {
    fn code(self) -> c_int {
        match self {
            Self::None => 0,
            Self::Auto => 1,
            Self::Deepseek => 2,
            Self::DeepseekLegacy => 3,
        }
    }
}

/// A model's chat templates, loaded once and used for every render.
pub struct ChatTemplates {
    ptr: NonNull<c_void>,
}

// Owned by this handle alone and never aliased: moving it to another thread is sound. Rendering is
// not claimed to be safe from two threads at once (no `Sync`).
unsafe impl Send for ChatTemplates {}

impl ChatTemplates {
    /// The templates of `model`, or `override_template` in place of the GGUF's own, refused unless they read back a
    /// turn their template writes ([`Self::read_back`]): a model whose format we read wrong never serves a mind. A
    /// model that carries no chat format of its own — none default and none named `tool_use` for common/chat to
    /// promote — and no override is refused here too: upstream's fallback renders no reasoning and no tools, so it
    /// would serve Soren's qwen3.5-4b-code-forged as plain text forever (chat_said 9d2d4c883f, 2026-12-12).
    pub fn new(model: &Model, override_template: Option<&str>) -> Result<Self, ChatRefusal> {
        let override_template = override_template.map(|text| c_text("init", text)).transpose()?;
        if override_template.is_none() && !model.has_chat_format() {
            return Err(ChatRefusal { step: "init", message: "the model carries no chat template of its own and no override was given; a default format is never served".into() });
        }
        let template = override_template.as_ref().map_or(std::ptr::null(), |text| text.as_ptr());
        let mut reply = Reply::new();
        let status = unsafe { continuum_chat_init(model.as_ptr(), template, &mut reply) };
        let templates = Self { ptr: reply.taken("init", status)? };
        templates.read_back(model)?;
        Ok(templates)
    }

    /// Render an OpenAI-shaped request (`messages`, `tools`, `tool_choice`, `json_schema`,
    /// `grammar`, `enable_thinking`, `add_generation_prompt`, `parallel_tool_calls`), parsing its
    /// reasoning as `reasoning`.
    pub fn render(&self, request: &str, reasoning: ReasoningFormat) -> Result<ChatRender, ChatRefusal> {
        self.render_shown(request, reasoning, &[])
    }

    /// Wire indices must be strictly increasing. Only unchanged, rendered text
    /// can yield a range. A template may omit or rearrange a nominated message.
    pub fn render_shown(&self, request: &str, reasoning: ReasoningFormat, shown: &[u32]) -> Result<ChatRender, ChatRefusal> {
        let request = c_text("render", request)?;
        let mut reply = Reply::new();
        let status = unsafe { continuum_chat_render_messages(self.ptr.as_ptr(), request.as_ptr(), reasoning.code(), shown.as_ptr(), shown.len(), &mut reply) };
        ChatRender::taken(reply.taken("render", status)?)
    }
}

impl Drop for ChatTemplates {
    fn drop(&mut self) {
        unsafe { continuum_chat_free(self.ptr.as_ptr()) }
    }
}

fn c_text(step: &'static str, text: &str) -> Result<CString, ChatRefusal> {
    CString::new(text).map_err(|_| ChatRefusal { step, message: "text holds a NUL byte".into() })
}
