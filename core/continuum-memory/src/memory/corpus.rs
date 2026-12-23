//! MemoryCorpus — in-memory data container for ORM-provided memory data.
//!
//! Rust is a pure compute engine. Data comes from the TS ORM via IPC.
//! The corpus is cached per-persona and refreshed on demand.
//!
//! Architecture: TS ORM queries data → sends to Rust via memory/load-corpus
//! → Rust caches MemoryCorpus per persona → recall layers operate on corpus.
//! Zero SQL. Zero filesystem access. Pure computation.

use crate::memory::types::*;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Instant;

/// What a corpus holds, kept by the corpus's own mutations (each under its write lock), so the
/// memory monitor reads it without a lock and without a scan. Kept as the part no shed releases
/// (`fixed`: records, text, event vectors) and the part it does (`releasable`: memory vectors), so
/// a reader derives `held` from one sample of each and never sees more releasable than held.
/// Ballpark: each record's struct and its text, each vector at its real width; map overhead and a
/// record's other strings are not counted.
#[derive(Debug, Default)]
pub struct CorpusAccount {
    fixed: AtomicU64,
    releasable: AtomicU64,
}

/// One reading of a [`CorpusAccount`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AccountBytes {
    pub held: u64,
    pub releasable: u64,
}

impl CorpusAccount {
    pub fn read(&self) -> AccountBytes {
        let releasable = self.releasable.load(Ordering::Relaxed);
        let fixed = self.fixed.load(Ordering::Relaxed);
        AccountBytes { held: fixed + releasable, releasable }
    }

    fn add(&self, fixed: u64, releasable: u64) {
        self.fixed.fetch_add(fixed, Ordering::Relaxed);
        self.releasable.fetch_add(releasable, Ordering::Relaxed);
    }

    fn sub(&self, fixed: u64, releasable: u64) {
        self.fixed.fetch_sub(fixed, Ordering::Relaxed);
        self.releasable.fetch_sub(releasable, Ordering::Relaxed);
    }
}

fn record_bytes(memory: &MemoryRecord) -> u64 {
    (std::mem::size_of::<MemoryRecord>() + memory.content.len()) as u64
}

fn event_bytes(event: &TimelineEvent) -> u64 {
    (std::mem::size_of::<TimelineEvent>() + event.content.len()) as u64
}

fn vector_bytes(vector: &[f32]) -> u64 {
    std::mem::size_of_val(vector) as u64
}

// ─── MemoryCorpus ─────────────────────────────────────────────────────────────

/// In-memory corpus of a persona's memories and timeline events.
/// Loaded from the TS ORM via IPC, cached per-persona.
///
/// All recall layers and consciousness builders operate on this data.
/// No SQL, no filesystem access — pure compute on in-memory data.
pub struct MemoryCorpus {
    pub memories: Vec<MemoryRecord>,
    pub memory_embeddings: HashMap<String, Vec<f32>>,
    pub timeline_events: Vec<TimelineEvent>,
    pub event_embeddings: HashMap<String, Vec<f32>>,
    pub loaded_at: Instant,
    /// Where the next vector backfill starts in `memories` (append-only, so an index holds): each
    /// batch starts after the last one asked, so under a shed that keeps releasing vectors every
    /// memory still gets its turn instead of the first batch being rebuilt forever.
    pub backfill_next: usize,
    /// Its bytes, kept by its own mutations: every write goes through a method here, never a field.
    account: Arc<CorpusAccount>,
}

impl MemoryCorpus {
    /// Create a corpus from ORM-provided data.
    pub fn new(
        memories: Vec<MemoryRecord>,
        memory_embeddings: HashMap<String, Vec<f32>>,
        timeline_events: Vec<TimelineEvent>,
        event_embeddings: HashMap<String, Vec<f32>>,
    ) -> Self {
        let account = Arc::new(CorpusAccount::default());
        let memory_vectors: u64 = memory_embeddings.values().map(|vector| vector_bytes(vector)).sum();
        let fixed = memories.iter().map(record_bytes).sum::<u64>()
            + timeline_events.iter().map(event_bytes).sum::<u64>()
            + event_embeddings.values().map(|vector| vector_bytes(vector)).sum::<u64>();
        account.add(fixed, memory_vectors);
        Self {
            memories,
            memory_embeddings,
            timeline_events,
            event_embeddings,
            loaded_at: Instant::now(),
            backfill_next: 0,
            account,
        }
    }

