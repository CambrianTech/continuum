//! What her render's parser read from her turn, held natively and read through views.

use std::ffi::c_void;
use std::ptr::NonNull;

use super::{ChatRefusal, View};

extern "C" {
    fn continuum_chat_message_free(message: *mut c_void);
    fn continuum_chat_message_content(message: *const c_void) -> View;
    fn continuum_chat_message_reasoning(message: *const c_void) -> View;
    fn continuum_chat_message_call_count(message: *const c_void) -> usize;
    fn continuum_chat_message_call_id(message: *const c_void, at: usize) -> View;
    fn continuum_chat_message_call_name(message: *const c_void, at: usize) -> View;
    fn continuum_chat_message_call_arguments(message: *const c_void, at: usize) -> View;
}

/// Her parsed turn: content, reasoning and her calls, each text checked as UTF-8 once when it is made.
pub struct ChatMessage {
    ptr: NonNull<c_void>,
}

// Owned by this handle alone and never aliased; it is read, never changed.
unsafe impl Send for ChatMessage {}

/// One of her calls, borrowed from its message.
#[derive(Debug, Clone, Copy)]
pub struct ChatCall<'a> {
    /// Empty when the template names no call id (Qwen's).
    pub id: &'a str,
    pub name: &'a str,
    /// The JSON text of her arguments, as the template's parser assembled it from her tool's schema.
    pub arguments: &'a str,
}

impl ChatMessage {
    /// The message a native call returned, its texts checked once.
    pub(super) fn taken(ptr: NonNull<c_void>) -> Result<Self, ChatRefusal> {
        let message = Self { ptr };
        unsafe { continuum_chat_message_content(message.raw()) }.text(&message, "finish", "the content")?;
        unsafe { continuum_chat_message_reasoning(message.raw()) }.text(&message, "finish", "the reasoning")?;
        for at in 0..message.call_count() {
            unsafe { continuum_chat_message_call_id(message.raw(), at) }.text(&message, "finish", "a call id")?;
            unsafe { continuum_chat_message_call_name(message.raw(), at) }.text(&message, "finish", "a call name")?;
            unsafe { continuum_chat_message_call_arguments(message.raw(), at) }.text(&message, "finish", "a call's arguments")?;
        }
        Ok(message)
    }

    fn raw(&self) -> *const c_void {
        self.ptr.as_ptr()
    }

    fn call_count(&self) -> usize {
        unsafe { continuum_chat_message_call_count(self.raw()) }
    }

    /// Text checked when the message was made.
    fn checked(&self, view: View) -> &str {
        // UTF-8 checked in `taken`; the message is never changed after it.
        unsafe { std::str::from_utf8_unchecked(view.bytes(self)) }
    }

    /// Her visible text.
    pub fn content(&self) -> &str {
        self.checked(unsafe { continuum_chat_message_content(self.raw()) })
    }

    /// Her reasoning, empty when she wrote none.
    pub fn reasoning(&self) -> &str {
        self.checked(unsafe { continuum_chat_message_reasoning(self.raw()) })
    }

    /// Her calls, in the order she wrote them.
    pub fn calls(&self) -> impl Iterator<Item = ChatCall<'_>> {
        (0..self.call_count()).map(|at| ChatCall {
            id: self.checked(unsafe { continuum_chat_message_call_id(self.raw(), at) }),
            name: self.checked(unsafe { continuum_chat_message_call_name(self.raw(), at) }),
            arguments: self.checked(unsafe { continuum_chat_message_call_arguments(self.raw(), at) }),
        })
    }
}

impl Drop for ChatMessage {
    fn drop(&mut self) {
        unsafe { continuum_chat_message_free(self.ptr.as_ptr()) }
    }
}
