//! One turn of the model's chat handling: upstream's `common_chat_session` behind a handle, read through views and
//! finished once with what she said.

use std::ffi::{c_char, c_void};
use std::ptr::NonNull;

use super::{ChatMessage, ChatRefusal, Reply, View};

#[repr(C)]
struct ChatRange {
    begin: usize,
    end: usize,
    message: u32,
}

extern "C" {
    fn continuum_chat_ranges(render: *const c_void, out: *mut *const ChatRange) -> usize;
    fn continuum_chat_render_free(render: *mut c_void);
    fn continuum_chat_render_prompt(render: *const c_void) -> View;
    fn continuum_chat_render_generation_prompt(render: *const c_void) -> View;
    fn continuum_chat_render_stop_count(render: *const c_void) -> usize;
    fn continuum_chat_render_stop(render: *const c_void, at: usize) -> View;
    fn continuum_chat_render_finish(render: *mut c_void, said: *const Utterance, reply: *mut Reply) -> std::ffi::c_int;
    #[cfg(test)]
    fn continuum_chat_render_content_only(reply: *mut Reply) -> std::ffi::c_int;
}

/// What she said: her text, and the ids whose pieces spell it. The ids may run past the text (a trimmed stop, a
/// character cut at her cap); text they do not spell is refused by the parse. A render made without a vocabulary
/// (the content-only render a boundary test builds) reads the text alone.
#[derive(Debug, Clone, Copy)]
pub struct Said<'a> {
    text: &'a str,
    ids: &'a [i32],
}

impl<'a> Said<'a> {
    pub fn new(text: &'a str, ids: &'a [i32]) -> Self {
        Self { text, ids }
    }

    pub fn text(&self) -> &'a str {
        self.text
    }
}

#[repr(C)]
struct Utterance {
    text: *const c_char,
    length: usize,
    ids: *const i32,
    n_ids: usize,
}

/// One rendered turn. Its prompt, generation prompt and stops are checked as UTF-8 once, when it is made, so they
/// are read as `&str` views from then on; [`ChatRender::finish`] consumes it, as the native session finishes once.
pub struct ChatRender {
    ptr: NonNull<c_void>,
}

// Owned by this handle alone and never aliased; it is read from one thread at a time (no `Sync`).
unsafe impl Send for ChatRender {}

impl ChatRender {
    /// The render a native call returned, its texts checked once.
    pub(super) fn taken(ptr: NonNull<c_void>) -> Result<Self, ChatRefusal> {
        let render = Self { ptr };
        unsafe { continuum_chat_render_prompt(render.raw()) }.text(&render, "render", "the prompt")?;
        unsafe { continuum_chat_render_generation_prompt(render.raw()) }.text(&render, "render", "the generation prompt")?;
        for at in 0..render.stop_count() {
            unsafe { continuum_chat_render_stop(render.raw(), at) }.text(&render, "render", "a stop")?;
        }
        Ok(render)
    }

    /// Original wire message and UTF-8 byte range in this exact prompt.
    pub fn shown(&self) -> impl Iterator<Item = (u32, std::ops::Range<usize>)> + '_ {
        let mut ptr = std::ptr::null();
        // SAFETY: the immutable native vector lives until this render is dropped.
        // Empty vectors may have a null data pointer.
        let len = unsafe { continuum_chat_ranges(self.raw(), &mut ptr) };
        let ranges = if len == 0 { &[][..] } else { unsafe { std::slice::from_raw_parts(ptr, len) } };
        ranges.iter().map(|span| (span.message, span.begin..span.end))
    }

    /// The native session, for the sampler built from it (`turn_sampler`).
    pub(super) fn raw(&self) -> *const c_void {
        self.ptr.as_ptr()
    }

    fn stop_count(&self) -> usize {
        unsafe { continuum_chat_render_stop_count(self.raw()) }
    }

    /// Text checked when the render was made.
    fn checked(&self, view: View) -> &str {
        // UTF-8 checked in `taken`; the session never changes it before `finish` consumes the render.
        unsafe { std::str::from_utf8_unchecked(view.bytes(self)) }
    }

    /// The prompt the engine decodes from.
    pub fn prompt(&self) -> &str {
        self.checked(unsafe { continuum_chat_render_prompt(self.raw()) })
    }

    /// The generation prompt the prompt ends with.
    pub fn generation_prompt(&self) -> &str {
        self.checked(unsafe { continuum_chat_render_generation_prompt(self.raw()) })
    }

    /// The prompt without its generation prompt: what a later act that keeps these messages holds unchanged.
    /// `None` when the prompt does not end in its own generation prompt.
    pub fn held(&self) -> Option<&str> {
        self.prompt().strip_suffix(self.generation_prompt())
    }

    /// The template's extra stops.
    pub fn stops(&self) -> impl Iterator<Item = &str> {
        (0..self.stop_count()).map(|at| self.checked(unsafe { continuum_chat_render_stop(self.raw(), at) }))
    }

    /// Her finished turn read by the render's parser: content, reasoning and her calls.
    pub fn finish(self, said: Said<'_>) -> Result<ChatMessage, ChatRefusal> {
        let utterance = Utterance { text: said.text.as_ptr().cast(), length: said.text.len(), ids: said.ids.as_ptr(), n_ids: said.ids.len() };
        let mut reply = Reply::new();
        let status = unsafe { continuum_chat_render_finish(self.ptr.as_ptr(), &utterance, &mut reply) };
        ChatMessage::taken(reply.taken("finish", status)?)
    }

    /// A content-only render without a model, for tests of the boundary itself.
    #[cfg(test)]
    pub(super) fn content_only() -> Result<Self, ChatRefusal> {
        let mut reply = Reply::new();
        let status = unsafe { continuum_chat_render_content_only(&mut reply) };
        Self::taken(reply.taken("render", status)?)
    }
}

impl Drop for ChatRender {
    fn drop(&mut self) {
        unsafe { continuum_chat_render_free(self.ptr.as_ptr()) }
    }
}
