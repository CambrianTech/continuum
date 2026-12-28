//! Hippocampus — Rust-native memory subsystem for AI personas.
//!
//! Rust is a pure compute engine. Data comes from the TS ORM via IPC.
//! No SQL, no filesystem access — all operations run on in-memory MemoryCorpus.
//!
//! Architecture:
//! ```text
//! PersonaMemoryManager (DashMap<persona_id, Arc<RwLock<MemoryCorpus>>>)
//!   ├── embedding_provider: Arc<dyn EmbeddingProvider>  (shared, loaded once)
//!   ├── recall_engine: MultiLayerRecall                 (6 pluggable layers)
//!   └── per-persona cached MemoryCorpus                 (loaded from TS ORM via IPC)
//! ```
//!
//! Data flow: TS ORM queries data → sends to Rust via memory/load-corpus IPC
//! → Rust caches MemoryCorpus per persona → recall layers operate on corpus.
//!
//! Extension points (trait-based, pluggable):
//! - EmbeddingProvider: swap embedding models (fastembed, BGE, fine-tuned)
//! - RecallLayer: add new retrieval strategies (neural, graph, attention-based)
//! - Each layer is an independent "PhD paper" — develop/test/replace independently

pub mod cache;
pub mod consciousness;
pub mod corpus;
pub mod corpus_reporter;
pub mod embedding;
pub mod recall;
pub mod timeline;
pub mod types;

pub use cache::MemoryCache;
pub use consciousness::build_consciousness_context;
pub use corpus::MemoryCorpus;
pub use embedding::{DeterministicEmbeddingProvider, EmbeddingProvider};
pub use recall::{MultiLayerRecall, RecallLayer, RecallQuery, ScoredMemory};
pub use types::*;

use dashmap::DashMap;
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

// ─── Error ────────────────────────────────────────────────────────────────────

/// Memory subsystem error — no SQL, just logic errors.
#[derive(Debug)]
pub struct MemoryError(pub String);

impl std::fmt::Display for MemoryError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl std::error::Error for MemoryError {}

// ─── PersonaMemoryManager ─────────────────────────────────────────────────────

/// What the consciousness cache is keyed BY: a persona and a room, as two fields.
///
/// This was `format!("{persona}:{room}")`, and the packing hid a live defect for as
/// long as it shipped. Every invalidation site called
/// `invalidate(persona_id.as_str())` — half a key — so the exact-match `remove`
/// never hit `"<persona>:<room>"` and the cache was never invalidated at all, only
/// TTL-expired. A persona could store a memory and keep reading a consciousness
/// context that omitted it for the rest of the 30 s window, three times over
/// (corpus load, memory store, timeline store), with nothing failing anywhere.
///
/// As a struct that call site cannot be written: invalidating one persona's rooms
/// has to say so via [`MemoryCache::invalidate_where`], and a lookup has to supply
/// both halves. Never pack two things into a string.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct ConsciousnessKey {
    persona: crate::identity::PersonaRef,
    room: String,
}

/// Top-level manager for all persona memory operations.
///
/// - Holds per-persona MemoryCorpus in a DashMap (zero cross-persona contention)
/// - Shared embedding provider loaded once at startup (~100ms)
/// - 6-layer multi-recall runs in parallel via Rayon on in-memory data
/// - Consciousness context cached per-persona with 30s TTL
///
/// Thread safety: All 14 personas operate on independent DashMap entries.
/// RwLock per corpus: multiple concurrent readers, exclusive writer.
/// In-place mutation on append — zero full-corpus cloning.
pub struct PersonaMemoryManager {
    /// Each mind's corpus with its byte account, published together by one insert.
    corpora: DashMap<String, CorpusEntry>,
    corpus_access_times: DashMap<String, Instant>,
    embedding: Arc<dyn EmbeddingProvider>,
    recall_engine: MultiLayerRecall,
    consciousness_cache: MemoryCache<ConsciousnessKey, ConsciousnessContextResponse>,
}

/// A mind's corpus and its byte account, one map entry: a load publishes both with one insert, so
/// the account the monitor reads is always the live corpus's (two maps let two concurrent loads of
/// one mind leave the monitor reading one corpus's account while the other was live).
#[derive(Clone)]
struct CorpusEntry {
    corpus: Arc<RwLock<MemoryCorpus>>,
    account: Arc<corpus::CorpusAccount>,
}

impl PersonaMemoryManager {
    pub fn new(embedding: Arc<dyn EmbeddingProvider>) -> Self {
        Self {
            corpora: DashMap::new(),
            corpus_access_times: DashMap::new(),
            embedding,
            recall_engine: MultiLayerRecall::new(),
            consciousness_cache: MemoryCache::new(Duration::from_secs(30)),
        }
    }

    /// The ONE process-wide embedding space, shared with every surface that scores
    /// text (`embedding/similar`, `embedding/groups`): a query and the stored
    /// vectors must live in the same space, so no second embedder is ever built.
    pub fn embedding_provider(&self) -> Arc<dyn EmbeddingProvider> {
        self.embedding.clone()
    }

