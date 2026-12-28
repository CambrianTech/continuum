//! `GeneSignature` — a gene's identity in embedding space, COMPUTED at mint,
//! never authored ([[gene-routing-is-distance-not-keywords]]).
//!
//! The routing question "which gene helps this task?" is nearest-neighbor in
//! the SAME embedding space engram recall uses — gene recall and memory recall
//! are one problem, so this module reuses the one embedding lane
//! ([`crate::ai::embedding`]) and the one clustering kernel
//! ([`crate::ai::embedding::vector_math::detect_clusters`]), never a parallel space.
//!
//! # Where signatures come from and where they live
//!
//! The training corpus is in hand exactly once: at `genome/job-create`, before
//! the dataset is consumed by the trainer. The chain used to BREAK there — by
//! the time the L3 sentinel adopted a gene, the corpus that produced it was no
//! longer referenceable (audited 2026-08-22: `WatchedJob` carried `eval_set`
//! but no corpus pointer). So: **mint at job-create**, carry on the
//! [`WatchedJob`](crate::genome::fine_tuning::WatchedJob), and the sentinel
//! **stamps** the adopted gene's signature into the [`SignatureStore`] sidecar
//! beside the adapter manifest — a sidecar, not a `TrainedAdapter` field,
//! because the manifest struct derives `Eq` (a `Vec<f32>` would forfeit it)
//! and because old manifests must keep loading byte-identically.
//!
//! # The shape
//!
//! - `centroid` — L2-normalized mean of the corpus embeddings: the gene's
//!   center of mass.
//! - `subspaces` — cluster centroids over the same embeddings: a gene is near
//!   SEVERAL domains (an FP gene is near Scheme AND near parsers), and
//!   similarity takes the max over centroid+subspaces so tangential reach
//!   survives averaging.
//! - `embedder` + `dim` — the embedding-SPACE identity. Similarity across
//!   mismatched spaces is meaningless, so [`GeneSignature::similarity_in`]
//!   returns `None` on mismatch (honest absence, never a lying 0.0) and the
//!   caller falls back to its non-signature path.
//! - `corpus` — the [`CorpusRef`] (name + `sha256:` hash + size): the
//!   falsifiable mint provenance a gene card publishes.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::ai::embedding::{cosine_similarity, EmbeddingProvider, Null};
use crate::genome::corpus_ref::CorpusRef;

/// How far above the embedder's unrelated-pair mean, in its measured standard deviations, a
/// neighborhood must sit to be a theme: the conventional 3 sigma, the same bar recall uses. A
/// definition of "not chance", not a tuned cosine: the floor it gives is the live embedder's own.
const THEME_SIGMAS: f32 = 3.0;

/// What a signature's subspaces were cut by, from the embedder's measured null: the similarity a
/// theme's members share and how many a corpus of `n` needs for the theme to beat chance.
#[derive(Debug, Clone, Copy, PartialEq)]
struct ThemeBar {
    floor: f32,
    members: usize,
    /// Where the chance rate behind `members` came from (an estimate until the null is counted).
    basis: crate::ai::embedding::TailBasis,
}

impl ThemeBar {
    /// `None` when the embedder has no measured null: no subspaces are cut, never a default floor.
    fn of(null: Option<Null>, n: usize) -> Option<Self> {
        let null = null?;
        // An unrelated pair clears the floor at the floor's own rate p, and a theme is a seed text
        // with k-1 neighbors above it. Each seed's neighbor count is Binomial(n-1, p); with n seeds
        // tried, a k is a theme when n * P(neighbors >= k-1) is still within p (family-corrected at
        // the floor's significance). No k that small: no theme can be told from chance.
        let rate = null.tail_rate(THEME_SIGMAS);
        let seeds = n as f64;
        let members = match (2..=n).find(|&k| seeds * binomial_tail(n - 1, k - 1, rate) <= rate) {
            Some(k) => k,
            // more members than the corpus holds: the kernel cuts nothing
            None => n + 1,
        };
        Some(Self { floor: null.floor(THEME_SIGMAS), members, basis: null.tail_basis() })
    }
}

