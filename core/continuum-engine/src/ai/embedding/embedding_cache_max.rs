use super::*;
use continuum_kernel::system_resources::memory_pressure::{ByteSized, ShedLru};

/// Why a provider gave no vector for a text. Its relevance is UNKNOWN, never zero: a consumer that
/// scores it as a cosine of 0 calls a memory irrelevant because the embedder had no room (the M5,
/// 2026-12-22: 2,205 recall embeds refused at 0 governed bytes in 110 minutes, each recall read as
/// "nothing relevant"), and one that keeps it keeps that verdict after the embedder recovers.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum EmbedUnavailable {
    /// The resource owner declined this batch. A consumer can wait on the same pool.
    #[error("embedding {pool:?} lease refused: {requested} bytes requested, {available} available")]
    Refused { pool: crate::resources::ResourceKind, requested: u64, available: u64 },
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

/// One text's embedding, or why there is none.
pub type Embedded = Result<Vec<f32>, EmbedUnavailable>;

impl From<String> for EmbedUnavailable {
    fn from(error: String) -> Self {
        Self::Failed(error)
    }
}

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

/// Content-addressed embedding cache — compute ONCE per message content, share
/// across every persona. An embedding is a property of the CONTENT, not the
/// persona (exactly like a vision description or an STT transcript): 14 personas
/// in a room reuse ONE embedding per message, never 14. Keyed by (embedding
/// space, content) so vectors from different embedders never collide — cosine
/// across spaces is arithmetic nonsense. Global + shared. Every vector is rebuildable (the embedder
/// computes it again), so RAM sizes the cache: it answers to the memory pressure monitor and sheds
/// least recently used first, never an entry count of ours (it held at most 20,000 and evicted an
/// arbitrary entry past that, until 2026-12-22).
pub struct EmbeddingCache {
    vectors: Arc<ShedLru<u64, CachedVector>>,
}

/// One cached vector; its bytes are what shedding it gives back.
pub(super) struct CachedVector(pub(super) Vec<f32>);

impl ByteSized for CachedVector {
    fn byte_size(&self) -> u64 {
        (self.0.len() * std::mem::size_of::<f32>()) as u64
    }
}

impl Default for EmbeddingCache {
    fn default() -> Self {
        Self {
            // Interactive, as the priority's own doc places embeddings: a shed vector costs a GPU
            // forward pass against the serving lane to rebuild, so caches that rebuild for free
            // (Background) yield first.
            vectors: Arc::new(ShedLru::new(
                "embedding_cache",
                continuum_kernel::system_resources::MemoryPriority::Interactive,
            )),
        }
    }
}

/// How a snapshot begins. Before it (to 2026-12-28) a file held a chat model's vectors under the embedder's name on every
/// node without the embedder, and nothing in it told them apart, so those files are not read: a text is embedded again
/// when it is next asked for.
const SNAPSHOT_FORMAT: [u8; 8] = *b"CEMBED02";

impl EmbeddingCache {
    pub fn new() -> Self {
        Self::default()
    }

    /// Answer to the memory pressure monitor: it reads this cache's bytes and asks it to shed.
    pub fn register(&self, monitor: &continuum_kernel::system_resources::MemoryPressureMonitor) {
        self.vectors.register(monitor);
    }

    /// The cached vector for `key` (marking it used), or `None`.
    pub(super) fn get(&self, key: u64) -> Option<Vec<f32>> {
        self.vectors.get(&key).map(|cached| cached.0.clone())
    }

    /// Keep a copy of `vector` under `key`; one already there wins.
    pub(super) fn insert(&self, key: u64, vector: &[f32]) {
        self.vectors.insert_if_absent(key, CachedVector(vector.to_vec()));
    }

