//! What a block calls to make a form it was not born in. Declared here, implemented by the engine (the tokenizer)
//! and the embedder, so this crate imports neither. Each says its revision: a form made under one revision is never
//! served as current under another.

use std::sync::Arc;

/// Which build of an encoder made a form: a new tokenizer, chat template or embedding model is a new revision.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Revision(pub u64);

/// Bytes to the engine's token ids and back.
pub trait Encode: Send + Sync {
    fn revision(&self) -> Revision;
    fn encode(&self, bytes: &[u8]) -> Arc<[i32]>;
    fn decode(&self, tokens: &[i32]) -> Arc<[u8]>;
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