/// P(X >= at_least) for X ~ Binomial(trials, rate), summed directly from `at_least` up (never
/// 1 - cdf, which loses the small tails this is asked for), all in logs: a term like
/// (1 - rate)^trials underflows past ~5e5 trials, and the mass can sit far above `at_least`.
fn binomial_tail(trials: usize, at_least: usize, rate: f64) -> f64 {
    if at_least > trials {
        return 0.0;
    }
    let log_odds = (rate / (1.0 - rate)).ln();
    // log pmf(i + 1) = log pmf(i) + ln((trials - i) / (i + 1)) + ln(odds)
    let step = |i: usize| ((trials - i) as f64 / (i + 1) as f64).ln() + log_odds;
    let mut log_pmf = trials as f64 * (-rate).ln_1p();
    for i in 0..at_least {
        log_pmf += step(i);
    }
    let peak = trials as f64 * rate;
    let mut log_tail = f64::NEG_INFINITY;
    for i in at_least..=trials {
        // log(e^a + e^b) without leaving logs
        let (high, low) = if log_tail > log_pmf { (log_tail, log_pmf) } else { (log_pmf, log_tail) };
        log_tail = high + (low - high).exp().ln_1p();
        // past the peak the terms only shrink: stop once they no longer move the sum
        if i as f64 > peak && log_pmf < log_tail + f64::EPSILON.ln() {
            break;
        }
        if i < trials {
            log_pmf += step(i);
        }
    }
    log_tail.exp()
}

/// Why a signature was not minted: a caller matches on it; `Display` gives the words.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum MintRefusal {
    /// A signature minted from nothing would route by noise.
    #[error("gene signature mint refused: empty corpus (routing by noise)")]
    EmptyCorpus,
    #[error("embedder '{embedder}' returned {got} vectors for {asked} texts — refusing a corrupt signature")]
    Miscounted { embedder: String, asked: usize, got: usize },
    #[error("embedder '{embedder}' gave no vector for a corpus text ({unavailable}) — refusing a partial signature")]
    Unembedded { embedder: String, unavailable: crate::ai::embedding::EmbedUnavailable },
    #[error("embedder '{embedder}' returned {got} dims (declared {declared}) — refusing a corrupt signature")]
    WrongDimensions { embedder: String, declared: usize, got: usize },
}

/// A gene's computed identity in embedding space. See the module docs.
/// `PartialEq` (never `Eq`: f32) so layer structs comparing themselves can hold one.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GeneSignature {
    /// Embedding-space identity — the provider's `id()` at mint time.
    pub embedder: String,
    /// Vector dimensionality of that space.
    pub dim: usize,
    /// L2-normalized mean of the corpus embeddings.
    pub centroid: Vec<f32>,
    /// Cluster centroids (each L2-normalized), largest clusters first: every theme that beats
    /// chance at the embedder's measured null. Empty for a corpus with one theme, or an embedder
    /// with no measured null.
    pub subspaces: Vec<Vec<f32>>,
    /// Falsifiable mint provenance: which corpus, hashed, how big.
    pub corpus: CorpusRef,
    /// Unix-ms mint time (receipt-age axis for later fitness decay).
    pub minted_at_ms: u64,
    /// Lineage: the gene this one was forked from (`Decision::Fork`), by where it lived
    /// when the fork was decided. Absent on a mint. Propagation, half of fitness
    /// (GENE-REUSE-FORK-MINT.md §3a), is counted from these.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<crate::genome::competence::GeneRef>,
    /// The gene's REGION, measured at mint: the similarity to this signature that
    /// [`REGION_QUANTILE`] of its own training examples clear (GENE-REUSE-FORK-MINT §3d,
    /// "the floor is the gene's own spread"). A turn is inside the gene when its need is at
    /// least this near; a broad gene has a wide region, a narrow one a narrow region. Absent
    /// on signatures minted before it was filed: selection then falls back to the space's
    /// measured null (`genome::selection`), never to a hand-tuned cosine.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub region: Option<f32>,
}