    /// FNV-1a-64 over `provider_id \0 text` — keys the vector to its embedding
    /// SPACE as well as its content. Deterministic (replay-safe); collision
    /// probability is negligible at realistic message volumes.
    pub(super) fn key(provider_id: &str, text: &str) -> u64 {
        let mut h: u64 = 0xcbf29ce484222325;
        for b in provider_id.as_bytes() {
            h ^= *b as u64;
            h = h.wrapping_mul(0x100000001b3);
        }
        h ^= 0xff; // real separator byte so provider_id/text boundary can't alias
        h = h.wrapping_mul(0x100000001b3);
        for b in text.as_bytes() {
            h ^= *b as u64;
            h = h.wrapping_mul(0x100000001b3);
        }
        h
    }

    /// Number of vectors currently cached.
    pub fn len(&self) -> usize {
        self.vectors.len()
    }

    pub fn is_empty(&self) -> bool {
        self.vectors.is_empty()
    }

    /// Write the cache as one binary snapshot at `path` through the durable writer (staged beside
    /// it, synced, renamed: a reader sees the old snapshot or the new one, never a torn write).
    /// This is what lets a content's vector survive a core restart: each unique content embeds
    /// once, not again (and against the lane for VRAM) on every boot. Format, all little-endian:
    /// [`SNAPSHOT_FORMAT`], `[u64 count]`, then per entry `[u64 key][u32 dim][dim × f32]`.
    pub fn snapshot_to(&self, path: &std::path::Path) -> std::io::Result<usize> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let entries = self.vectors.entries();
        let width: usize = entries.iter().map(|(_, cached)| 12 + cached.0.len() * 4).sum();
        let mut bytes = Vec::with_capacity(SNAPSHOT_FORMAT.len() + 8 + width);
        bytes.extend_from_slice(&SNAPSHOT_FORMAT);
        bytes.extend_from_slice(&(entries.len() as u64).to_le_bytes());
        for (key, cached) in &entries {
            bytes.extend_from_slice(&key.to_le_bytes());
            bytes.extend_from_slice(&(cached.0.len() as u32).to_le_bytes());
            for value in &cached.0 {
                bytes.extend_from_slice(&value.to_le_bytes());
            }
        }
        continuum_host::durable::write_replace(path, &bytes)?;
        Ok(entries.len())
    }

    /// Load a snapshot written by [`snapshot_to`] (additive). A missing file is `Ok(0)`: first boot,
    /// nothing to warm from. The snapshot is written whole or not at all, so a short one is a damaged
    /// file: the entries before the damage load and the rest re-embed on use. A file of another format is not read: its
    /// vectors do not say which model made them. Returns the count loaded.
    pub fn load_from(&self, path: &std::path::Path) -> std::io::Result<usize> {
        let bytes = match std::fs::read(path) {
            Ok(b) => b,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(0),
            Err(e) => return Err(e),
        };
        let Some((count, mut rest)) = bytes.strip_prefix(&SNAPSHOT_FORMAT).and_then(|body| body.split_first_chunk::<8>()) else {
            return Ok(0);
        };
        let mut loaded = 0usize;
        for _ in 0..u64::from_le_bytes(*count) {
            let Some((key, after_key)) = rest.split_first_chunk::<8>() else { break };
            let Some((dim, after_dim)) = after_key.split_first_chunk::<4>() else { break };
            let Some((raw, after_vector)) = after_dim.split_at_checked(u32::from_le_bytes(*dim) as usize * 4) else { break };
            rest = after_vector;
            let vector = raw.chunks_exact(4).filter_map(|value| value.first_chunk::<4>()).map(|value| f32::from_le_bytes(*value)).collect();
            self.vectors.insert_if_absent(u64::from_le_bytes(*key), CachedVector(vector));
            loaded += 1;
        }
        Ok(loaded)
    }
}

/// Cadence for the embedding-cache snapshot — a background consolidator, so the
/// slower end of the ladder (concurrency guide: 30s–5min). A crash loses at most
/// this window of newly-embedded vectors, which simply re-embed on next use.
pub(super) const EMBEDDING_CACHE_FLUSH_SECS: u64 = 60;

