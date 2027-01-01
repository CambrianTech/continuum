//! Each text is embedded once and its vector shared by every mind, under the space it is of.

use std::sync::{Arc, OnceLock};

use async_trait::async_trait;
use continuum_kernel::system_resources::memory_pressure::{ByteSized, ShedLru};

use crate::provider::{EmbedUnavailable, Embedded, EmbeddingProvider};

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
