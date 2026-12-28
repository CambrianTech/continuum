//! What turns text into a vector: the one interface every embedder answers, and the measure of how alike two unrelated texts
//! read in its space.

use async_trait::async_trait;

use crate::similarity::cosine_similarity;
pub use continuum_types::ai::embed_unavailable::EmbedUnavailable;

/// One text's embedding, or why there is none.
pub type Embedded = Result<Vec<f32>, EmbedUnavailable>;

/// A backend that turns text into a dense vector. **Async** because real backends
/// do IO: a neural embedder runs a model forward pass, a grid embedder makes a
/// cross-grid round-trip. The lexical bootstrap is sync-bodied (cheap) but still
/// exposes the async signature so all backends are interchangeable. The
/// content-addressed cache (CachingEmbeddingProvider) makes repeat embeds a sync
/// map hit, so the async cost is paid once per unique content.
#[async_trait]
pub trait EmbeddingProvider: Send + Sync {
    /// Stable identifier for the embedding space (so vectors from different
    /// providers are never silently mixed).
    fn id(&self) -> &str;
    /// The vector dimensionality.
    fn dim(&self) -> usize;
    /// Embed text into a (typically L2-normalized) vector of length `dim()`, or say why there is none.
    async fn embed(&self, text: &str) -> Embedded;
    /// How many texts one `embed_many` call embeds under one hold of the embedder (one lease). A
    /// caller that must stay responsive asks at most this many at a time, and the rest on its next call.
    async fn batch_width(&self) -> std::num::NonZeroUsize;
    /// Embed several texts, in order, one answer per text. The default embeds them one by one; a provider whose
    /// backend takes a batch overrides it, so N texts cost one call, one lease and one queue
    /// wait instead of N. Measured on the 5090 2026-10-10: a gene signature minted text by
    /// text spent ~75 min of a 113-example dispatch in `genome/job-create`, ~1.5 embeds/min,
    /// each taking its own embed lease behind serving (card d157d382).
    async fn embed_many(&self, texts: &[String]) -> Vec<Embedded> {
        let mut out = Vec::with_capacity(texts.len());
        for text in texts {
            out.push(self.embed(text).await);
        }
        out
    }
    /// The MEASURED null distribution of this embedder's cosine over UNRELATED
    /// text pairs: `(mean, std)`. Neural embedding spaces are anisotropic —
    /// unrelated texts do NOT score ~0 (Qwen3-Embedding baselines near 0.25–0.3)
    /// — so any absolute cosine threshold calibrated for one embedder silently
    /// breaks under another (glass-boxed live 2026-07-10: a 0.15 recall floor
    /// filtered nothing under the neural embedder and saturated-salience chatter
    /// surfaced identically on 11/11 unrelated coding tasks). Consumers gate by
    /// SIGNIFICANCE against this null — "does this pair score like an unrelated
    /// pair?" — pure geometry, embedder-agnostic and language-agnostic by
    /// construction (never strings/keywords: a German room must work identically).
    /// `None` = this provider has not calibrated; consumers fall back to their
    /// legacy behavior. Implementations MEASURE it (embed [`CALIBRATION_PAIRS`]
    /// once at init), never assume it.
    fn unrelated_null(&self) -> Option<(f32, f32)> {
        None
    }
    /// Does cosine in this space stand for MEANING? A neural embedder says yes. A
    /// token-overlap space says no: two distinct cards that share "the / test /
    /// fails / on" score 0.70 in `lexical-fnv-tf` — a fine ranking fallback for
    /// recall, never a judgment that two things are the same. Consumers that turn
    /// similarity into an ACT (grouping duplicates, closing a card) must refuse on a
    /// non-semantic space (Cormac, #4140). Default `false` by cost asymmetry: a
    /// wrong "no" refuses (recoverable); a wrong "yes" merges distinct items.
    fn is_semantic(&self) -> bool {
        false
    }
}

/// Canned UNRELATED text pairs for measuring an embedder's cosine null
/// distribution. Calibration probes (measurement data), not matching logic —
/// deliberately diverse in topic, register, length AND LANGUAGE (an English-only
/// null would mis-measure the space a multilingual room actually queries in).
pub const CALIBRATION_PAIRS: &[(&str, &str)] = &[
    (
        "the invoice for March is overdue",
        "a heron stood motionless in the shallows",
    ),
    (
        "fn main() { println!(\"hello\"); }",
        "she packed two sweaters for the trip north",
    ),
    (
        "die Sitzung wurde auf Donnerstag verschoben",
        "el río bajaba turbio después de la tormenta",
    ),
    (
        "our quarterly revenue grew eight percent",
        "the sonata's third movement is in A minor",
    ),
    (
        "git rebase rewrites commit history",
        "la soupe manque de sel et d'une feuille de laurier",
    ),
    (
        "降雨量は流域全体で予想を上回った",
        "the defendant waived the right to a jury",
    ),
    (
        "the cache invalidation bug ships tomorrow",
        "auf dem Bergrücken blühten die Wildblumen früh",
    ),
    (
        "please review the attached slide deck",
        "der Springer gabelte Dame und Turm",
    ),
];

/// Measure an embedder's unrelated-cosine null distribution over
/// [`CALIBRATION_PAIRS`]: embed each pair, cosine each, return `(mean, std)`.
/// Population std — the pairs ARE the calibration population. ~16 embeds, paid
/// once at init (and cached by the content-addressed cache wrapper). Any pair the embedder
/// gives no vector for refuses the whole measure: a missing pair scored as a cosine of 0 would
/// pull the null toward 0 and widen it, and the null is kept for the process's life.
pub async fn measure_unrelated_null(provider: &dyn EmbeddingProvider) -> Result<(f32, f32), EmbedUnavailable> {
    let mut cosines = Vec::with_capacity(CALIBRATION_PAIRS.len());
    for (a, b) in CALIBRATION_PAIRS {
        let (va, vb) = futures::join!(provider.embed(a), provider.embed(b));
        cosines.push(cosine_similarity(&va?, &vb?));
    }
    let n = cosines.len() as f32;
    let mean = cosines.iter().sum::<f32>() / n;
    let std = (cosines.iter().map(|c| (c - mean).powi(2)).sum::<f32>() / n).sqrt();
    Ok((mean, std))
}