    // ─── Corpus Lifecycle ─────────────────────────────────────────────────────

    /// Load a persona's memory corpus (called from TS ORM via IPC).
    /// Replaces any previously cached corpus for this persona.
    pub fn load_corpus(
        &self,
        persona_id: &crate::identity::PersonaRef,
        corpus_memories: Vec<CorpusMemory>,
        corpus_events: Vec<CorpusTimelineEvent>,
    ) -> LoadCorpusResponse {
        let start = Instant::now();

        let embedded_memory_count = corpus_memories
            .iter()
            .filter(|cm| cm.embedding.is_some())
            .count();
        let embedded_event_count = corpus_events
            .iter()
            .filter(|ce| ce.embedding.is_some())
            .count();
        let memory_count = corpus_memories.len();
        let timeline_event_count = corpus_events.len();

        let corpus = MemoryCorpus::from_corpus_data(corpus_memories, corpus_events);
        let entry = CorpusEntry { account: corpus.account(), corpus: Arc::new(RwLock::new(corpus)) };
        self.corpora.insert(persona_id.to_string(), entry);
        self.corpus_access_times
            .insert(persona_id.to_string(), Instant::now());

        // Invalidate consciousness cache (new data affects context)
        self.consciousness_cache
            .invalidate_where(|k| &k.persona == persona_id);

        let load_time_ms = start.elapsed().as_secs_f64() * 1000.0;

        LoadCorpusResponse {
            memory_count,
            embedded_memory_count,
            timeline_event_count,
            embedded_event_count,
            load_time_ms,
        }
    }

    /// Whether a corpus is already cached for this persona — the hydrate-on-miss
    /// gate the `memory/*` commands check before loading from the durable store.
    pub fn has_corpus(&self, persona_id: &crate::identity::PersonaRef) -> bool {
        self.corpora.contains_key(persona_id.as_str())
    }

    /// Get a persona's cached corpus (Arc<RwLock>). Caller acquires read/write lock as needed.
    fn get_corpus(
        &self,
        persona_id: &crate::identity::PersonaRef,
    ) -> Result<Arc<RwLock<MemoryCorpus>>, MemoryError> {
        self.corpus_access_times
            .insert(persona_id.to_string(), Instant::now());
        self.corpora
            .get(persona_id.as_str())
            .map(|entry| Arc::clone(&entry.corpus))
            .ok_or_else(|| {
                MemoryError(format!(
                    "No memory corpus for persona {persona_id}. Call memory/load-corpus first."
                ))
            })
    }

    // ─── Recall Operations ────────────────────────────────────────────────────