/// Warm the process-global embedding cache from `path` NOW (boot warm-start), then
/// snapshot it every [`EMBEDDING_CACHE_FLUSH_SECS`] on its OWN tokio task — the
/// RTOS shape (own task + `tokio::time::interval`, off every hot path; the file
/// write itself is `spawn_blocking`). Best-effort throughout: a failed load or
/// flush is a warn, never fatal. Call once at boot, inside the tokio runtime.
pub fn spawn_embedding_cache_persistence(cache: Arc<EmbeddingCache>, path: std::path::PathBuf) {
    match cache.load_from(&path) {
        Ok(n) => continuum_base::probe!(
            class = "embedding.cache.loaded",
            vectors = n,
            "warmed embedding cache from durable snapshot — no re-embed for cached content"
        ),
        Err(e) => tracing::warn!(
            target = "embedding_cache",
            "embedding cache warm-load failed ({e}) — starting cold, will re-embed on demand"
        ),
    }
    tokio::spawn(async move {
        let mut ticker =
            tokio::time::interval(std::time::Duration::from_secs(EMBEDDING_CACHE_FLUSH_SECS));
        ticker.tick().await; // consume the immediate first tick
        loop {
            ticker.tick().await;
            let cache = cache.clone();
            let path = path.clone();
            let result = tokio::task::spawn_blocking(move || cache.snapshot_to(&path)).await;
            match result {
                Ok(Ok(n)) => continuum_base::probe!(
                    class = "embedding.cache.flushed",
                    vectors = n,
                    "snapshotted embedding cache to durable store"
                ),
                Ok(Err(e)) => tracing::warn!(
                    target = "embedding_cache",
                    "embedding cache flush failed ({e}) — cache stays in-memory, retries next tick"
                ),
                Err(join) => tracing::warn!(
                    target = "embedding_cache",
                    "embedding cache flush task panicked ({join}) — skipping this tick"
                ),
            }
        }
    });
}

/// Process-global content-addressed embedding cache — the one place a message's
/// vector lives, shared by every persona. Same global-singleton pattern as the
/// persona-workspace registry and the ai_provider registry.
pub fn global_embedding_cache() -> Arc<EmbeddingCache> {
    static G: OnceLock<Arc<EmbeddingCache>> = OnceLock::new();
    G.get_or_init(|| Arc::new(EmbeddingCache::new())).clone()
}

/// Wraps any [`EmbeddingProvider`] with the content-addressed cache. `embed` is a
/// cache hit on the hot path; the inner provider (lexical now; neural / grid
/// later) fires ONLY on a miss, and the result is shared with every other persona
/// that embeds the same content. This is how "compute once per element, reuse
/// across 14 personas" is enforced structurally.
pub struct CachingEmbeddingProvider {
    pub(super) inner: Arc<dyn EmbeddingProvider>,
    pub(super) cache: Arc<EmbeddingCache>,
}

impl CachingEmbeddingProvider {
    /// Wrap `inner`, sharing the process-global cache — what makes the
    /// compute-once-across-personas property hold in production.
    pub fn new(inner: Arc<dyn EmbeddingProvider>) -> Self {
        Self::with_cache(inner, global_embedding_cache())
    }

    /// Wrap `inner` against a specific cache (tests / isolated benches).
    pub fn with_cache(inner: Arc<dyn EmbeddingProvider>, cache: Arc<EmbeddingCache>) -> Self {
        Self { inner, cache }
    }
}

#[async_trait]
impl EmbeddingProvider for CachingEmbeddingProvider {
    fn id(&self) -> &str {
        self.inner.id()
    }

    fn dim(&self) -> usize {
        self.inner.dim()
    }

    fn unrelated_null(&self) -> Option<(f32, f32)> {
        // The null is a property of the embedding SPACE — the cache wrapper
        // changes nothing about the geometry, so it delegates.
        self.inner.unrelated_null()
    }
    fn is_semantic(&self) -> bool {
        self.inner.is_semantic()
    }

