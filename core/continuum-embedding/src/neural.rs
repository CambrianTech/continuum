//! An embedding model behind the interface: meaning, not shared words. It asks whatever adapter serves the model.

use std::sync::Arc;

use async_trait::async_trait;
use continuum_types::ai::adapter::AIProviderAdapter;
use continuum_types::ai::types::{EmbeddingInput, EmbeddingRequest};

use crate::provider::{measure_unrelated_null, EmbedUnavailable, Embedded, EmbeddingProvider};

/// Neural embedder behind the trait — semantic relevance, not just lexical
/// overlap. Wraps an `AIProviderAdapter` that has loaded a retrieval embedding
/// model (the grid's canonical Qwen3-Embedding-0.6B); `embed` calls
/// `create_embedding` (GPU forward pass via llama.cpp Metal/CUDA — the fast path).
///
/// `id()` returns the MODEL SLUG (not a transport prefix) so vectors share cache
/// space with the grid embedder serving the same model ("identity is the model,
/// transport is the policy"). Wrapped in `CachingEmbeddingProvider` in production
/// so the GPU embed runs once per unique content and every persona reuses it.
/// The most texts one neural embed request carries. derived-or-floor: a floor that bounds one
/// request's body and the lane's batch, far above the 1 the per-text path paid per call.
pub(super) const NEURAL_EMBED_BATCH: std::num::NonZeroUsize = std::num::NonZeroUsize::MIN.saturating_add(31); // 32

pub struct NeuralEmbeddingProvider {
    pub(super) adapter: Arc<dyn AIProviderAdapter>,
    /// The canonical model slug = the embedding space identity + cache key.
    pub(super) model_slug: String,
    /// Vector dimensionality (Qwen3-Embedding-0.6B = 1024).
    pub(super) dim: usize,
    /// Measured unrelated-cosine null — set once by [`calibrate`](Self::calibrate)
    /// at resolve time (a neural space MUST measure its anisotropy; assuming ~0
    /// is the bug class that let a 0.15 floor filter nothing).
    pub(super) null: std::sync::OnceLock<(f32, f32)>,
}

impl NeuralEmbeddingProvider {
    pub fn new(
        adapter: Arc<dyn AIProviderAdapter>,
        model_slug: impl Into<String>,
        dim: usize,
    ) -> Self {
        Self {
            adapter,
            model_slug: model_slug.into(),
            dim,
            null: std::sync::OnceLock::new(),
        }
    }

    /// Measure this space's unrelated-cosine null over [`CALIBRATION_PAIRS`]
    /// (~16 forward passes, paid once at resolve time). Idempotent once measured; a measure the
    /// embedder could not complete is refused and nothing is kept, so a later call measures again.
    pub async fn calibrate(&self) -> Result<(f32, f32), EmbedUnavailable> {
        if let Some(n) = self.null.get() {
            return Ok(*n);
        }
        let measured = measure_unrelated_null(self).await?;
        Ok(*self.null.get_or_init(|| measured))
    }

    /// `vector` as one of this space: it carries signal and has the space's length, or it is refused.
    fn of_this_space(&self, vector: Vec<f32>) -> Embedded {
        if !probe_indicates_usable(&vector) {
            return Err(self.unavailable(EmbedUnavailable::Degenerate, 1));
        }
        if vector.len() != self.dim {
            return Err(self.unavailable(EmbedUnavailable::OtherSpace { declared: self.dim, got: vector.len() }, 1));
        }
        Ok(vector)
    }

    /// One failed request, said where it happened: the texts it covered have no vector, and their
    /// relevance is unknown.
    fn unavailable(&self, failed: EmbedUnavailable, texts: usize) -> EmbedUnavailable {
        continuum_base::probe!(
            class = "embedding.neural.failed",
            model = %self.model_slug,
            texts = texts,
            error = %failed,
            "neural embed gave no vector: these texts' relevance is unknown until the embedder answers"
        );
        failed
    }
}

#[async_trait]
impl EmbeddingProvider for NeuralEmbeddingProvider {
    fn id(&self) -> &str {
        &self.model_slug
    }

    fn dim(&self) -> usize {
        self.dim
    }

    async fn batch_width(&self) -> std::num::NonZeroUsize {
        NEURAL_EMBED_BATCH
    }
    async fn embed(&self, text: &str) -> Embedded {
        let request = EmbeddingRequest {
            input: EmbeddingInput::Single(text.to_string()),
            model: Some(self.model_slug.clone()),
            provider: None,
        };
        // A failure is said by its probe here, where it happened, and handed to the caller typed: its
        // relevance is unknown, never the cosine of an empty vector.
        match self.adapter.create_embedding(request).await {
            Ok(resp) => {
                let got = resp.embeddings.len();
                match resp.embeddings.into_iter().next() {
                    Some(vector) => self.of_this_space(vector),
                    None => Err(self.unavailable(EmbedUnavailable::Miscounted { asked: 1, got }, 1)),
                }
            }
            Err(e) => Err(self.unavailable(e, 1)),
        }
    }

    async fn embed_many(&self, texts: &[String]) -> Vec<Embedded> {
        let mut out = Vec::with_capacity(texts.len());
        for chunk in texts.chunks(NEURAL_EMBED_BATCH.get()) {
            let request = EmbeddingRequest {
                input: EmbeddingInput::Multiple(chunk.to_vec()),
                model: Some(self.model_slug.clone()),
                provider: None,
            };
            let failed = match self.adapter.create_embedding(request).await {
                Ok(resp) if resp.embeddings.len() == chunk.len() => {
                    out.extend(resp.embeddings.into_iter().map(|vector| self.of_this_space(vector)));
                    continue;
                }
                Ok(resp) => EmbedUnavailable::Miscounted { asked: chunk.len(), got: resp.embeddings.len() },
                Err(e) => e,
            };
            let failed = self.unavailable(failed, chunk.len());
            out.extend(std::iter::repeat_with(|| Err(failed.clone())).take(chunk.len())); // cold: one answer per text of a failed batch
        }
        out
    }

    fn unrelated_null(&self) -> Option<(f32, f32)> {
        self.null.get().copied()
    }
    fn is_semantic(&self) -> bool {
        true
    }
}

/// The grid's canonical retrieval embedding model + its dimensionality. One
/// embedding SPACE across the grid keeps vectors comparable everywhere
/// ([[embeddings-are-per-content-computed-once-shared]]).
pub const CANONICAL_EMBED_MODEL: &str = "qwen3-embedding-0.6b";

/// The length of every Qwen3-Embedding-0.6B vector: an answer of another length is refused.
pub const CANONICAL_EMBED_DIM: usize = 1024;

/// Does a vector carry signal? Usable = non-empty, at least one non-zero component, and
/// all-finite. The resolver's probe uses it to tell a working embed model from one that is not
/// serving, and every neural answer passes it or is refused as [`EmbedUnavailable::Degenerate`],
/// so "no signal" is never stored or scored. Pure → TDD'd.
pub fn probe_indicates_usable(probe: &[f32]) -> bool {
    !probe.is_empty() && probe.iter().any(|x| *x != 0.0) && probe.iter().all(|x| x.is_finite())
}
