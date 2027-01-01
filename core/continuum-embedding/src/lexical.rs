//! Word overlap as a vector: relevance on any machine, with no model.

use async_trait::async_trait;

use crate::provider::{Embedded, EmbeddingProvider, CALIBRATION_PAIRS};
use crate::similarity::cosine_similarity;

/// Bootstrap embedder: hashing-trick term-frequency vectors. Lowercase, split on
/// non-alphanumeric, hash each token into one of `DIM` buckets, count, then
/// L2-normalize so cosine is a dot product. Captures topical word overlap — a
/// query sharing vocabulary with a memory scores high regardless of recency.
pub struct LexicalEmbedder {
    pub(super) dim: usize,
    /// Measured unrelated-cosine null (mean, std) over [`CALIBRATION_PAIRS`] —
    /// computed at construction (pure CPU, trivial). For a token-overlap space
    /// this is genuinely ≈ (0, 0): disjoint vocabularies share no buckets.
    pub(super) null: (f32, f32),
}

impl Default for LexicalEmbedder {
    fn default() -> Self {
        // 512 buckets — enough to keep collisions low for short engram/burst text
        // without paying for a real model.
        let mut s = Self {
            dim: 512,
            null: (0.0, 0.0),
        };
        s.null = s.measure_null_sync();
        s
    }
}

impl LexicalEmbedder {
    pub fn new() -> Self {
        Self::default()
    }

    /// Sync calibration over [`CALIBRATION_PAIRS`] — the embed body is pure CPU,
    /// so the lexical space can measure its null at construction, no async needed.
    pub(super) fn measure_null_sync(&self) -> (f32, f32) {
        let cosines: Vec<f32> = CALIBRATION_PAIRS
            .iter()
            .map(|(a, b)| cosine_similarity(&self.embed_sync(a), &self.embed_sync(b)))
            .collect();
        let n = cosines.len() as f32;
        let mean = cosines.iter().sum::<f32>() / n;
        let std = (cosines.iter().map(|c| (c - mean).powi(2)).sum::<f32>() / n).sqrt();
        (mean, std)
    }

    /// The pure embed body — shared by the async trait method and the sync
    /// construction-time calibration (one implementation, two entry points).
    pub(super) fn embed_sync(&self, text: &str) -> Vec<f32> {
        let mut v = vec![0.0f32; self.dim];
        let mut token = String::new();
        let push = |tok: &mut String, v: &mut [f32]| {
            if !tok.is_empty() {
                let idx = (Self::hash_token(tok) as usize) % v.len();
                v[idx] += 1.0;
                tok.clear();
            }
        };
        for ch in text.chars() {
            if ch.is_alphanumeric() {
                token.extend(ch.to_lowercase());
            } else {
                push(&mut token, &mut v);
            }
        }
        push(&mut token, &mut v);
        // L2-normalize so cosine == dot product.
        let norm: f32 = v.iter().map(|x| x * x).sum::<f32>().sqrt();
        if norm > 0.0 {
            for x in &mut v {
                *x /= norm;
            }
        }
        v
    }

    /// FNV-1a — a small, fast, deterministic, dependency-free string hash. We do
    /// NOT use Rust's `DefaultHasher` (it is randomized per process, which would
    /// make embeddings non-reproducible across runs — replay would break).
    pub(super) fn hash_token(token: &str) -> u64 {
        let mut h: u64 = 0xcbf29ce484222325;
        for b in token.as_bytes() {
            h ^= *b as u64;
            h = h.wrapping_mul(0x100000001b3);
        }
        h
    }
}

#[async_trait]
impl EmbeddingProvider for LexicalEmbedder {
    fn id(&self) -> &str {
        "lexical-fnv-tf"
    }

    fn dim(&self) -> usize {
        self.dim
    }

    /// Word overlap on the CPU holds no embedder lease: any number of texts is one batch.
    async fn batch_width(&self) -> std::num::NonZeroUsize {
        std::num::NonZeroUsize::MAX
    }
    async fn embed(&self, text: &str) -> Embedded {
        Ok(self.embed_sync(text))
    }

    fn unrelated_null(&self) -> Option<(f32, f32)> {
        Some(self.null)
    }
}