    /// Its backend's: a cache hit costs no lease, so this bounds the misses.
    async fn batch_width(&self) -> std::num::NonZeroUsize {
        self.inner.batch_width().await
    }
    async fn embed(&self, text: &str) -> Embedded {
        let key = EmbeddingCache::key(self.inner.id(), text);
        if let Some(v) = self.cache.get(key) {
            return Ok(v); // hot path: a map hit, the async cost is paid once
        }
        let v = self.inner.embed(text).await;
        self.remember(key, &v);
        v
    }

    async fn embed_many(&self, texts: &[String]) -> Vec<Embedded> {
        let keys: Vec<_> = texts.iter().map(|t| EmbeddingCache::key(self.inner.id(), t)).collect();
        let mut out: Vec<Option<Embedded>> = keys.iter().map(|k| self.cache.get(*k).map(Ok)).collect();
        let misses: Vec<usize> = (0..texts.len()).filter(|&i| out[i].is_none()).collect();
        if !misses.is_empty() {
            let batch: Vec<String> = misses.iter().map(|&i| texts[i].clone()).collect();
            let computed = self.inner.embed_many(&batch).await;
            let (asked, got) = (misses.len(), computed.len());
            for (&i, v) in misses.iter().zip(computed) {
                self.remember(keys[i], &v);
                out[i] = Some(v);
            }
            // a backend that answered fewer texts than it was asked leaves the rest unknown, never empty
            for slot in out.iter_mut().filter(|slot| slot.is_none()) {
                *slot = Some(Err(EmbedUnavailable::Miscounted { asked, got }));
            }
        }
        out.into_iter().flatten().collect()
    }
}

impl CachingEmbeddingProvider {
    /// Store one computed vector under its content key: the ONE insert, shared by `embed`
    /// and `embed_many`, so the failure rule lives once.
    pub(super) fn remember(&self, key: u64, v: &Embedded) {
        // NEVER cache a failed embed: a transient refusal kept here would become a permanent verdict
        // for this content across every persona, never re-attempted. The next miss retries it.
        let Ok(v) = v else {
            return;
        };
        self.cache.insert(key, v);
    }
}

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

// ─── Live recall embedder resolution ───────────────────────────────────────────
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
pub(super) fn probe_indicates_usable(probe: &[f32]) -> bool {
    !probe.is_empty() && probe.iter().any(|x| *x != 0.0) && probe.iter().all(|x| x.is_finite())
}

/// The registry's row of the embedding model this process loads itself.
fn embed_row() -> Option<&'static crate::model_registry::Model> {
    crate::model_registry::try_global()?
        .models_for_provider(crate::inference::llamacpp_adapter::LLAMACPP_PROVIDER_ID)
        .find(|model| model.capabilities.contains(&crate::model_registry::Capability::Embedding))
}

/// The repository the embedding model is fetched from, when this node has a row for it and no file. Read from the disk
/// each time, so a file that has arrived since boot counts.
pub fn embedder_to_fetch() -> Option<&'static str> {
    let row = embed_row()?;
    if crate::model_registry::artifacts::resolve_gguf_for_model(row).is_some() {
        return None;
    }
    row.gguf_hint.as_deref()
}

/// The embedding model from its own file, whatever model serves chat. `None` before the registry is up and while the file
/// is not here: [`shared_in_process_embedder`] asks again.
pub(super) fn local_embed_adapter() -> Option<(Arc<dyn AIProviderAdapter>, String)> {
    let row = embed_row()?;
    let path = crate::model_registry::artifacts::resolve_gguf_for_model(row)?;
    let adapter = crate::inference::llamacpp_adapter::LlamaCppAdapter::with_model_id(path, row.id.clone());
    Some((Arc::new(adapter), row.id.clone()))
}