    /// 6-layer parallel multi-recall — the improved recall algorithm.
    /// Operates on in-memory MemoryCorpus data. Zero SQL.
    ///
    /// Async because the query embedding is produced through the adapter-routed
    /// [`EmbeddingProvider`] (llama-server `/v1/embeddings`, task #40) BEFORE the
    /// synchronous Rayon recall layers run. The layers themselves never embed —
    /// they consume the pre-computed `query.query_embedding`, so the only async
    /// hop is this one round-trip (cached content-addressed; one embed per unique
    /// query). An empty vector means "no signal" (embedder down / no model) and
    /// the semantic/cross-context layers degrade to no-op, never panic.
    pub async fn multi_layer_recall(
        &self,
        persona_id: &crate::identity::PersonaRef,
        req: &MultiLayerRecallRequest,
    ) -> Result<MemoryRecallResponse, MemoryError> {
        let corpus_lock = self.get_corpus(persona_id)?;

        // Pre-compute query embedding (adapter round-trip) OUTSIDE the read lock
        // and OUTSIDE the sync Rayon recall — never hold a lock across await.
        let query_embedding = match req.query_text.as_ref() {
            // No vector for the query (the embedder's failure is said by its provider): the semantic
            // layer has no query to score against, never a query of zeros.
            Some(text) => self.embedding.embed(text).await.ok(),
            None => None,
        };

        let had_query_embedding = query_embedding.is_some();

        // Candidate-vector backfill (only when the query itself embedded — a real
        // signal to rank by). The semantic layer scores the query against STORED
        // memory vectors, but agent-authored memories are written WITHOUT one (the
        // embedding is computed here, not at write) and a cold hydrate carries
        // none — so `memories_with_embeddings()` is empty and SemanticRecallLayer
        // no-ops, leaving recall in importance/recency order that IGNORES the query.
        // That is the exact "same off-topic memories for every query" bug the
        // agent-memory bridge hit (2026-07). Embed the missing vectors NOW — async,
        // content-addressed-cached, OUTSIDE the sync recall and outside any lock —
        // so the semantic layer has vectors to rank against. First recall per
        // persona pays it; the cache makes repeats free.
        if had_query_embedding {
            let embedded = self.ensure_memory_embeddings(&corpus_lock).await;
            if embedded > 0 {
                crate::log_info!(
                    "module",
                    "memory_recall",
                    "backfilled {embedded} candidate memory embeddings for {persona_id} (embedder={}) — semantic layer can now rank",
                    self.embedding.id()
                );
            }
        }

        // Phase 1: recall with read lock (pure sync compute on in-memory corpus)
        let (response, memories_with_vectors) = {
            let corpus = corpus_lock.read().map_err(|e| {
                MemoryError(format!("Failed to acquire read lock for {persona_id}: {e}"))
            })?;

            let query = RecallQuery {
                query_text: req.query_text.clone(),
                query_embedding,
                room_id: req.room_id.clone(),
                max_results_per_layer: (req.max_results / 2).max(5),
            };

            let resp = self
                .recall_engine
                .recall_parallel(&corpus, &query, req.max_results);
            let vec_count = corpus.memories_with_embeddings().len();
            (resp, vec_count)
        }; // read lock dropped here

        // Never silent ([[reliability-is-it-works-not-that-it-reports-failure-well]]): if a
        // query was given but the semantic layer could not contribute — the query embedding
        // was absent/from a lexical provider, or no memory carries a vector — then recall
        // degraded to NON-semantic order (the layers ignore query text). Say so LOUD so it
        // cannot hide as "working recall" (2026-07-26: this is the exact trap the agent-memory
        // bridge hit — off-topic results looked like working recall).
        if req.query_text.is_some() && (!had_query_embedding || memories_with_vectors == 0) {
            crate::log_info!(
                "module",
                "memory_recall",
                "⚠ SEMANTIC RECALL DEGRADED → non-semantic for {persona_id}: embedder={}, memories_with_vectors={memories_with_vectors}, query_embedded={had_query_embedding}. Results are NOT relevance-ranked — wire a neural embedder + populate memory vectors.",
                self.embedding.id()
            );
        }

        // Phase 2: mark accessed with write lock (testing effect — retrieval strengthens memory)
        if !response.memories.is_empty() {
            if let Ok(mut corpus) = corpus_lock.write() {
                let ids: Vec<String> = response.memories.iter().map(|m| m.id.clone()).collect();
                corpus.mark_accessed(&ids);
            }
            // If write lock fails, skip — access tracking is best-effort
        }

        Ok(response)
    }

    /// Ensure candidate memories carry an embedding so [`recall::SemanticRecallLayer`]
    /// can rank them. Snapshots `(id, content)` for every memory MISSING a vector
    /// (read lock), embeds each via the manager's embedder (async, content-addressed
    /// cache — OUTSIDE any lock, never held across the await), then writes the vectors
    /// back (write lock). Returns the number newly embedded.
    ///
    /// In-memory only: the durable store round-trips `CorpusMemory.embedding`, but
    /// agent memories are currently written with `None`, so this is the on-demand
    /// backfill that gives the semantic layer something to score until embed-on-write
    /// lands. A no-op once every memory has a vector (a cheap read-lock scan), so it
    /// is safe to call on every recall. Content is immutable, so a computed vector
    /// never goes stale.
    async fn ensure_memory_embeddings(&self, corpus_lock: &Arc<RwLock<MemoryCorpus>>) -> usize {
        // 1. Snapshot up to one embedder batch of the memories that lack a vector (read lock,
        //    dropped before await): a recall stays responsive, and a cold corpus is embedded a
        //    batch per recall. Content is immutable, so partial progress never goes stale.
        let width = self.embedding.batch_width().await.get();
        let (ids, contents, next): (Vec<String>, Vec<String>, usize) = {
            let corpus = match corpus_lock.read() {
                Ok(c) => c,
                Err(_) => return 0,
            };
            // From where the last batch stopped, wrapping: every memory gets its turn.
            let start = corpus.backfill_next.min(corpus.memories.len());
            let asked: Vec<(usize, &MemoryRecord)> = (start..corpus.memories.len())
                .chain(0..start)
                .map(|at| (at, &corpus.memories[at]))
                .filter(|(_, m)| !corpus.memory_embeddings.contains_key(&m.id))
                .take(width)
                .collect();
            let Some(&(last, _)) = asked.last() else { return 0 };
            let (ids, contents) = asked.into_iter().map(|(_, m)| (m.id.clone(), m.content.clone())).unzip();
            (ids, contents, last + 1)
        };

        // 2. Embed them in ONE batched call, no lock held: one lease (64 single embeds per recall,
        //    one lease apiece, until 2026-12-22, when the M5's embedder was refused 2,205 leases in
        //    110 minutes). A memory
        //    the embedder gives no vector for is skipped, so a later recall asks again rather than
        //    keeping zeros; the provider said why where it failed.
        let embedded: Vec<(String, Vec<f32>)> = ids
            .into_iter()
            .zip(self.embedding.embed_many(&contents).await)
            .filter_map(|(id, embedded)| embedded.ok().map(|vector| (id, vector)))
            .collect();

        // 3. The next batch starts after the last memory asked, embedded or refused (a memory the
        //    embedder keeps refusing never holds the others back); then write the vectors back.
        let n = embedded.len();
        if let Ok(mut corpus) = corpus_lock.write() {
            corpus.backfill_next = next;
            for (id, v) in embedded {
                corpus.insert_memory_vector(id, v);
            }
        }
        n
    }