    /// Its byte account, shared: read without taking this corpus's lock.
    pub fn account(&self) -> Arc<CorpusAccount> {
        Arc::clone(&self.account)
    }

    /// Create from corpus load request (CorpusMemory/CorpusTimelineEvent wrappers).
    pub fn from_corpus_data(
        corpus_memories: Vec<CorpusMemory>,
        corpus_events: Vec<CorpusTimelineEvent>,
    ) -> Self {
        let mut memories = Vec::with_capacity(corpus_memories.len());
        let mut memory_embeddings = HashMap::with_capacity(corpus_memories.len());

        for cm in corpus_memories {
            if let Some(emb) = cm.embedding {
                memory_embeddings.insert(cm.record.id.clone(), emb);
            }
            memories.push(cm.record);
        }

        let mut timeline_events = Vec::with_capacity(corpus_events.len());
        let mut event_embeddings = HashMap::with_capacity(corpus_events.len());

        for ce in corpus_events {
            if let Some(emb) = ce.embedding {
                event_embeddings.insert(ce.event.id.clone(), emb);
            }
            timeline_events.push(ce.event);
        }

        Self::new(memories, memory_embeddings, timeline_events, event_embeddings)
    }

    /// Empty corpus (no data loaded yet).
    pub fn empty() -> Self {
        Self::new(vec![], HashMap::new(), vec![], HashMap::new())
    }

    // ─── Memory Queries (used by recall layers) ─────────────────────────────

    /// All memories, sorted by importance DESC then timestamp DESC.
    pub fn all_memories_sorted(&self) -> Vec<&MemoryRecord> {
        let mut result: Vec<&MemoryRecord> = self.memories.iter().collect();
        result.sort_by(|a, b| {
            b.importance
                .total_cmp(&a.importance)
                .then_with(|| b.timestamp.cmp(&a.timestamp))
        });
        result
    }

    /// Memories with importance >= threshold, sorted by importance DESC.
    pub fn high_importance_memories(&self, threshold: f64, limit: usize) -> Vec<&MemoryRecord> {
        let mut result: Vec<&MemoryRecord> = self
            .memories
            .iter()
            .filter(|m| m.importance >= threshold)
            .collect();
        result.sort_by(|a, b| {
            b.importance
                .total_cmp(&a.importance)
        });
        result.truncate(limit);
        result
    }

    /// Memories with their embeddings (for semantic search).
    pub fn memories_with_embeddings(&self) -> Vec<(&MemoryRecord, &[f32])> {
        self.memories
            .iter()
            .filter_map(|m| self.memory_embeddings.get(&m.id).map(|e| (m, e.as_slice())))
            .collect()
    }

    /// Recent memories (timestamp >= since), sorted by timestamp DESC.
    pub fn recent_memories(&self, since: &str, limit: usize) -> Vec<&MemoryRecord> {
        let mut result: Vec<&MemoryRecord> = self
            .memories
            .iter()
            .filter(|m| m.timestamp.as_str() >= since)
            .collect();
        result.sort_by(|a, b| b.timestamp.cmp(&a.timestamp));
        result.truncate(limit);
        result
    }

    /// Memories eligible for decay resurfacing (importance >= threshold).
    /// Returns (memory, days_since_access).
    pub fn decayable_memories(
        &self,
        min_importance: f64,
        limit: usize,
    ) -> Vec<(&MemoryRecord, f64)> {
        let now = chrono::Utc::now();
        let mut result: Vec<(&MemoryRecord, f64)> = self
            .memories
            .iter()
            .filter(|m| m.importance >= min_importance)
            .filter_map(|m| {
                // never accessed: last touched when it was written
                let access_time = match m.last_accessed_at.as_deref() {
                    Some(accessed) => accessed,
                    None => &m.timestamp,
                };
                // a memory whose time does not read has no age to decay by: not eligible, never "0 days"
                let at = chrono::DateTime::parse_from_rfc3339(access_time).ok()?;
                let days = (now - at.with_timezone(&chrono::Utc)).num_hours() as f64 / 24.0;
                Some((m, days.max(0.0)))
            })
            .collect();
        result.sort_by(|a, b| {
            b.0.importance
                .total_cmp(&a.0.importance)
        });
        result.truncate(limit);
        result
    }

