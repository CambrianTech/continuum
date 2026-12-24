use super::*;

/// Native code would not render tokens as text: it still asked for `needed` bytes after being
/// given exactly what it asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("native code refused to render tokens as text (asked for {needed} bytes)")]
pub struct RenderRefused {
    pub needed: i32,
}

/// An answer's text, decoded once from its pieces' bytes ([`Model::pieces_text`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PiecesText {
    pub text: String,
    /// Bytes of a character the answer was cut inside (it ended at its token budget mid-character):
    /// not text yet, so not in `text`.
    pub cut_bytes: usize,
}

/// Why an answer's bytes are not text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum TextRefused {
    #[error(transparent)]
    Render(RenderRefused),
    #[error("an answer's bytes are not UTF-8 at byte {at}")]
    NotUtf8 { at: usize },
}

impl TryFrom<Vec<u8>> for PiecesText {
    type Error = TextRefused;

    /// `bytes` as text: valid UTF-8, or valid up to a character cut at its end; anything else is
    /// refused, never replaced.
    fn try_from(bytes: Vec<u8>) -> Result<Self, TextRefused> {
        match String::from_utf8(bytes) {
            Ok(text) => Ok(Self { text, cut_bytes: 0 }),
            Err(error) if error.utf8_error().error_len().is_none() => {
                let valid = error.utf8_error().valid_up_to();
                let mut bytes = error.into_bytes();
                let cut_bytes = bytes.len() - valid;
                bytes.truncate(valid);
                let text = String::from_utf8(bytes).map_err(|error| TextRefused::NotUtf8 { at: error.utf8_error().valid_up_to() })?;
                Ok(Self { text, cut_bytes })
            }
            Err(error) => Err(TextRefused::NotUtf8 { at: error.utf8_error().valid_up_to() }),
        }
    }
}

/// The bytes native code wrote into `buf` for one render: `first` is its answer to `buf` as given;
/// a negative answer names the length it needs, so `buf` grows to that once and `render` runs
/// again.
pub(super) fn rendered(first: i32, buf: &mut Vec<u8>, render: impl Fn(&mut Vec<u8>) -> i32) -> Result<usize, RenderRefused> {
    if let Ok(written) = usize::try_from(first) {
        return Ok(written);
    }
    buf.resize(first.unsigned_abs() as usize, 0);
    let second = render(buf);
    usize::try_from(second).map_err(|_| RenderRefused { needed: second })
}

/// One message in a chat sequence: role + content. Input to `render_chat`.
#[derive(Debug, Clone)]
pub struct ChatMsg {
    pub role: String,
    pub content: String,
}

/// Render a chat sequence through a Jinja-style template string, using
/// llama.cpp's built-in template engine. Pure function — takes the
/// template directly so it's unit-testable without loading a GGUF.
///
/// `template`: the model's `tokenizer.chat_template` string, typically
/// obtained from `Model::chat_template()`. `None` is refused here: a model that carries no template of its
/// own is never rendered by a default format — upstream's chatml fallback renders no reasoning and no tools
/// (Soren's qwen3.5-4b-code-forged GGUF carried none; chat_said 9d2d4c883f). A caller holding `None` answers the
/// refusal with an error or a repaired artifact, never by picking a format.
///
/// `add_assistant`: append the assistant-turn-start tokens, telling the
/// model "now generate a reply." Set true for inference, false for
/// evaluating an existing assistant message.
///
/// Returns the rendered prompt string ready for tokenization. Callers
/// must NEVER hand-roll `<|im_start|>...` prefixes — different models
/// use different boundary tokens, and getting it wrong causes the model
/// to emit the boundary tokens as text (the `<|im_end<|>` leak we saw
/// in Teacher AI output 2026-04-20).
pub fn render_chat(
    template: Option<&str>,
    messages: &[ChatMsg],
    add_assistant: bool,
) -> Result<String, String> {
    if messages.is_empty() {
        return Err("render_chat: messages empty".to_string());
    }
    // A missing template is a refusal, never a NULL into llama.cpp's chatml fallback: that default renders no
    // reasoning and no tools (Soren's qwen3.5-4b-code-forged GGUF carried none; chat_said 9d2d4c883f).
    let Some(template) = template else {
        return Err("render_chat: the model carries no chat template; a default format is never served".to_string());
    };
    let tmpl_c = CString::new(template).map_err(|e| format!("template has nul byte: {e}"))?;
    let owned: Vec<(CString, CString)> = messages
        .iter()
        .map(|m| {
            let r = CString::new(m.role.as_str()).map_err(|e| format!("role {e}"))?;
            let c = CString::new(m.content.as_str()).map_err(|e| format!("content {e}"))?;
            Ok::<(CString, CString), String>((r, c))
        })
        .collect::<Result<_, _>>()?;
    let chat: Vec<sys::llama_chat_message> = owned
        .iter()
        .map(|(r, c)| sys::llama_chat_message {
            role: r.as_ptr(),
            content: c.as_ptr(),
        })
        .collect();

    let tmpl_ptr = tmpl_c.as_ptr();
    let render = |buf: &mut Vec<i8>| -> i32 {
        unsafe {
            sys::llama_chat_apply_template(
                tmpl_ptr,
                chat.as_ptr(),
                chat.len(),
                add_assistant,
                // Cast to *mut c_char so the call type-checks on both
                // macOS (c_char = i8) and Linux (c_char = u8). Without
                // this cast the bare *mut i8 from Vec<i8>::as_mut_ptr()
                // mismatches Linux's *mut u8 expectation, breaking the
                // docker Linux build (caught by pre-push docker phase
                // on commit fa4b1034d's push attempt).
                buf.as_mut_ptr() as *mut std::os::raw::c_char,
                buf.len() as i32,
            )
        }
    };

    let initial: usize = messages
        .iter()
        .map(|m| m.role.len() + m.content.len())
        .sum::<usize>()
        * 2
        + 256;
    let mut buf = vec![0i8; initial];
    let mut n = render(&mut buf);
    if n < 0 {
        return Err(format!("llama_chat_apply_template rc={n}"));
    }
    if (n as usize) > buf.len() {
        buf.resize(n as usize, 0);
        n = render(&mut buf);
        if n < 0 || (n as usize) > buf.len() {
            return Err(format!("llama_chat_apply_template retry rc={n}"));
        }
    }
    let bytes: Vec<u8> = buf.into_iter().take(n as usize).map(|b| b as u8).collect();
    String::from_utf8(bytes).map_err(|e| format!("template output not utf-8: {e}"))
}