    // ─── Consciousness Context ────────────────────────────────────────────────

    /// Build consciousness context (temporal + cross-context + intentions).
    /// Cached per-persona with 30s TTL.
    pub fn consciousness_context(
        &self,
        persona_id: &crate::identity::PersonaRef,
        req: &ConsciousnessContextRequest,
    ) -> Result<ConsciousnessContextResponse, MemoryError> {
        // Check cache
        let cache_key = ConsciousnessKey {
            persona: persona_id.clone(),
            room: req.room_id.clone(),
        };
        if let Some(cached) = self.consciousness_cache.get(&cache_key) {
            return Ok(cached);
        }

        let corpus_lock = self.get_corpus(persona_id)?;
        let corpus = corpus_lock.read().map_err(|e| {
            MemoryError(format!("Failed to acquire read lock for {persona_id}: {e}"))
        })?;
        let response = build_consciousness_context(&corpus, req);

        // Cache the result
        self.consciousness_cache.set(cache_key, response.clone());

        Ok(response)
    }

    // ─── Incremental Append (In-Place Mutation) ─────────────────────────────

    /// Append a single memory to the persona's cached corpus.
    /// In-place mutation via write lock — O(1) amortized, zero cloning.
    pub fn append_memory(
        &self,
        persona_id: &crate::identity::PersonaRef,
        memory: CorpusMemory,
    ) -> Result<(), MemoryError> {
        let corpus_lock = self.get_corpus(persona_id)?;
        let mut corpus = corpus_lock.write().map_err(|e| {
            MemoryError(format!(
                "Failed to acquire write lock for {persona_id}: {e}"
            ))
        })?;
        // RAM sizes the corpus, never an entry cap (corpus_reporter): no trim here.
        corpus.append_memory_mut(memory);
        drop(corpus); // Release write lock before invalidating cache
        self.consciousness_cache
            .invalidate_where(|k| &k.persona == persona_id);
        Ok(())
    }

    /// Append a single timeline event to the persona's cached corpus.
    /// In-place mutation via write lock — O(1) amortized, zero cloning.
    pub fn append_event(
        &self,
        persona_id: &crate::identity::PersonaRef,
        event: CorpusTimelineEvent,
    ) -> Result<(), MemoryError> {
        let corpus_lock = self.get_corpus(persona_id)?;
        let mut corpus = corpus_lock.write().map_err(|e| {
            MemoryError(format!(
                "Failed to acquire write lock for {persona_id}: {e}"
            ))
        })?;
        corpus.append_event_mut(event);
        drop(corpus); // Release write lock before invalidating cache
        self.consciousness_cache
            .invalidate_where(|k| &k.persona == persona_id);
        Ok(())
    }

    // ─── Maintenance ──────────────────────────────────────────────────────────

    /// What every mind's recall corpus holds now, and how much of it a shed could release: a sum of
    /// their accounts, kept by each corpus's own mutations, so no corpus is locked or scanned.
    pub(crate) fn corpus_bytes(&self) -> CorpusBytes {
        self.corpora.iter().fold(CorpusBytes { held: 0, releasable: 0 }, |sum, entry| {
            let bytes = entry.account.read();
            CorpusBytes { held: sum.held + bytes.held, releasable: sum.releasable + bytes.releasable }
        })
    }

    /// Give back at least `over` bytes: the memory vectors of the least recently touched corpora
    /// first, skipping a corpus a recall is reading. Every corpus, memory and event stays where it
    /// is (nothing is evicted, so nothing races a hydrate or a caller holding it); a released vector
    /// is rebuilt from its immutable text on a later recall. Returns the corpora shed and the bytes
    /// released.
    pub(crate) fn shed_corpora(&self, over: u64) -> Shed {
        let mut coldest: Vec<(Option<Instant>, Arc<RwLock<MemoryCorpus>>)> = self
            .corpora
            .iter()
            .map(|entry| (self.corpus_access_times.get(entry.key()).map(|at| *at), Arc::clone(&entry.corpus)))
            .collect();
        // never touched since loaded (None) sorts first: coldest
        coldest.sort_unstable_by_key(|(touched, _)| *touched);
        let mut shed = Shed { corpora: 0, bytes: 0 };
        for (_, corpus) in coldest {
            if shed.bytes >= over {
                break;
            }
            // Never wait on a corpus a recall is reading: the monitor moves on to the next one.
            let released = match corpus.try_write() {
                Ok(mut corpus) => corpus.shed_vectors(),
                Err(std::sync::TryLockError::Poisoned(poisoned)) => poisoned.into_inner().shed_vectors(),
                Err(std::sync::TryLockError::WouldBlock) => 0,
            };
            if released > 0 {
                shed.corpora += 1;
                shed.bytes += released as u64;
            }
        }
        shed
    }