    /// All memories up to a limit (sorted by importance DESC), for tag/content matching.
    pub fn all_memories_limited(&self, limit: usize) -> Vec<&MemoryRecord> {
        let mut result = self.all_memories_sorted();
        result.truncate(limit);
        result
    }

    // ─── Timeline Queries (used by consciousness/cross-context) ─────────────

    /// Timeline events NOT in the specified context, sorted by importance DESC.
    pub fn cross_context_events(
        &self,
        exclude_context_id: &str,
        since: &str,
        limit: usize,
    ) -> Vec<&TimelineEvent> {
        let mut result: Vec<&TimelineEvent> = self
            .timeline_events
            .iter()
            .filter(|e| e.context_id != exclude_context_id && e.timestamp.as_str() >= since)
            .collect();
        result.sort_by(|a, b| {
            b.importance
                .total_cmp(&a.importance)
                .then_with(|| b.timestamp.cmp(&a.timestamp))
        });
        result.truncate(limit);
        result
    }

    /// Cross-context timeline events with their embeddings.
    pub fn cross_context_events_with_embeddings(
        &self,
        exclude_context_id: &str,
        since: &str,
        limit: usize,
    ) -> Vec<(&TimelineEvent, &[f32])> {
        let mut result: Vec<(&TimelineEvent, &[f32])> = self
            .timeline_events
            .iter()
            .filter(|e| e.context_id != exclude_context_id && e.timestamp.as_str() >= since)
            .filter_map(|e| {
                self.event_embeddings
                    .get(&e.id)
                    .map(|emb| (e, emb.as_slice()))
            })
            .collect();
        result.sort_by(|a, b| b.0.timestamp.cmp(&a.0.timestamp));
        result.truncate(limit);
        result
    }

    /// Most recent event in a specific context.
    pub fn last_event_in_context(&self, context_id: &str) -> Option<&TimelineEvent> {
        self.timeline_events
            .iter()
            .filter(|e| e.context_id == context_id)
            .max_by(|a, b| a.timestamp.cmp(&b.timestamp))
    }

    // ─── In-Place Append ───────────────────────────────────────────────────

    /// Append a memory in-place. O(1) amortized — no cloning.
    /// Caller must hold a write lock (via RwLock in PersonaMemoryManager).
    pub fn append_memory_mut(&mut self, corpus_memory: CorpusMemory) {
        if let Some(emb) = corpus_memory.embedding {
            self.insert_memory_vector(corpus_memory.record.id.clone(), emb);
        }
        self.account.add(record_bytes(&corpus_memory.record), 0);
        self.memories.push(corpus_memory.record);
    }

    /// Give a memory its vector (the recall backfill, or an append that carries one).
    pub fn insert_memory_vector(&mut self, id: String, vector: Vec<f32>) {
        self.account.add(0, vector_bytes(&vector));
        if let Some(replaced) = self.memory_embeddings.insert(id, vector) {
            self.account.sub(0, vector_bytes(&replaced));
        }
    }

    /// Append a timeline event in-place. O(1) amortized — no cloning.
    /// Caller must hold a write lock (via RwLock in PersonaMemoryManager).
    pub fn append_event_mut(&mut self, corpus_event: CorpusTimelineEvent) {
        if let Some(emb) = corpus_event.embedding {
            self.account.add(vector_bytes(&emb), 0);
            if let Some(replaced) = self.event_embeddings.insert(corpus_event.event.id.clone(), emb) {
                self.account.sub(vector_bytes(&replaced), 0);
            }
        }
        self.account.add(event_bytes(&corpus_event.event), 0);
        self.timeline_events.push(corpus_event.event);
    }