/// Which share of a gene's own training examples its region must hold: the region's edge
/// is the similarity at this low quantile, so nine in ten of the examples that made the
/// gene lie inside it. A definition of "inside", not a tuned threshold: the threshold it
/// produces is measured per gene, from the gene's own corpus.
pub const REGION_QUANTILE: f32 = 0.10;

/// L2-normalize in place; a zero vector stays zero (and can never win a max).
fn normalize(v: &mut [f32]) {
    let norm = v.iter().map(|x| x * x).sum::<f32>().sqrt();
    if norm > f32::EPSILON {
        for x in v.iter_mut() {
            *x /= norm;
        }
    }
}

impl GeneSignature {
    /// Mint a signature from the training corpus. Embeds every text through
    /// the ONE embedding lane (the content-addressed cache absorbs repeats),
    /// takes the normalized mean as centroid, and cluster centroids as
    /// subspaces. An empty corpus fails loud — a signature minted from
    /// nothing would route by noise.
    pub async fn mint(
        corpus_texts: &[String],
        corpus: CorpusRef,
        embedder: &Arc<dyn EmbeddingProvider>,
        now_ms: u64,
    ) -> Result<Self, MintRefusal> {
        if corpus_texts.is_empty() {
            return Err(MintRefusal::EmptyCorpus);
        }
        let started = std::time::Instant::now();
        // A signature needs every vector. Ask for one full provider lease at a time so a
        // refused batch ends the mint before any more work is scheduled. Borrow each slice
        // in corpus order, keeping the vectors needed by the shared clustering kernel.
        let width = embedder.batch_width().await.get();
        let dim = embedder.dim();
        let mut embeddings = Vec::with_capacity(corpus_texts.len());
        for texts in corpus_texts.chunks(width) {
            let batch = embedder.embed_many(texts).await;
            if batch.len() != texts.len() {
                return Err(MintRefusal::Miscounted {
                    embedder: embedder.id().to_owned(),
                    asked: texts.len(),
                    got: batch.len(),
                });
            }
            for answer in batch {
                let vector = answer.map_err(|unavailable| MintRefusal::Unembedded {
                    embedder: embedder.id().to_owned(),
                    unavailable,
                })?;
                if vector.len() != dim {
                    return Err(MintRefusal::WrongDimensions {
                        embedder: embedder.id().to_owned(),
                        declared: dim,
                        got: vector.len(),
                    });
                }
                embeddings.push(vector);
            }
        }
        continuum_base::probe!(
            class = "genome.signature.embedded",
            embedder = %embedder.id(),
            texts = corpus_texts.len() as u64,
            ms = started.elapsed().as_millis() as u64,
            "a gene signature's corpus was embedded"
        );
        // Centroid: mean of (already-normalized) embeddings, re-normalized.
        let mut centroid = vec![0.0f32; dim];
        for e in &embeddings {
            for (c, x) in centroid.iter_mut().zip(e) {
                *c += x;
            }
        }
        let n = embeddings.len() as f32;
        for c in centroid.iter_mut() {
            *c /= n;
        }
        normalize(&mut centroid);

        // Subspaces: the shared clustering kernel at the embedder's own bar, largest themes first.
        // An embedder with no measured null cuts none (the centroid and region still route).
        let bar = ThemeBar::of(Null::measured(embedder.unrelated_null()), embeddings.len());
        let mut clusters = match bar {
            Some(bar) => crate::ai::embedding::vector_math::detect_clusters(&embeddings, bar.floor, bar.members),
            None => Vec::new(),
        };
        // Visible live until the null calibration's re-mint diff: what each mint cut by.
        match bar {
            Some(bar) => continuum_base::probe!(
                class = "genome.signature.themes",
                embedder = %embedder.id(),
                texts = embeddings.len() as u64,
                floor = f64::from(bar.floor),
                members = bar.members as u64,
                tail_basis = bar.basis.as_str(),
                subspaces = clusters.len() as u64,
                "a gene signature cut its subspaces at the embedder's measured null"
            ),
            None => continuum_base::probe!(
                class = "genome.signature.themes_unmeasured",
                embedder = %embedder.id(),
                texts = embeddings.len() as u64,
                "a gene signature cut no subspaces: its embedder has no measured null"
            ),
        }
        clusters.sort_by_key(|c| std::cmp::Reverse(c.indices.len()));
        let subspaces = clusters
            .into_iter()
            .map(|c| {
                let mut mean = vec![0.0f32; dim];
                for &i in &c.indices {
                    for (m, x) in mean.iter_mut().zip(&embeddings[i]) {
                        *m += x;
                    }
                }
                let k = c.indices.len() as f32;
                for m in mean.iter_mut() {
                    *m /= k;
                }
                normalize(&mut mean);
                mean
            })
            .collect();

        let mut minted = Self {
            embedder: embedder.id().to_string(),
            dim,
            centroid,
            subspaces,
            corpus,
            minted_at_ms: now_ms,
            parent: None,
            region: None,
        };
        minted.region = region_of(&minted, &embeddings);
        Ok(minted)
    }