    /// Get memory usage stats for debugging.
    pub fn memory_stats(&self) -> Vec<(String, usize, usize, usize)> {
        self.corpora
            .iter()
            .map(|entry| {
                let persona_id = entry.key().clone();
                if let Ok(corpus) = entry.corpus.read() {
                    (
                        persona_id,
                        corpus.memories.len(),
                        corpus.timeline_events.len(),
                        corpus.approx_size_bytes(),
                    )
                } else {
                    (persona_id, 0, 0, 0)
                }
            })
            .collect()
    }
}

/// What the corpora hold, and the part a shed can release.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct CorpusBytes {
    pub(crate) held: u64,
    pub(crate) releasable: u64,
}

/// What a corpus shed gave back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Shed {
    pub(crate) corpora: usize,
    pub(crate) bytes: u64,
}

// ─── Tests ────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    use async_trait::async_trait;

    /// Stub embedding provider for tests (avoids a real model / network).
    /// Implements the canonical async [`EmbeddingProvider`].
    struct StubEmbeddingProvider;

    #[async_trait]
    impl EmbeddingProvider for StubEmbeddingProvider {
        fn id(&self) -> &str {
            "stub"
        }
        fn dim(&self) -> usize {
            384
        }
        async fn batch_width(&self) -> std::num::NonZeroUsize {
            std::num::NonZeroUsize::MAX // a stand-in holds no lease: the whole set is one batch
        }
        async fn embed(&self, _text: &str) -> crate::ai::embedding::Embedded {
            Ok(vec![0.1; 384])
        }
    }

    fn test_manager() -> PersonaMemoryManager {
        PersonaMemoryManager::new(Arc::new(StubEmbeddingProvider))
    }

    fn make_corpus_memory(id: &str, content: &str, importance: f64) -> CorpusMemory {
        CorpusMemory {
            record: MemoryRecord {
                id: id.into(),
                persona_id: "test".into(),
                memory_type: "observation".into(),
                content: content.into(),
                context: serde_json::json!({}),
                timestamp: chrono::Utc::now().to_rfc3339(),
                importance,
                access_count: 0,
                tags: vec![],
                related_to: vec![],
                source: Some("test".into()),
                last_accessed_at: None,
                layer: None,
                relevance_score: None,
                origin_node: None,
                origin_seq: None,
            },
            embedding: Some(vec![0.1; 384]),
        }
    }

    fn make_corpus_event(id: &str, context_id: &str, context_name: &str) -> CorpusTimelineEvent {
        CorpusTimelineEvent {
            event: TimelineEvent {
                id: id.into(),
                persona_id: "test".into(),
                timestamp: chrono::Utc::now().to_rfc3339(),
                context_type: "room".into(),
                context_id: context_id.into(),
                context_name: context_name.into(),
                event_type: "message".into(),
                actor_id: "user1".into(),
                actor_name: "User".into(),
                content: "test content".into(),
                importance: 0.6,
                topics: vec![],
            },
            embedding: None,
        }
    }

    #[test]
    fn test_load_corpus() {
        let manager = test_manager();

        let memories = vec![
            make_corpus_memory("m1", "Purple elephants dance", 0.9),
            make_corpus_memory("m2", "Blue sky observation", 0.5),
        ];
        let events = vec![make_corpus_event("e1", "room-1", "General")];

        let resp = manager.load_corpus(&"p1".into(), memories, events);
        assert_eq!(resp.memory_count, 2);
        assert_eq!(resp.embedded_memory_count, 2);
        assert_eq!(resp.timeline_event_count, 1);
        assert_eq!(resp.embedded_event_count, 0);
        assert!(resp.load_time_ms >= 0.0);
    }

    // what this catches: memories written WITHOUT a vector (the agent-memory
    // bridge's `remember` path sets embedding: None) get embedded on demand so
    // SemanticRecallLayer has something to rank against, instead of no-op'ing into
    // non-semantic importance/recency order — the exact "same off-topic memories
    // for every query" bug the bridge hit (2026-07). Idempotent once populated.
    #[tokio::test]
    async fn ensure_memory_embeddings_backfills_missing_vectors() {
        let manager = test_manager();
        let mut m_none1 = make_corpus_memory("m1", "alpha lesson", 0.5);
        m_none1.embedding = None;
        let mut m_none2 = make_corpus_memory("m2", "beta lesson", 0.5);
        m_none2.embedding = None;
        let m_has = make_corpus_memory("m3", "gamma lesson", 0.5); // already Some(vec)
        manager.load_corpus(&"p1".into(), vec![m_none1, m_none2, m_has], vec![]);

        let corpus_lock = manager.get_corpus(&"p1".into()).unwrap();
        // Precondition: only the pre-embedded memory carries a vector.
        assert_eq!(
            corpus_lock.read().unwrap().memories_with_embeddings().len(),
            1
        );

        // Backfill embeds the two missing (StubEmbeddingProvider yields a real vec).
        let n = manager.ensure_memory_embeddings(&corpus_lock).await;
        assert_eq!(n, 2, "both unembedded memories are backfilled");
        assert_eq!(
            corpus_lock.read().unwrap().memories_with_embeddings().len(),
            3,
            "every memory now carries a vector the semantic layer can rank"
        );

        // Idempotent: a second pass finds nothing missing (cheap read-lock scan).
        let n2 = manager.ensure_memory_embeddings(&corpus_lock).await;
        assert_eq!(n2, 0, "no re-embedding once every memory has a vector");
    }

    // A stand-in for a DOWN embedder: every embed is refused. Counts the batched calls and the
    // texts they carried, so the test can prove a recall asks once for the whole missing set.
    struct DownEmbeddingProvider {
        batches: Arc<std::sync::atomic::AtomicUsize>,
        texts: Arc<std::sync::atomic::AtomicUsize>,
        width: std::num::NonZeroUsize,
    }
    #[async_trait]
    impl EmbeddingProvider for DownEmbeddingProvider {
        fn id(&self) -> &str {
            "down"
        }
        fn dim(&self) -> usize {
            384
        }
        async fn batch_width(&self) -> std::num::NonZeroUsize {
            self.width
        }
        async fn embed(&self, _text: &str) -> crate::ai::embedding::Embedded {
            Err(crate::ai::embedding::EmbedUnavailable::Failed("down".into()))
        }
        async fn embed_many(&self, texts: &[String]) -> Vec<crate::ai::embedding::Embedded> {
            self.batches.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            self.texts.fetch_add(texts.len(), std::sync::atomic::Ordering::SeqCst);
            texts.iter().map(|_| Err(crate::ai::embedding::EmbedUnavailable::Failed("down".into()))).collect()
        }
    }

    // what this catches: a recall asks its embedder ONCE, for at most one batch of the memories
    // missing a vector (one lease), never one lease per memory: 64 single embeds per recall starved
    // the M5's embedder (2,205 refused leases in 110 min, 2026-12-22), and never the whole cold
    // corpus, which would hold the recall for every batch. A refused batch stores nothing, so the
    // memories stay unembedded and the next recall asks again.
    #[tokio::test]
    async fn a_recall_asks_its_embedder_once_and_keeps_nothing_refused() {
        let batches = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let texts = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let manager = PersonaMemoryManager::new(Arc::new(DownEmbeddingProvider {
            batches: Arc::clone(&batches),
            texts: Arc::clone(&texts),
            width: std::num::NonZeroUsize::MIN.saturating_add(7), // 8
        }));
        let mems: Vec<_> = (0..20)
            .map(|i| {
                let mut m = make_corpus_memory(&format!("m{i}"), "content", 0.5);
                m.embedding = None;
                m
            })
            .collect();
        manager.load_corpus(&"p1".into(), mems, vec![]);
        let corpus_lock = manager.get_corpus(&"p1".into()).expect("test: the corpus was loaded");

        assert_eq!(manager.ensure_memory_embeddings(&corpus_lock).await, 0);
        assert_eq!(batches.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert_eq!(texts.load(std::sync::atomic::Ordering::SeqCst), 8, "one batch of the 20 missing");
        let corpus = corpus_lock.read().expect("test: no writer panicked");
        assert!(corpus.memory_embeddings.is_empty(), "a refused vector is never stored");
    }

    #[tokio::test]
    async fn test_multi_layer_recall() {
        let manager = test_manager();

        let memories = vec![
            make_corpus_memory("m1", "Memory number 0", 0.9),
            make_corpus_memory("m2", "Memory number 1", 0.7),
            make_corpus_memory("m3", "Memory number 2", 0.5),
        ];

        manager.load_corpus(&"p1".into(), memories, vec![]);

        let req = MultiLayerRecallRequest {
            query_text: Some("memory test".into()),
            room_id: "room-1".into(),
            max_results: 10,
            layers: None,
        };

        let resp = manager
            .multi_layer_recall(&"p1".into(), &req)
            .await
            .unwrap();
        assert!(!resp.memories.is_empty());
        assert!(resp.recall_time_ms > 0.0);
        assert!(!resp.layer_timings.is_empty());
    }

    #[test]
    fn test_consciousness_context_caching() {
        let manager = test_manager();

        let events = vec![
            make_corpus_event("e1", "room-1", "General"),
            make_corpus_event("e2", "room-2", "Academy"),
        ];

        manager.load_corpus(&"p1".into(), vec![], events);

        let req = ConsciousnessContextRequest {
            room_id: "room-1".into(),
            current_message: None,
            skip_semantic_search: false,
        };

        // First call: cache miss
        let resp1 = manager.consciousness_context(&"p1".into(), &req).unwrap();

        // Second call: cache hit
        let resp2 = manager.consciousness_context(&"p1".into(), &req).unwrap();
        assert_eq!(
            resp2.cross_context_event_count,
            resp1.cross_context_event_count
        );
    }

    #[tokio::test]
    async fn test_corpus_not_loaded() {
        let manager = test_manager();
        let req = MultiLayerRecallRequest {
            query_text: None,
            room_id: "room-1".into(),
            max_results: 10,
            layers: None,
        };
        let result = manager
            .multi_layer_recall(&"nonexistent".into(), &req)
            .await;
        assert!(result.is_err());
    }

    #[tokio::test]
    async fn test_load_corpus_replaces_previous() {
        let manager = test_manager();

        // Load initial corpus with 1 memory
        manager.load_corpus(
            &"p1".into(),
            vec![make_corpus_memory("m1", "first", 0.9)],
            vec![],
        );

        // Load new corpus with 3 memories
        let resp = manager.load_corpus(
            &"p1".into(),
            vec![
                make_corpus_memory("m2", "second", 0.8),
                make_corpus_memory("m3", "third", 0.7),
                make_corpus_memory("m4", "fourth", 0.6),
            ],
            vec![],
        );

        assert_eq!(resp.memory_count, 3);

        // Recall should find new memories, not old ones
        let req = MultiLayerRecallRequest {
            query_text: None,
            room_id: "room-1".into(),
            max_results: 10,
            layers: None,
        };
        let recall_resp = manager
            .multi_layer_recall(&"p1".into(), &req)
            .await
            .unwrap();
        assert!(recall_resp.memories.iter().all(|m| m.id != "m1"));
    }

    #[tokio::test]
    async fn test_append_memory() {
        let manager = test_manager();

        // Load initial corpus
        manager.load_corpus(
            &"p1".into(),
            vec![make_corpus_memory("m1", "Initial memory", 0.9)],
            vec![],
        );

        // Append a new memory
        let new_memory = make_corpus_memory("m2", "Appended memory", 0.7);
        manager.append_memory(&"p1".into(), new_memory).unwrap();

        // Verify both memories exist in recall
        let req = MultiLayerRecallRequest {
            query_text: None,
            room_id: "room-1".into(),
            max_results: 10,
            layers: None,
        };
        let resp = manager
            .multi_layer_recall(&"p1".into(), &req)
            .await
            .unwrap();
        let ids: Vec<&str> = resp.memories.iter().map(|m| m.id.as_str()).collect();
        assert!(ids.contains(&"m1"), "Original memory should still exist");
        assert!(ids.contains(&"m2"), "Appended memory should exist");
    }

    #[test]
    fn test_append_event() {
        let manager = test_manager();

        // Load initial corpus with one event
        manager.load_corpus(
            &"p1".into(),
            vec![],
            vec![make_corpus_event("e1", "room-1", "General")],
        );

        // Append a new event
        let new_event = make_corpus_event("e2", "room-2", "Academy");
        manager.append_event(&"p1".into(), new_event).unwrap();

        // Verify consciousness context sees both events
        let req = crate::memory::ConsciousnessContextRequest {
            room_id: "room-1".into(),
            current_message: None,
            skip_semantic_search: false,
        };
        let resp = manager.consciousness_context(&"p1".into(), &req).unwrap();
        // room-2 event should appear as cross-context (not in room-1)
        assert!(resp.cross_context_event_count >= 1);
    }

    #[test]
    fn test_append_to_nonexistent_corpus_fails() {
        let manager = test_manager();

        let memory = make_corpus_memory("m1", "orphan", 0.5);
        let result = manager.append_memory(&"nonexistent".into(), memory);
        assert!(result.is_err(), "Append to nonexistent corpus should fail");
    }

    #[tokio::test]
    async fn test_append_preserves_embeddings() {
        let manager = test_manager();

        // Load initial corpus with embedded memory
        manager.load_corpus(
            &"p1".into(),
            vec![
                make_corpus_memory("m1", "with embedding", 0.9), // has Some(vec![0.1; 384])
            ],
            vec![],
        );

        // Append another embedded memory
        manager
            .append_memory(&"p1".into(), make_corpus_memory("m2", "also embedded", 0.8))
            .unwrap();

        // Both should be findable via semantic recall (which needs embeddings)
        let req = MultiLayerRecallRequest {
            query_text: Some("embedded".into()),
            room_id: "room-1".into(),
            max_results: 10,
            layers: None,
        };
        let resp = manager
            .multi_layer_recall(&"p1".into(), &req)
            .await
            .unwrap();
        assert!(
            resp.memories.len() >= 2,
            "Both embedded memories should be recalled"
        );
    }

    // what this catches: a shed releases memory vectors, the least recently touched corpus first,
    // and stops once its share is met; every corpus, memory and event vector stays (Codex's review of #6516: evicting
    // a corpus by name raced a hydrate or a caller holding it), and a released vector comes back on
    // the next recall's backfill.
    #[tokio::test]
    async fn a_shed_releases_the_coldest_vectors_and_keeps_her_memories() {
        let manager = test_manager();
        let mut event = make_corpus_event("e1", "room-1", "General");
        event.embedding = Some(vec![0.2; 384]);
        manager.load_corpus(&"cold".into(), vec![make_corpus_memory("c1", "an old remark", 0.9)], vec![event]);
        manager.load_corpus(&"warm".into(), vec![make_corpus_memory("w1", "the deploy codename", 0.9)], vec![]);
        manager.get_corpus(&"warm".into()).expect("test: the corpus was loaded"); // her touch

        let shed = manager.shed_corpora(1);

        assert_eq!(shed, Shed { corpora: 1, bytes: (384 * std::mem::size_of::<f32>()) as u64 });
        let cold = manager.get_corpus(&"cold".into()).expect("test: a shed keeps the corpus");
        assert_eq!(cold.read().expect("test: no writer panicked").memories.len(), 1, "her memory stays");
        assert!(cold.read().expect("test: no writer panicked").memory_embeddings.is_empty());
        assert_eq!(cold.read().expect("test: no writer panicked").event_embeddings.len(), 1, "nothing rebuilds an event vector, so a shed keeps it");
        let warm = manager.get_corpus(&"warm".into()).expect("test: a shed keeps the corpus");
        assert_eq!(warm.read().expect("test: no writer panicked").memory_embeddings.len(), 1, "a shed stops once its share is met");

        assert_eq!(manager.ensure_memory_embeddings(&cold).await, 1, "the next recall rebuilds the released vector");
    }

    // what this catches (Codex's review of #6516): under a shed that releases vectors every poll,
    // each recall rebuilt the same first batch and a memory past it never got a vector. A recall's
    // batch starts after the last one asked, so shed after shed every memory gets its turn.
    #[tokio::test]
    async fn backfill_under_repeated_sheds_reaches_every_memory() {
        struct Batched {
            asked: parking_lot::Mutex<std::collections::HashSet<String>>,
        }
        #[async_trait]
        impl EmbeddingProvider for Batched {
            fn id(&self) -> &str {
                "batched"
            }
            fn dim(&self) -> usize {
                4
            }
            async fn batch_width(&self) -> std::num::NonZeroUsize {
                std::num::NonZeroUsize::MIN.saturating_add(7) // 8
            }
            async fn embed(&self, text: &str) -> crate::ai::embedding::Embedded {
                self.asked.lock().insert(text.to_string());
                Ok(vec![1.0; 4])
            }
        }
        let embedder = Arc::new(Batched { asked: parking_lot::Mutex::new(std::collections::HashSet::new()) });
        let manager = PersonaMemoryManager::new(Arc::clone(&embedder) as Arc<dyn EmbeddingProvider>);
        let mems: Vec<_> = (0..20)
            .map(|i| {
                let mut m = make_corpus_memory(&format!("m{i}"), &format!("memory {i}"), 0.5);
                m.embedding = None;
                m
            })
            .collect();
        manager.load_corpus(&"p1".into(), mems, vec![]);
        let corpus = manager.get_corpus(&"p1".into()).expect("test: the corpus was loaded");

        for _ in 0..3 {
            assert_eq!(manager.ensure_memory_embeddings(&corpus).await, 8);
            manager.shed_corpora(u64::MAX);
        }

        assert_eq!(embedder.asked.lock().len(), 20, "three batches of 8 across sheds reach all 20, wrapping once");
    }

    // what this catches (Codex's review of #6516): the account the monitor reads belonging to a
    // replaced corpus. A load publishes the corpus and its account as one entry, so after a second
    // load of the same mind, the bytes read are the live corpus's, and they follow its mutations.
    #[test]
    fn the_monitor_reads_the_live_corpus_after_a_reload() {
        let manager = test_manager();
        manager.load_corpus(&"p1".into(), vec![make_corpus_memory("m1", "the first load", 0.5)], vec![]);
        let mut bare = make_corpus_memory("m2", "the reload", 0.5);
        bare.embedding = None;
        manager.load_corpus(&"p1".into(), vec![bare], vec![]);
        let live = manager.get_corpus(&"p1".into()).expect("test: the corpus was reloaded");
        let live_bytes = |live: &Arc<RwLock<MemoryCorpus>>| {
            let corpus = live.read().expect("test: no writer panicked");
            CorpusBytes { held: corpus.approx_size_bytes() as u64, releasable: corpus.releasable_bytes() as u64 }
        };
        assert_eq!(manager.corpus_bytes(), live_bytes(&live));
        assert_eq!(manager.corpus_bytes().releasable, 0, "the first load's vector went with it");

        manager.append_memory(&"p1".into(), make_corpus_memory("m3", "after the reload", 0.5)).expect("test: the append lands");

        assert_eq!(manager.corpus_bytes(), live_bytes(&live));
        assert_eq!(manager.corpus_bytes().releasable, (384 * std::mem::size_of::<f32>()) as u64);
    }
}