    /// Mark memories as accessed — increment access_count and update last_accessed_at.
    /// Called after recall to implement the "testing effect" (retrieval strengthens memory).
    /// Updates in-place on the corpus; the caller is responsible for persisting to DB.
    pub fn mark_accessed(&mut self, ids: &[String]) {
        let now = chrono::Utc::now().to_rfc3339();
        let id_set: std::collections::HashSet<&str> = ids.iter().map(|s| s.as_str()).collect();
        for mem in &mut self.memories {
            if id_set.contains(mem.id.as_str()) {
                mem.access_count += 1;
                mem.last_accessed_at = Some(now.clone());
            }
        }
    }

    /// Bytes a shed can release: the memory vectors, which the recall backfill rebuilds from each
    /// memory's immutable text. Event vectors arrive with their events and nothing rebuilds them,
    /// so they are never released.
    pub fn releasable_bytes(&self) -> usize {
        self.account.read().releasable as usize
    }

    /// Release the memory vectors (and only those: see [`Self::releasable_bytes`]) and return their
    /// bytes. Her memories, events and event vectors stay, so a shed never loses what she remembers.
    pub fn shed_vectors(&mut self) -> usize {
        let bytes = self.account.read().releasable;
        self.memory_embeddings = HashMap::new();
        self.account.sub(0, bytes);
        bytes as usize
    }

    /// Total approximate memory usage in bytes, from its account (see [`CorpusAccount`]).
    pub fn approx_size_bytes(&self) -> usize {
        self.account.read().held as usize
    }

    // ─── Timeline Queries (continued) ────────────────────────────────────

    /// All timeline events within a time range, sorted by timestamp DESC.
    pub fn events_since(&self, since: &str, limit: usize) -> Vec<&TimelineEvent> {
        let mut result: Vec<&TimelineEvent> = self
            .timeline_events
            .iter()
            .filter(|e| e.timestamp.as_str() >= since)
            .collect();
        result.sort_by(|a, b| b.timestamp.cmp(&a.timestamp));
        result.truncate(limit);
        result
    }
}

