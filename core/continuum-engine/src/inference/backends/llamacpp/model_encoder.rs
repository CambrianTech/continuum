//! The loaded model's tokenizer as a block's encoder (CONTINUUM-ENGINE.md §6, "Born in one form, the rest on
//! request"): a block born as bytes is tokenized by it once, the first time the engine reads it; a block born as her
//! generated ids is decoded by it once, only when a reader asks. Its revision is the vocabulary itself, so ids made
//! under another tokenizer are never served as current under this one.

use std::sync::Arc;

use continuum_context::block::{Encode, EncodeRefused, Revision};
use llama::Model;
use sha2::{Digest, Sha256};

pub struct ModelEncoder {
    model: Arc<Model>,
    revision: Revision,
}

impl ModelEncoder {
    /// The encoder of `model`. Reads every token's piece once to name the vocabulary (a one-time pass at load,
    /// never on an act's path).
    pub fn of(model: Arc<Model>) -> Result<Self, EncodeRefused> {
        let mut hash = Sha256::new();
        let n_vocab = model.n_vocab();
        hash.update(n_vocab.to_le_bytes());
        let mut piece = Vec::new();
        for token in 0..n_vocab {
            let bytes = model.special_piece_into(token, &mut piece).map_err(|refused| EncodeRefused(format!("token {token} has no piece: {refused:?}").into()))?;
            hash.update((bytes.len() as u32).to_le_bytes());
            hash.update(bytes);
        }
        let digest: [u8; 32] = hash.finalize().into();
        // a revision is the digest's leading u64: as many bytes as the revision holds
        const REVISION_BYTES: usize = size_of::<u64>();
        let mut leading = [0u8; REVISION_BYTES];
        leading.copy_from_slice(&digest[..REVISION_BYTES]);
        Ok(Self { model, revision: Revision(u64::from_le_bytes(leading)) })
    }
}

impl Encode for ModelEncoder {
    fn revision(&self) -> Revision {
        self.revision
    }

    /// A block's bytes as the template's own tokens would hold them: special tokens parsed (a block opens and closes
    /// on the template's control tokens), no BOS (a block is never a prompt's start by itself).
    fn encode(&self, bytes: &[u8]) -> Result<Arc<[i32]>, EncodeRefused> {
        let text = std::str::from_utf8(bytes).map_err(|refused| EncodeRefused(format!("a block's bytes are not UTF-8: {refused}").into()))?;
        self.model.tokenize(text, false, true).map(Arc::from).map_err(|refused| EncodeRefused(refused.into()))
    }

    /// Her ids as the bytes their pieces render with control tokens' own text, concatenated: the bytes `encode` reads
    /// back as the same ids.
    fn decode(&self, tokens: &[i32]) -> Result<Arc<[u8]>, EncodeRefused> {
        let (mut bytes, mut piece) = (Vec::with_capacity(tokens.len().saturating_mul(4)), Vec::new());
        for &token in tokens {
            bytes.extend_from_slice(self.model.special_piece_into(token, &mut piece).map_err(|refused| EncodeRefused(format!("token {token} has no piece: {refused:?}").into()))?);
        }
        Ok(Arc::from(bytes))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vocab() -> Arc<Model> {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../vendor/llama.cpp/models/ggml-vocab-qwen35.gguf");
        match Model::load_vocab(&path) {
            Ok(model) => Arc::new(model),
            Err(refused) => panic!("{}: {refused}", path.display()),
        }
    }

    // what this catches: a block that cannot come back as the bytes it was born from (her generated span decoded for a
    // reader must be what she wrote, control tokens included), and a revision that does not name the vocabulary (two
    // loads of one tokenizer must agree, or every token-born block reads as stale after a restart).
    #[test]
    fn a_block_round_trips_through_the_model_tokenizer_under_one_revision() {
        let model = vocab();
        let (Ok(first), Ok(again)) = (ModelEncoder::of(Arc::clone(&model)), ModelEncoder::of(model)) else { panic!("the vocabulary names itself") };
        assert_eq!(first.revision(), again.revision(), "one vocabulary, one revision");
        let text = "<|im_start|>assistant\n<think>\nread the file first\n</think>\n\n<tool_call>\n<function=code_read>\n</function>\n</tool_call><|im_end|>\n";
        let Ok(ids) = first.encode(text.as_bytes()) else { panic!("her turn tokenizes") };
        assert!(ids.len() < text.len() / 2, "control tokens parse as one token each, not as text: {} ids", ids.len());
        let Ok(back) = first.decode(&ids) else { panic!("her ids decode") };
        assert_eq!(std::str::from_utf8(&back).ok(), Some(text));
    }
}