    /// Similarity of an embedding already known to be in this signature's space.
    fn nearness(&self, query: &[f32]) -> f32 {
        self.subspaces
            .iter()
            .map(|s| cosine_similarity(query, s))
            .fold(cosine_similarity(query, &self.centroid), f32::max)
    }

    /// Similarity of a query embedding to this gene, in the named space.
    /// `None` when the spaces don't match (different embedder or dim) —
    /// honest absence; the caller falls back to its non-signature path
    /// rather than comparing apples to oranges as 0.0.
    pub fn similarity_in(&self, embedder_id: &str, query: &[f32]) -> Option<f32> {
        if embedder_id != self.embedder || query.len() != self.dim {
            return None;
        }
        Some(self.nearness(query))
    }
}

/// PURE: the region edge of `signature` over the embeddings of the corpus that minted it:
/// the [`REGION_QUANTILE`] similarity (nearest rank). `None` for an empty corpus.
fn region_of(signature: &GeneSignature, corpus: &[Vec<f32>]) -> Option<f32> {
    let mut near: Vec<f32> = corpus.iter().map(|e| signature.nearness(e)).collect();
    near.sort_by(f32::total_cmp);
    let rank = ((near.len().saturating_sub(1)) as f32 * REGION_QUANTILE).floor() as usize;
    near.get(rank).copied()
}

/// The sidecar store: gene path → signature, persisted beside the adapter
/// manifest (so a `CONTINUUM_ADAPTER_MANIFEST` override relocates both).
/// Keyed by the gene's on-disk PATH string — the same identity the manifest
/// dedups on. One writer (the L3 sentinel at adoption); readers are the
/// resolver's candidate sources.
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct SignatureStore {
    /// gene path (as recorded on its `TrainedAdapter`) → signature.
    pub by_path: BTreeMap<String, GeneSignature>,
}

/// Where the sidecar lives: next to the manifest, same override semantics.
pub fn signature_store_path() -> Result<PathBuf, String> {
    Ok(crate::genome::adapter_manifest::manifest_path()?.with_file_name("signatures.json"))
}