// ─── Tests ───────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    fn make_memory(id: &str, content: &str, importance: f64, timestamp: &str) -> MemoryRecord {
        MemoryRecord {
            id: id.into(),
            persona_id: "test".into(),
            memory_type: "observation".into(),
            content: content.into(),
            context: serde_json::json!({}),
            timestamp: timestamp.into(),
            importance,
            access_count: 0,
            tags: vec![],
            related_to: vec![],
            source: None,
            last_accessed_at: None,
            layer: None,
            relevance_score: None,
            origin_node: None,
            origin_seq: None,
        }
    }

    fn make_event(
        id: &str,
        context_id: &str,
        context_name: &str,
        timestamp: &str,
        importance: f64,
    ) -> TimelineEvent {
        TimelineEvent {
            id: id.into(),
            persona_id: "test".into(),
            timestamp: timestamp.into(),
            context_type: "room".into(),
            context_id: context_id.into(),
            context_name: context_name.into(),
            event_type: "message".into(),
            actor_id: "user1".into(),
            actor_name: "User".into(),
            content: "test content".into(),
            importance,
            topics: vec![],
        }
    }

    #[test]
    fn test_empty_corpus() {
        let corpus = MemoryCorpus::empty();
        assert!(corpus.memories.is_empty());
        assert!(corpus.timeline_events.is_empty());
    }

    #[test]
    fn test_high_importance() {
        let corpus = MemoryCorpus::new(
            vec![
                make_memory("m1", "low", 0.3, "2025-01-01T00:00:00Z"),
                make_memory("m2", "high", 0.9, "2025-01-01T00:00:00Z"),
                make_memory("m3", "medium", 0.6, "2025-01-01T00:00:00Z"),
            ],
            HashMap::new(),
            vec![],
            HashMap::new(),
        );

        let high = corpus.high_importance_memories(0.8, 10);
        assert_eq!(high.len(), 1);
        assert_eq!(high[0].id, "m2");
    }

    #[test]
    fn test_cross_context_events() {
        let corpus = MemoryCorpus::new(
            vec![],
            HashMap::new(),
            vec![
                make_event("e1", "room-1", "General", "2025-01-01T12:00:00Z", 0.7),
                make_event("e2", "room-2", "Academy", "2025-01-01T13:00:00Z", 0.8),
                make_event("e3", "room-1", "General", "2025-01-01T14:00:00Z", 0.6),
            ],
            HashMap::new(),
        );

        let events = corpus.cross_context_events("room-1", "2025-01-01T00:00:00Z", 10);
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].context_id, "room-2");
    }

    #[test]
    fn test_from_corpus_data() {
        let memories = vec![CorpusMemory {
            record: make_memory("m1", "test", 0.5, "2025-01-01T00:00:00Z"),
            embedding: Some(vec![0.1, 0.2, 0.3]),
        }];
        let events = vec![CorpusTimelineEvent {
            event: make_event("e1", "room-1", "General", "2025-01-01T00:00:00Z", 0.6),
            embedding: Some(vec![0.4, 0.5, 0.6]),
        }];

        let corpus = MemoryCorpus::from_corpus_data(memories, events);
        assert_eq!(corpus.memories.len(), 1);
        assert_eq!(corpus.memory_embeddings.len(), 1);
        assert_eq!(corpus.timeline_events.len(), 1);
        assert_eq!(corpus.event_embeddings.len(), 1);
    }

    #[test]
    fn test_last_event_in_context() {
        let corpus = MemoryCorpus::new(
            vec![],
            HashMap::new(),
            vec![
                make_event("e1", "room-1", "General", "2025-01-01T12:00:00Z", 0.7),
                make_event("e2", "room-1", "General", "2025-01-01T14:00:00Z", 0.6),
                make_event("e3", "room-2", "Academy", "2025-01-01T13:00:00Z", 0.8),
            ],
            HashMap::new(),
        );

        let last = corpus.last_event_in_context("room-1");
        assert!(last.is_some());
        assert_eq!(last.unwrap().id, "e2");

        let none = corpus.last_event_in_context("room-nonexistent");
        assert!(none.is_none());
    }

    // what this catches: the account the memory monitor reads (no lock, no scan) drifting from what
    // the corpus holds; every mutation keeps it, a replaced vector included, and a shed releases
    // exactly the memory vectors (Codex's review of #6516: the monitor rescanned every vector).
    #[test]
    fn the_account_equals_a_full_scan_through_every_mutation() {
        fn scanned(corpus: &MemoryCorpus) -> (u64, u64) {
            let memory_vectors: u64 = corpus.memory_embeddings.values().map(|v| vector_bytes(v)).sum();
            let held = corpus.memories.iter().map(record_bytes).sum::<u64>()
                + corpus.timeline_events.iter().map(event_bytes).sum::<u64>()
                + corpus.event_embeddings.values().map(|v| vector_bytes(v)).sum::<u64>()
                + memory_vectors;
            (held, memory_vectors)
        }
        let account = |corpus: &MemoryCorpus| (corpus.approx_size_bytes() as u64, corpus.releasable_bytes() as u64);
        let mut corpus = MemoryCorpus::from_corpus_data(
            vec![CorpusMemory { record: make_memory("m1", "loaded with a vector", 0.5, "2026-12-22T00:00:00Z"), embedding: Some(vec![0.1; 8]) }],
            vec![CorpusTimelineEvent { event: make_event("e1", "room-1", "General", "2026-12-22T00:00:00Z", 0.5), embedding: Some(vec![0.2; 8]) }],
        );
        assert_eq!(account(&corpus), scanned(&corpus));

        corpus.append_memory_mut(CorpusMemory { record: make_memory("m2", "appended bare", 0.5, "2026-12-22T00:01:00Z"), embedding: None });
        corpus.append_event_mut(CorpusTimelineEvent { event: make_event("e2", "room-1", "General", "2026-12-22T00:01:00Z", 0.5), embedding: Some(vec![0.3; 8]) });
        corpus.insert_memory_vector("m2".into(), vec![0.4; 16]);
        corpus.insert_memory_vector("m1".into(), vec![0.5; 4]); // replaces its loaded vector
        assert_eq!(account(&corpus), scanned(&corpus));

        let released = corpus.shed_vectors() as u64;
        assert_eq!(released, ((16 + 4) * std::mem::size_of::<f32>()) as u64);
        assert_eq!(account(&corpus), scanned(&corpus));
        assert_eq!(corpus.releasable_bytes(), 0);
    }
}
