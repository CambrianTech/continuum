//! The served model's tokenizer as a memory block's encoder (CONTINUUM-ENGINE §4.0, "each form made once, read by
//! accessor"; §6, "The block owns its forms"). A block calls it only when something reads a form the block was not
//! born in, once, and keeps what it made: a block born as her generated ids never calls `encode`, and one nobody reads
//! as text never calls `decode`.
//!
//! A block's bytes are its item rendered at the template's edges (its role markers included), so they encode with
//! special tokens parsed, without a BOS: each item's tokens are its own slice of her stream.

use std::hash::{Hash, Hasher};
use std::sync::Arc;

use continuum_context::block::{Encode, EncodeRefused, Revision};

/// The model's tokenizer under the revision of the model file and chat template it serves with.
pub struct ModelEncoder {
    model: Arc<llama::Model>,
    revision: Revision,
}

impl ModelEncoder {
    /// The tokenizer of `model`, loaded from `path`: another file or another template is another revision, so a form
    /// made under this one is never served as current under that one.
    pub fn new(model: Arc<llama::Model>, path: &std::path::Path) -> Self {
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        path.hash(&mut hasher);
        model.chat_template().hash(&mut hasher);
        model.n_vocab().hash(&mut hasher);
        Self { model, revision: Revision(hasher.finish()) }
    }
}

impl Encode for ModelEncoder {
    fn revision(&self) -> Revision {
        self.revision
    }

    fn encode(&self, bytes: &[u8]) -> Result<Arc<[i32]>, EncodeRefused> {
        let text = std::str::from_utf8(bytes).map_err(|refused| EncodeRefused(format!("a block's bytes are not UTF-8: {refused}").into()))?;
        self.model.tokenize(text, false, true).map(Arc::from).map_err(|refused| EncodeRefused(refused.into()))
    }

    fn decode(&self, tokens: &[i32]) -> Result<Arc<[u8]>, EncodeRefused> {
        let llama::PiecesText { text, cut_bytes } = self.model.pieces_text(tokens).map_err(|refused| EncodeRefused(refused.to_string().into()))?;
        if cut_bytes > 0 {
            // A span ending inside a character (an answer cut by its limit): its text ends before that character, as
            // the answer's own text does (`llama_cpp_backend::answer_text`).
            continuum_base::probe!(class = "block.decode.cut_mid_character", cut_bytes, tokens = tokens.len(),
                "a block's ids end inside a multi-byte character: its text ends before that character");
        }
        Ok(Arc::from(text.into_bytes()))
    }
}