impl SignatureStore {
    /// Load the store at `path`. Missing file = empty store (the legitimate
    /// pre-first-adoption state); present-but-unparsable fails loud — a
    /// half-read store would silently unroute every signed gene.
    pub fn load_at(path: &std::path::Path) -> Result<Self, String> {
        match std::fs::read_to_string(path) {
            Ok(text) => serde_json::from_str(&text)
                .map_err(|e| format!("signature store {} unparsable: {e}", path.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(format!("signature store {} unreadable: {e}", path.display())),
        }
    }

    /// Stamp (insert or replace) one gene's signature and persist through the durable writer
    /// (staged, synced, renamed: a crash never leaves a torn store).
    pub fn stamp_at(
        path: &std::path::Path,
        gene_path: &str,
        signature: GeneSignature,
    ) -> Result<(), String> {
        let mut store = Self::load_at(path)?;
        store.by_path.insert(gene_path.to_string(), signature);
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| format!("create {}: {e}", dir.display()))?;
        }
        let text = serde_json::to_vec_pretty(&store).map_err(|e| format!("serialize: {e}"))?; // boundary: disk, the gene signature store's file format
        continuum_host::durable::write_replace(path, &text).map_err(|e| format!("write {}: {e}", path.display()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ai::embedding::LexicalEmbedder;

    fn corpus_ref() -> CorpusRef {
        CorpusRef {
            name: "test-corpus".into(),
            content_hash: "sha256:0000000000000000000000000000000000000000000000000000000000000000"
                .into(),
            size_bytes: 42,
            source_url: None,
        }
    }

    // what this catches: the mint contract — a signature is COMPUTED, normalized,
    // space-stamped, and refuses an empty corpus. LexicalEmbedder is deterministic,
    // so the same corpus always mints the same signature (the property that makes a
    // published signature falsifiable: anyone can re-mint and compare).
    #[tokio::test]
    async fn mint_is_deterministic_normalized_and_refuses_an_empty_corpus() {
        let embedder: Arc<dyn EmbeddingProvider> = Arc::new(LexicalEmbedder::default());
        let texts: Vec<String> = ["fold the list", "map the vector", "recursion base case"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let a = GeneSignature::mint(&texts, corpus_ref(), &embedder, 1_000)
            .await
            .expect("mint");
        let b = GeneSignature::mint(&texts, corpus_ref(), &embedder, 1_000)
            .await
            .expect("mint");
        assert_eq!(a.centroid, b.centroid, "same corpus, same signature — falsifiable");
        assert_eq!(a.embedder, embedder.id());
        assert_eq!(a.dim, embedder.dim());
        let norm: f32 = a.centroid.iter().map(|x| x * x).sum::<f32>().sqrt();
        assert!((norm - 1.0).abs() < 1e-4, "centroid is unit-length, got {norm}");

        let err = GeneSignature::mint(&[], corpus_ref(), &embedder, 1_000)
            .await
            .expect_err("empty corpus must refuse");
        assert_eq!(err, MintRefusal::EmptyCorpus);
    }

    struct TwoWide {
        inner: crate::ai::embedding::CountingEmbedder,
        refuse: Option<usize>,
    }

    #[async_trait::async_trait]
    impl EmbeddingProvider for TwoWide {
        fn id(&self) -> &str {
            self.inner.id()
        }

        fn dim(&self) -> usize {
            self.inner.dim()
        }

        async fn batch_width(&self) -> std::num::NonZeroUsize {
            std::num::NonZeroUsize::MIN.saturating_add(1)
        }

        async fn embed(&self, _: &str) -> crate::ai::embedding::Embedded {
            panic!("a mint must issue batches")
        }

        async fn embed_many(&self, texts: &[String]) -> Vec<crate::ai::embedding::Embedded> {
            let mut answers = self.inner.embed_many(texts).await;
            if Some(self.inner.batches.load(std::sync::atomic::Ordering::SeqCst)) == self.refuse {
                answers[0] = Err(crate::ai::embedding::EmbedUnavailable::Degenerate);
            }
            answers
        }
    }

    #[tokio::test]
    async fn a_mint_stops_at_the_first_refused_lease_and_never_routes_a_partial_centroid() {
        use std::sync::atomic::Ordering;
        let texts = ["a", "bb", "ccc", "dddd", "eeeee"].map(String::from);
        let provider = |refuse| {
            Arc::new(TwoWide {
                inner: crate::ai::embedding::CountingEmbedder::new("counting"),
                refuse,
            })
        };
        let refused = provider(Some(2));
        let embedder: Arc<dyn EmbeddingProvider> = refused.clone();
        let result = GeneSignature::mint(&texts, corpus_ref(), &embedder, 1_000).await;
        assert!(matches!(result, Err(MintRefusal::Unembedded { .. })));
        assert_eq!(refused.inner.batches.load(Ordering::SeqCst), 2);

        let complete = provider(None);
        let embedder: Arc<dyn EmbeddingProvider> = complete.clone();
        let split = GeneSignature::mint(&texts, corpus_ref(), &embedder, 1_000)
            .await
            .expect("tail batch");
        assert_eq!(complete.inner.batches.load(Ordering::SeqCst), 3);
        let whole: Arc<dyn EmbeddingProvider> =
            Arc::new(crate::ai::embedding::CountingEmbedder::new("counting"));
        let reference = GeneSignature::mint(&texts, corpus_ref(), &whole, 1_000)
            .await
            .expect("single batch");
        assert_eq!(split.centroid, reference.centroid);
    }

    // what this catches (card d157d382, the 5090 2026-10-10): a signature minted text by
    // text cost one embed call (and one lease) per training example, ~75 min of a
    // 113-example dispatch. A corpus that fits one lease needs only one batch.
    #[tokio::test]
    async fn a_mint_embeds_its_corpus_in_one_batch() {
        let counting = Arc::new(crate::ai::embedding::CountingEmbedder::new("counting"));
        let embedder: Arc<dyn EmbeddingProvider> = counting.clone();
        let texts: Vec<String> = ["a", "bb", "ccc"].iter().map(|s| s.to_string()).collect();
        GeneSignature::mint(&texts, corpus_ref(), &embedder, 1_000)
            .await
            .expect("mint");
        use std::sync::atomic::Ordering;
        assert_eq!(counting.batches.load(Ordering::SeqCst), 1, "one batched call for the corpus");
        assert_eq!(counting.calls.load(Ordering::SeqCst), 0, "never text by text");
    }

    // what this catches (Cormac, #6516): a subspace bar that is a cosine and a count chosen once
    // (0.55, 3) instead of the live embedder's null; and a member count that admits chance pairs
    // (n texts make n(n-1)/2 pairs). The floor is the null's mean + 3 sigma, a theme's size is
    // the family-corrected binomial at the floor's own rate, and an embedder with no measured null
    // cuts no subspaces, never a default floor.
    #[tokio::test]
    async fn subspaces_are_cut_at_the_embedders_own_null() {
        assert_eq!(ThemeBar::of(None, 1_000), None);
        let bar = ThemeBar::of(Null::measured(Some((0.28, 0.05))), 100).expect("a measured null cuts");
        assert!((bar.floor - 0.43).abs() < 1e-6, "mean + 3 sigma, got {}", bar.floor);
        // Cormac's exact binomial over each seed's neighbors, family-corrected over n seeds: chance
        // pairs grow with n^2, so a theme needs more members as the corpus grows.
        for (n, members) in [(20, 4), (50, 5), (200, 7), (1_000, 12)] {
            assert_eq!(ThemeBar::of(Null::measured(Some((0.28, 0.05))), n).map(|bar| bar.members), Some(members), "{n} texts");
        }
        // A corpus past where (1 - p)^n underflows still needs a real theme, never a pair.
        assert!(binomial_tail(999_999, 1, 0.001_349_9) > 0.999, "the tail is summed in logs");
        assert_eq!(bar.members, 5, "100 texts");

        let counting = Arc::new(crate::ai::embedding::CountingEmbedder::new("unmeasured"));
        let embedder: Arc<dyn EmbeddingProvider> = counting;
        let texts: Vec<String> = ["a", "a", "a", "a"].iter().map(|s| s.to_string()).collect();
        let sig = GeneSignature::mint(&texts, corpus_ref(), &embedder, 0).await.expect("mint");
        assert!(sig.subspaces.is_empty(), "no measured null, no subspaces");
        assert!(sig.region.is_some(), "the centroid and region still route");
    }

    // what this catches: cross-SPACE comparison silently passing. A similarity
    // between vectors from different embedders (or dims) is meaningless; returning
    // 0.0 would quietly demote every signed gene instead of falling back — the
    // honest answer is None, and same-space queries answer with a real cosine.
    #[tokio::test]
    async fn similarity_answers_in_its_own_space_and_refuses_others() {
        let embedder: Arc<dyn EmbeddingProvider> = Arc::new(LexicalEmbedder::default());
        let texts: Vec<String> = vec!["parse the tokens".into(), "lex the source".into()];
        let sig = GeneSignature::mint(&texts, corpus_ref(), &embedder, 0)
            .await
            .expect("mint");

        let near = embedder.embed("parse the tokens").await.expect("test: lexical always embeds");
        let sim = sig
            .similarity_in(embedder.id(), &near)
            .expect("same space answers");
        assert!(sim > 0.0, "a corpus member scores positive, got {sim}");

        assert!(sig.similarity_in("some-other-embedder", &near).is_none());
        assert!(sig.similarity_in(embedder.id(), &near[..near.len() - 1]).is_none());
    }

    // what this catches: the region (the selection floor, GENE-REUSE-FORK-MINT §3d) being
    // a constant in disguise. It is measured from the gene's own corpus: at least nine in
    // ten of its examples are inside it, an unrelated text is outside it, and a signature
    // minted before regions were filed still loads (region absent, never a guessed number).
    #[tokio::test]
    async fn the_region_holds_the_genes_own_examples_and_excludes_an_unrelated_need() {
        let embedder: Arc<dyn EmbeddingProvider> = Arc::new(LexicalEmbedder::default());
        let texts: Vec<String> = ["fold the list", "fold the list recursively", "map the list", "fold a tree"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let sig = GeneSignature::mint(&texts, corpus_ref(), &embedder, 0).await.expect("mint");
        let region = sig.region.expect("a minted signature files its region");
        let mut inside = 0;
        for t in &texts {
            let sim = sig.similarity_in(embedder.id(), &embedder.embed(t).await.expect("test: lexical always embeds")).expect("same space");
            inside += usize::from(sim >= region);
        }
        assert!(inside * 10 >= texts.len() * 9, "{inside} of {} examples inside", texts.len());
        let far = embedder.embed("quarterly tax spreadsheet").await.expect("test: lexical always embeds");
        assert!(sig.similarity_in(embedder.id(), &far).expect("same space") < region);

        let mut old = serde_json::to_value(&sig).expect("serialize");
        old.as_object_mut().expect("object").remove("region");
        let loaded: GeneSignature = serde_json::from_value(old).expect("pre-region signature loads");
        assert_eq!(loaded.region, None);
    }

    // what this catches: the sidecar's load/stamp contract — missing file is the
    // legitimate empty state, a stamp round-trips, and re-stamping the same path
    // REPLACES (a retrained gene's new signature must win, never duplicate).
    #[tokio::test]
    async fn the_sidecar_store_round_trips_and_restamp_replaces() {
        let embedder: Arc<dyn EmbeddingProvider> = Arc::new(LexicalEmbedder::default());
        let sig = GeneSignature::mint(&["alpha".to_string()], corpus_ref(), &embedder, 7)
            .await
            .expect("mint");
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("signatures.json");

        assert!(SignatureStore::load_at(&path).expect("missing = empty").by_path.is_empty());

        SignatureStore::stamp_at(&path, "/genes/fp.gguf", sig.clone()).expect("stamp");
        let loaded = SignatureStore::load_at(&path).expect("load");
        assert_eq!(loaded.by_path.len(), 1);
        assert_eq!(loaded.by_path["/genes/fp.gguf"].minted_at_ms, 7);

        let mut newer = sig;
        newer.minted_at_ms = 9;
        SignatureStore::stamp_at(&path, "/genes/fp.gguf", newer).expect("restamp");
        let reloaded = SignatureStore::load_at(&path).expect("reload");
        assert_eq!(reloaded.by_path.len(), 1, "replace, never duplicate");
        assert_eq!(reloaded.by_path["/genes/fp.gguf"].minted_at_ms, 9);
    }
}
