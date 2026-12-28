//! Why a text has no vector.

/// Why a provider gave no vector for a text. Its relevance is UNKNOWN, never zero: a consumer that
/// scores it as a cosine of 0 calls a memory irrelevant because the embedder had no room (the M5,
/// 2026-12-22: 2,205 recall embeds refused at 0 governed bytes in 110 minutes, each recall read as
/// "nothing relevant"), and one that keeps it keeps that verdict after the embedder recovers.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum EmbedUnavailable {
    /// The resource owner declined this batch. A consumer can wait on the same pool.
    #[error("embedding {pool:?} lease refused: {requested} bytes requested, {available} available")]
    Refused { pool: crate::resource_kind::ResourceKind, requested: u64, available: u64 },
    /// The backend refused or failed this text: no room for its context, a degenerate vector, a
    /// lane that is gone. The backend's own words.
    #[error("the embedder gave no vector: {0}")]
    Failed(String),
    /// A batch answered with a different number of vectors than texts.
    #[error("asked for {asked} embeddings, got {got}")]
    Miscounted { asked: usize, got: usize },
    /// The backend answered a vector with no signal in it: empty, all zero, or not finite. Never
    /// cached and never scored, where it would read as a cosine of 0.
    #[error("the embedder answered an empty, zero or non-finite vector")]
    Degenerate,
    /// A vector of another length than this space's: another model answered. Never cached under this space's name.
    #[error("a vector of {got} numbers is not of this space of {declared}: another model answered")]
    OtherSpace { declared: usize, got: usize },
}

impl From<String> for EmbedUnavailable {
    fn from(error: String) -> Self {
        Self::Failed(error)
    }
}
