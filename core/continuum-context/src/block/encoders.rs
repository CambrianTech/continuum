//! What a block calls to make a form it was not born in. Declared here, implemented by the engine (the tokenizer)
//! and the embedder, so this crate imports neither. Each says its revision: a form made under one revision is never
//! served as current under another.

use std::sync::Arc;

/// Which build of an encoder made a form: a new tokenizer, chat template or embedding model is a new revision.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Revision(pub u64);

/// Why the tokenizer made no form: its words, from the engine that refused.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EncodeRefused(pub Arc<str>);

/// Bytes to the engine's token ids and back.
pub trait Encode: Send + Sync {
    fn revision(&self) -> Revision;
    fn encode(&self, bytes: &[u8]) -> Result<Arc<[i32]>, EncodeRefused>;
    fn decode(&self, tokens: &[i32]) -> Result<Arc<[u8]>, EncodeRefused>;
}

/// Why an embedding was not made.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EmbedRefused {
    /// The embedder holds no model now.
    Unloaded,
}

/// Bytes to one unit vector.
pub trait Embed: Send + Sync {
    fn revision(&self) -> Revision;
    fn embed(&self, bytes: &[u8]) -> Result<Arc<[f32]>, EmbedRefused>;
}
