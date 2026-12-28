//! `AdmissionPersistenceSink` — the adapter-first persistence rail
//! for AdmissionState.
//!
//! Per [[organization-purity-as-we-migrate]] + Joel's adapter-first
//! methodology ("code the adapters even if there's just ONE to start,
//! that is how I do it"): persistence is a separate concern from
//! admission. AdmissionState observes admissions + metadata updates;
//! impls of this trait choose what to do with those observations.
//!
//! ### Why a trait
//!
//! - `NoopSink` — current substrate behavior. In-memory only. Test
//!   fixtures + replay paths that don't care about durability use
//!   this.
//! - `OrmPersistenceSink` — production. Fire-and-forget writes
//!   through `OrmStore<Engram>` + `OrmStore<EngramRecallMetadata>`
//!   via `tokio::spawn`. Admit/recall_scored return immediately;
//!   the spawned task does the disk I/O.
//! - `RecordingSink` — tests that need to assert "this engram was
//!   observed for persistence" without involving real disk.
//! - Future: `BatchingSink` that buffers writes for N ms before
//!   flushing — the obvious next adapter when latency telemetry
//!   asks for it.
//!
//! ### Fire-and-forget vs synchronous semantics
//!
//! `observe_admission` + `observe_metadata_update` are sync (return
//! `()`). AdmissionState's hot path stays sync. The trait's impls
//! handle async dispatch internally — production fires through
//! `tokio::spawn`, tests buffer in memory.
//!
//! The durability tradeoff: under tokio runtime shutdown, fire-and-
//! forget writes may not complete. For substrate-correctness this is
//! acceptable for v1 — the cost of a crash during the brief window
//! between admit and disk-write is bounded (a few engrams, no worse
//! than restart-amnesia of today). A future BatchingSink with
//! explicit drain-on-shutdown semantics removes even that window.

use std::collections::BTreeSet;
use std::future::Future;
use std::sync::Arc;

use async_trait::async_trait;
use dashmap::DashMap;
use tokio::sync::watch;
use uuid::Uuid;

use crate::orm::adapter::StorageAdapter;
use crate::orm::store::commit;
use crate::orm::{OrmStore, OrmStoreError};
use crate::cognition::engram::Engram;
use crate::cognition::recall_metadata::{EngramRecallMetadata, RecallMetadata};

/// Adapter-first persistence rail. Impls choose synchronously /
/// fire-and-forget / batched / no-op.
#[async_trait]
pub trait AdmissionPersistenceSink: Send + Sync {
    /// Human-readable impl name. Useful for telemetry + log lines.
    fn name(&self) -> &'static str;

    /// Called from `AdmissionState::admit` after the in-memory write
    /// succeeds. The metadata snapshot reflects the engram's initial
    /// salience + protection window.
    fn observe_admission(&self, engram: &Engram, metadata: RecallMetadata);

    /// Called from `AdmissionState::recall_scored` after each
    /// `record_recall_hit` mutates the in-memory DashMap. The
    /// metadata snapshot reflects the post-mutation state.
    fn observe_metadata_update(&self, engram_id: Uuid, metadata: RecallMetadata);

    /// Replace the durable text of `engrams`, all or none, after every admission already in flight has landed.
    /// `AdmissionState::redact` changes memory only once this returns: refused, nothing was scrubbed anywhere.
    async fn rewrite(&self, engrams: &[Engram]) -> Result<(), OrmStoreError>;

    /// Delete the durable rows of `engram_ids` and their recall metadata, all or none, after every admission already
    /// in flight has landed. `AdmissionState::forget_context` changes memory only once this returns.
    async fn remove(&self, engram_ids: &[Uuid]) -> Result<(), OrmStoreError>;
}

// ─── NoopSink ──────────────────────────────────────────────────────────

/// In-memory-only sink. Does nothing. The default + the current
/// substrate behavior preserved for tests + replay paths that don't
/// involve persistence.
pub struct NoopSink;

#[async_trait]
impl AdmissionPersistenceSink for NoopSink {
    fn name(&self) -> &'static str {
        "noop"
    }
    fn observe_admission(&self, _engram: &Engram, _metadata: RecallMetadata) {}
    fn observe_metadata_update(&self, _engram_id: Uuid, _metadata: RecallMetadata) {}
    async fn rewrite(&self, _engrams: &[Engram]) -> Result<(), OrmStoreError> {
        Ok(())
    }
    async fn remove(&self, _engram_ids: &[Uuid]) -> Result<(), OrmStoreError> {
        Ok(())
    }
}

impl NoopSink {
    pub fn arc() -> Arc<dyn AdmissionPersistenceSink> {
        Arc::new(NoopSink)
    }
}

// ─── OrmPersistenceSink — production ───────────────────────────────────

/// Production sink. Fire-and-forget writes through OrmStore<Engram>
/// + OrmStore<EngramRecallMetadata> via `tokio::spawn`. The hot
/// path stays sync; the disk write happens on a background task.
///
/// **Failure-handling:** spawned tasks that fail log the error via
/// `tracing::warn` and proceed. Per [[every-error-is-an-opportunity-
/// to-battle-harden]], we surface the failure visibly rather than
/// swallow — operators see "engram X failed to persist" in logs and
/// can intervene. Later impls (BatchingSink with retry) close the
/// gap further.
pub struct OrmPersistenceSink {
    /// The database both stores are in: what [`commit`] writes a batch through.
    adapter: Arc<dyn StorageAdapter>,
    engram_store: Arc<OrmStore<Engram>>,
    metadata_store: Arc<OrmStore<EngramRecallMetadata>>,
    /// Maps `engram_id → metadata row_id`. Built on admission (when we
    /// know both) + populated from `OrmLoader::load_admission_state` at
    /// boot. Lets `observe_metadata_update` do an O(1) lookup +
    /// targeted `update()` instead of the O(N) `find_all` scan the
    /// first iteration used. Fixes the UNIQUE-race the reviewer flagged
    /// (concurrent recall hits no longer both decide to INSERT).
    row_id_by_engram: DashMap<Uuid, Uuid>,
    /// Writes handed to a task and not yet landed: a scrub that ran before one of them would be undone by it.
    in_flight: Arc<watch::Sender<InFlight>>,
}

/// The writes sent and not yet landed, by the order they were sent in.
#[derive(Default)]
struct InFlight {
    sent: u64,
    open: BTreeSet<u64>,
}

/// One write in flight, taken off when its task ends or is dropped.
struct Landing {
    write: u64,
    writes: Arc<watch::Sender<InFlight>>,
}

impl Drop for Landing {
    fn drop(&mut self) {
        self.writes.send_modify(|writes| {
            writes.open.remove(&self.write);
        });
    }
}

impl OrmPersistenceSink {
    pub fn new(
        adapter: Arc<dyn StorageAdapter>,
        engram_store: Arc<OrmStore<Engram>>,
        metadata_store: Arc<OrmStore<EngramRecallMetadata>>,
    ) -> Self {
        Self {
            adapter,
            engram_store,
            metadata_store,
            row_id_by_engram: DashMap::new(),
            in_flight: Arc::new(watch::Sender::new(InFlight::default())),
        }
    }

    /// Run `write` on its own task, in flight from now.
    fn send(&self, write: impl Future<Output = ()> + Send + 'static) {
        let mut landing = Landing { write: 0, writes: Arc::clone(&self.in_flight) };
        self.in_flight.send_modify(|writes| {
            writes.sent += 1;
            landing.write = writes.sent;
            writes.open.insert(writes.sent);
        });
        tokio::spawn(async move {
            write.await;
            drop(landing);
        });
    }

    /// Every write sent before this call has landed. One sent later is not waited for, so steady admissions cannot hold
    /// it off.
    async fn landed(&self) {
        let mut writes = self.in_flight.subscribe();
        let sent = writes.borrow().sent;
        while writes.borrow_and_update().open.first().is_some_and(|write| *write <= sent) {
            if writes.changed().await.is_err() {
                return; // the sender is this sink's own: closed only with it
            }
        }
    }

    pub fn arc(
        adapter: Arc<dyn StorageAdapter>,
        engram_store: Arc<OrmStore<Engram>>,
        metadata_store: Arc<OrmStore<EngramRecallMetadata>>,
    ) -> Arc<dyn AdmissionPersistenceSink> {
        Arc::new(Self::new(adapter, engram_store, metadata_store))
    }

    /// Pre-seed the engram_id → row_id cache from a loaded snapshot.
    /// Called by `OrmLoader::load_admission_state` (or any boot path
    /// reading existing rows) so the first `observe_metadata_update`
    /// after boot already knows which row to update.
    pub fn prime_cache(&self, pairs: impl IntoIterator<Item = (Uuid, Uuid)>) {
        for (engram_id, row_id) in pairs {
            self.row_id_by_engram.insert(engram_id, row_id);
        }
    }
}

#[async_trait]
impl AdmissionPersistenceSink for OrmPersistenceSink {
    fn name(&self) -> &'static str {
        "orm"
    }

    fn observe_admission(&self, engram: &Engram, metadata: RecallMetadata) {
        let engram = engram.clone();
        let row_id = Uuid::new_v4();
        let metadata_row = metadata_row_at(row_id, engram.id, metadata);
        let engram_id = engram.id;
        // Cache the engram_id → row_id mapping NOW (before spawn) so
        // any concurrent `observe_metadata_update` for this engram_id
        // finds the cached row_id and does a targeted update instead
        // of racing on insert. Even if the disk write fails later,
        // the cache reflects "we intend this row_id"; failure logs
        // surface the inconsistency.
        self.row_id_by_engram.insert(engram_id, row_id);
        let engram_store = Arc::clone(&self.engram_store);
        let metadata_store = Arc::clone(&self.metadata_store);
        self.send(async move {
            if let Err(e) = engram_store.save(engram_id, &engram).await {
                tracing::warn!(
                    engram_id = %engram_id,
                    error = %e,
                    "OrmPersistenceSink: engram save failed"
                );
                return;
            }
            if let Err(e) = metadata_store.save(row_id, &metadata_row).await {
                tracing::warn!(
                    engram_id = %engram_id,
                    row_id = %row_id,
                    error = %e,
                    "OrmPersistenceSink: metadata save failed — engram persisted but its metadata didn't; \
                     boot rehydration's phantom-engram backfill will seed default metadata on next load"
                );
            }
        });
    }

    fn observe_metadata_update(&self, engram_id: Uuid, metadata: RecallMetadata) {
        // O(1) lookup via the cache populated on admission +
        // prime_cache. The UNIQUE-race the first iteration had
        // (two concurrent updates both inserting on the same
        // engram_id) is gone — we ALWAYS know the row_id, so the
        // operation is a deterministic `update` against that row_id.
        // If the cache somehow doesn't have the row_id (e.g.,
        // observe_metadata_update called before observe_admission
        // for this engram, which shouldn't happen but we surface
        // rather than swallow), we log and skip — admit will
        // eventually fire and seed the cache.
        let Some(row_id_entry) = self.row_id_by_engram.get(&engram_id) else {
            tracing::debug!(
                engram_id = %engram_id,
                "OrmPersistenceSink: observe_metadata_update before observe_admission — \
                 skipping; the metadata row will be created when admission fires"
            );
            return;
        };
        let row_id = *row_id_entry.value();
        // The cache guard is held across the send (card 328b8ad8): remove() clears these entries before it drains
        // in-flight writes, and a clear waits on this shard's readers — so every write a recall can still spawn for
        // this engram is numbered before that drain's snapshot and lands against its row while the row lives. Had
        // the guard been dropped there, a send could escape the snapshot, run after the delete commit, find its row
        // gone and recreate it as an orphan with no engram behind it.
        let metadata_store = Arc::clone(&self.metadata_store);
        self.send(async move {
            let updated_row = EngramRecallMetadataPatch {
                base_id: row_id,
                engram_id,
                metadata,
            };
            if let Err(e) = update_metadata_row(metadata_store.as_ref(), updated_row).await {
                tracing::warn!(
                    engram_id = %engram_id,
                    row_id = %row_id,
                    error = %e,
                    "OrmPersistenceSink: metadata update failed"
                );
            }
        });
    }

    async fn rewrite(&self, engrams: &[Engram]) -> Result<(), OrmStoreError> {
        self.landed().await;
        let mut writes = Vec::with_capacity(engrams.len());
        for engram in engrams {
            // An admission whose own write failed has no row: the scrubbed text is then its first.
            writes.push(match self.engram_store.find_by_id(engram.id).await? {
                Some(_) => self.engram_store.update_op(engram.id, engram)?,
                None => self.engram_store.create_op(engram.id, engram)?,
            });
        }
        commit(&self.adapter, writes).await
    }

    async fn remove(&self, engram_ids: &[Uuid]) -> Result<(), OrmStoreError> {
        // Read the mappings, then clear them BEFORE draining (card 328b8ad8): a recall that hit the cache before this
        // clear holds its shard guard through its send, so this clear waits for it; every write such a recall can
        // spawn is therefore numbered before the drain's snapshot below and completes against the row while the row
        // still lives. A recall arriving after the clear finds no mapping and issues nothing. The old order — drain,
        // commit, then clear — let a write spawned during the commit run afterwards against the deleted row, where its
        // missing-row branch recreated the metadata as an orphan with no engram behind it.
        let rows: Vec<(Uuid, Uuid)> = engram_ids
            .iter()
            .filter_map(|id| self.row_id_by_engram.get(id).map(|row| (*id, *row)))
            .collect();
        for id in engram_ids {
            self.row_id_by_engram.remove(id);
        }
        // The guard owns the cleared mappings until this remove commits (Cormac on #6675): its Drop puts them back on
        // any exit that is not a successful commit — a caller cancelled mid-drain or mid-commit, or a refused commit.
        // Without it a dropped remove leaves recall writing nothing for memories she still holds, and asking forget
        // again finds no mappings: the engram goes and its metadata row stays, the orphan again. One path covers all
        // three exits; the error branch's own restore is gone with them.
        let mut mappings = RestoreMappings { rows: &rows, cache: &self.row_id_by_engram, committed: false };
        self.landed().await;
        let writes = rows
            .iter()
            .map(|(_, row)| self.metadata_store.delete_op(*row))
            .chain(engram_ids.iter().map(|id| self.engram_store.delete_op(*id)))
            .collect();
        if let Err(e) = commit(&self.adapter, writes).await {
            // A refused remove leaves both sides as they were: the guard's Drop puts the mappings back so asking again
            // asks for the same thing (letting_go.rs's contract), and nothing in memory has moved.
            return Err(e);
        }
        mappings.committed = true; // it committed: the rows are deleted — nothing comes back
        Ok(())
    }
}

/// The mappings a `remove` cleared, put back on any exit that is not its successful commit (card 328b8ad8, Cormac
/// on #6675). Drop runs when the remove future ends refused — or when its caller cancels it mid-drain or mid-commit
/// and the future is dropped there; both must leave recall's lookups and the next forget's rows intact. On success
/// the field is set before returning and Drop does nothing.
struct RestoreMappings<'a> {
    rows: &'a [(Uuid, Uuid)],
    cache: &'a DashMap<Uuid, Uuid>,
    committed: bool,
}

impl Drop for RestoreMappings<'_> {
    fn drop(&mut self) {
        if !self.committed {
            for (id, row) in self.rows {
                self.cache.insert(*id, *row);
            }
        }
    }
}

/// Helper struct so the async task can take a tidy bundle of values
/// without re-deriving them inside the closure.
struct EngramRecallMetadataPatch {
    base_id: Uuid,
    engram_id: Uuid,
    metadata: RecallMetadata,
}

/// Update a known metadata row in place. The row_id is the
/// BaseEntity.id; we look up the existing record to preserve its
/// `createdAt` (lookup is O(1) via find_by_id), then update with
/// the new metadata fields. If the row went missing between the
/// cache insert and this update — unexpected but possible if a
/// concurrent delete fires — we fall back to creating a fresh row
/// with the same row_id and engram_id.
async fn update_metadata_row(
    store: &OrmStore<EngramRecallMetadata>,
    patch: EngramRecallMetadataPatch,
) -> Result<(), OrmStoreError> {
    let existing = store.find_by_id(patch.base_id).await?;
    match existing {
        Some(mut row) => {
            row.salience = patch.metadata.salience;
            row.access_count = patch.metadata.access_count;
            row.last_accessed_ms = patch.metadata.last_accessed_ms;
            row.protected_until_ms = patch.metadata.protected_until_ms;
            row.last_decayed_ms = patch.metadata.last_decayed_ms;
            store.update(patch.base_id, &row).await
        }
        None => {
            // Row not found — concurrent delete or never created.
            // Recreate at the cached row_id to preserve the
            // engram_id → row_id mapping (otherwise the next update
            // would orphan the new row).
            let row = metadata_row_at(patch.base_id, patch.engram_id, patch.metadata);
            store.save(patch.base_id, &row).await
        }
    }
}

/// A new recall-metadata row under a primary key the caller already holds as a typed id: the
/// sink caches `engram_id -> row_id` before the write, and recreates a lost row at that id.
fn metadata_row_at(row_id: Uuid, engram_id: Uuid, metadata: RecallMetadata) -> EngramRecallMetadata {
    EngramRecallMetadata {
        base: crate::orm::BaseEntity::for_new_record_at(row_id),
        ..EngramRecallMetadata::for_new_row(engram_id, metadata)
    }
}

// ─── RecordingSink — tests ──────────────────────────────────────────────

/// Test-only sink that buffers observations in memory. Lets tests
/// assert "this engram was observed for persistence" without
/// involving real disk or a tokio runtime.
///
/// Per [[test-fixtures-are-system-primitives]]: this lives at the
/// system level, ubiquitous across every test in the substrate,
/// not bespoke per test module.
pub struct RecordingSink {
    admissions: parking_lot::Mutex<Vec<(Engram, RecallMetadata)>>,
    metadata_updates: parking_lot::Mutex<Vec<(Uuid, RecallMetadata)>>,
}

impl RecordingSink {
    pub fn new() -> Self {
        Self {
            admissions: parking_lot::Mutex::new(Vec::new()),
            metadata_updates: parking_lot::Mutex::new(Vec::new()),
        }
    }

    pub fn arc() -> Arc<dyn AdmissionPersistenceSink> {
        Arc::new(Self::new())
    }

    pub fn admissions_seen(&self) -> Vec<(Engram, RecallMetadata)> {
        self.admissions.lock().clone()
    }

    pub fn metadata_updates_seen(&self) -> Vec<(Uuid, RecallMetadata)> {
        self.metadata_updates.lock().clone()
    }

}

impl Default for RecordingSink {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl AdmissionPersistenceSink for RecordingSink {
    fn name(&self) -> &'static str {
        "recording"
    }
    fn observe_admission(&self, engram: &Engram, metadata: RecallMetadata) {
        self.admissions
            .lock()
            .push((engram.clone(), metadata));
    }
    fn observe_metadata_update(&self, engram_id: Uuid, metadata: RecallMetadata) {
        self.metadata_updates
            .lock()
            .push((engram_id, metadata));
    }
    async fn rewrite(&self, _engrams: &[Engram]) -> Result<(), OrmStoreError> {
        Ok(())
    }
    async fn remove(&self, _engram_ids: &[Uuid]) -> Result<(), OrmStoreError> {
        Ok(())
    }
}

// ─── Boot rehydration ──────────────────────────────────────────────────

/// Load all engrams + recall metadata from disk. Called at persona
/// boot to rehydrate AdmissionState's in-memory Vec + DashMap.
///
/// The result returns engrams in admission order (the adapter's
/// query without ORDER BY uses insertion order for SQLite, which
/// matches our admit() insertion path) + metadata as (engram_id,
/// RecallMetadata) pairs.
///
/// Missing-metadata case: if an engram exists but its metadata row
/// doesn't, the engram is loaded with default RecallMetadata. This
/// can happen if persistence crashed between the engram save and the
/// metadata save in OrmPersistenceSink — the decay tick will
/// resurface the engram with default metadata, no data loss at the
/// engram layer.
#[async_trait]
pub trait AdmissionPersistenceLoader: Send + Sync {
    async fn load_admission_state(
        &self,
    ) -> Result<(Vec<Engram>, Vec<(Uuid, RecallMetadata)>), OrmStoreError>;
}

pub struct OrmLoader {
    engram_store: Arc<OrmStore<Engram>>,
    metadata_store: Arc<OrmStore<EngramRecallMetadata>>,
}

impl OrmLoader {
    pub fn new(
        engram_store: Arc<OrmStore<Engram>>,
        metadata_store: Arc<OrmStore<EngramRecallMetadata>>,
    ) -> Self {
        Self {
            engram_store,
            metadata_store,
        }
    }
}

#[async_trait]
impl AdmissionPersistenceLoader for OrmLoader {
    async fn load_admission_state(
        &self,
    ) -> Result<(Vec<Engram>, Vec<(Uuid, RecallMetadata)>), OrmStoreError> {
        let (engrams, metadata, _) = self.load_with_row_ids().await?;
        Ok((engrams, metadata))
    }
}

impl OrmLoader {
    /// Same as `load_admission_state` but also returns the
    /// `engram_id → row_id` pairs so callers can prime the
    /// OrmPersistenceSink's cache. Skipping this prime would force the
    /// first observe_metadata_update per engram after boot to log a
    /// "row not found" miss (now that observe_metadata_update no
    /// longer scans the whole table).
    pub async fn load_with_row_ids(
        &self,
    ) -> Result<(Vec<Engram>, Vec<(Uuid, RecallMetadata)>, Vec<(Uuid, Uuid)>), OrmStoreError> {
        let engrams_with_ids = self.engram_store.find_all().await?; // bounded: her memory is held whole in RAM, so a start reads exactly what she will hold
        let metadata_with_ids = self.metadata_store.find_all().await?; // bounded: one row an engram read above
        let engrams: Vec<Engram> = engrams_with_ids.into_iter().map(|(_, e)| e).collect();
        let mut metadata: Vec<(Uuid, RecallMetadata)> = Vec::with_capacity(metadata_with_ids.len());
        let mut row_id_pairs: Vec<(Uuid, Uuid)> = Vec::with_capacity(metadata_with_ids.len());
        for (row_id, row) in metadata_with_ids {
            row_id_pairs.push((row.engram_id, row_id));
            metadata.push(row.into());
        }
        Ok((engrams, metadata, row_id_pairs))
    }
}

// ─── Tests ──────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cognition::engram::{AircMessageRef, EngramKind, EngramOrigin, TrustState};

    fn sample_engram(content: &str) -> Engram {
        Engram {
            context_id: None,
            id: Uuid::new_v4(),
            kind: EngramKind::Episodic,
            content: content.to_string(),
            origin: EngramOrigin::Airc(AircMessageRef {
                transport: "airc".to_string(),
                room_id: "general".to_string(),
                message_id: format!("msg-{}", Uuid::new_v4()),
                sender_id: "airc-test".to_string(),
                sent_at_ms: 1_000,
                received_at_ms: 1_000,
                content_hash: "sha256:test".to_string(),
                signature: "sig-test".to_string(),
                proof_refs: vec![],
                schema_version: "v1".to_string(),
                client_name: Some("test".to_string()),
            }),
            recall_keys: vec![],
            admitted_at_ms: 1_000,
            trust_state_at_admission: TrustState::ApprovedPeer,
            admission_trace_id: None,
        }
    }

    fn sample_metadata() -> RecallMetadata {
        RecallMetadata {
            salience: 0.5,
            access_count: 0,
            last_accessed_ms: 0,
            protected_until_ms: 0,
            last_decayed_ms: 1_000,
        }
    }

    /// What this catches: NoopSink does nothing (the safety net for
    /// substrate paths that don't want persistence).
    #[test]
    fn noop_sink_observes_silently() {
        let sink = NoopSink;
        sink.observe_admission(&sample_engram("noop"), sample_metadata());
        sink.observe_metadata_update(Uuid::new_v4(), sample_metadata());
        assert_eq!(sink.name(), "noop");
    }

    /// What this catches: RecordingSink buffers admissions in order
    /// and exposes them for assertion. Foundation for any test that
    /// needs to verify "admission produced a persistence observation."
    #[test]
    fn recording_sink_buffers_admissions_in_order() {
        let sink = RecordingSink::new();
        let a = sample_engram("alpha");
        let b = sample_engram("beta");
        sink.observe_admission(&a, sample_metadata());
        sink.observe_admission(&b, sample_metadata());
        let seen = sink.admissions_seen();
        assert_eq!(seen.len(), 2);
        assert_eq!(seen[0].0.id, a.id);
        assert_eq!(seen[1].0.id, b.id);
    }

    /// What this catches: RecordingSink buffers metadata updates
    /// separately from admissions.
    #[test]
    fn recording_sink_buffers_metadata_updates_separately() {
        let sink = RecordingSink::new();
        let engram_id = Uuid::new_v4();
        sink.observe_metadata_update(engram_id, sample_metadata());
        assert_eq!(sink.metadata_updates_seen().len(), 1);
        assert_eq!(sink.metadata_updates_seen()[0].0, engram_id);
        assert!(sink.admissions_seen().is_empty());
    }

    /// What this catches: **engrams survive process restart**. The
    /// proof point this whole multi-slice arc was building toward.
    ///
    /// Flow: build AdmissionState with OrmPersistenceSink against a
    /// real SQLite db; admit two engrams; wait for fire-and-forget
    /// writes to land; drop the AdmissionState (simulates restart);
    /// load engrams + metadata from disk via OrmLoader; build a
    /// fresh AdmissionState via `new_rehydrated`; verify recall sees
    /// the original engrams.
    ///
    /// When this test passes, the substrate's continual-learning
    /// property compounds across process boundaries for the first
    /// time. The "every pair-programming session starts amnesic"
    /// problem is structurally solved.
    #[tokio::test]
    async fn engrams_survive_process_restart_via_orm_persistence() {
        use crate::orm::adapter::StorageAdapter;
        use crate::orm::sqlite::SqliteAdapter;
        use crate::orm::OrmStore;
        use crate::cognition::admission_state::AdmissionState;
        use crate::cognition::recall_metadata::RecallMetadataRegistry;
        use crate::cognition::conversation::types::InboxMessage;

        // Set up SQLite + OrmStores + the production sink + loader.
        let tmp = tempfile::tempdir().expect("tempdir");
        let path = tmp.path().join("persona-home.sqlite");
        let adapter = SqliteAdapter::open(&path).await.expect("adapter open");
        let adapter: Arc<dyn StorageAdapter> = Arc::new(adapter);
        let engrams = Arc::new(OrmStore::<Engram>::new(Arc::clone(&adapter)).await.unwrap());
        let metadata = Arc::new(
            OrmStore::<EngramRecallMetadata>::new(Arc::clone(&adapter))
                .await
                .unwrap(),
        );
        let sink: Arc<dyn AdmissionPersistenceSink> =
            OrmPersistenceSink::arc(Arc::clone(&adapter), Arc::clone(&engrams), Arc::clone(&metadata));
        let loader = OrmLoader::new(Arc::clone(&engrams), Arc::clone(&metadata));

        // ── Lifetime 1: admit two engrams ─────────────────────────
        let original_engram_ids: Vec<Uuid> = {
            let registry = Arc::new(RecallMetadataRegistry::new());
            let state =
                AdmissionState::new_with_persistence(Arc::clone(&registry), Arc::clone(&sink));
            // Admit two distinct messages.
            let m1 = InboxMessage {
                id: Uuid::new_v4(),
                room_id: Uuid::new_v4(),
                sender_id: Uuid::new_v4(),
                sender_name: "operator".to_string(),
                sender_type: crate::cognition::conversation::types::SenderType::Human,
                content: "persistence proof engram alpha".to_string(),
                timestamp: 1_000,
                priority: 0.5,
                source_modality: None,
                voice_session_id: None,
            };
            let m2 = InboxMessage {
                id: Uuid::new_v4(),
                room_id: Uuid::new_v4(),
                sender_id: Uuid::new_v4(),
                sender_name: "operator".to_string(),
                sender_type: crate::cognition::conversation::types::SenderType::Human,
                content: "persistence proof engram beta".to_string(),
                timestamp: 2_000,
                priority: 0.5,
                source_modality: None,
                voice_session_id: None,
            };
            let d1 = state.admit(&m1, None).expect("admit m1");
            let d2 = state.admit(&m2, None).expect("admit m2");
            let id1 = match d1 {
                crate::cognition::engram::AdmissionDecision::Admit { engram, .. } => engram.id,
                other => panic!("expected Admit got {other:?}"),
            };
            let id2 = match d2 {
                crate::cognition::engram::AdmissionDecision::Admit { engram, .. } => engram.id,
                other => panic!("expected Admit got {other:?}"),
            };
            vec![id1, id2]
            // state dropped here — simulates process exit
        };

        // Wait for fire-and-forget writes to land. Yield until the
        // loader sees both engrams, capped to avoid runaway.
        let mut tries = 0;
        let (loaded_engrams, loaded_metadata) = loop {
            let (es, ms) = loader.load_admission_state().await.expect("load");
            if es.len() == 2 && ms.len() == 2 {
                break (es, ms);
            }
            tries += 1;
            if tries > 100 {
                panic!(
                    "writes never landed: engrams={} metadata={} after 100 yields",
                    es.len(),
                    ms.len()
                );
            }
            tokio::task::yield_now().await;
        };

        // ── Lifetime 2: rehydrate ─────────────────────────────────
        let registry2 = Arc::new(RecallMetadataRegistry::new());
        let state2 = AdmissionState::new_rehydrated(
            Arc::clone(&registry2),
            // Noop sink for the rehydrate-then-test path — the test
            // is asserting "what was on disk is now in memory", not
            // exercising another round-trip.
            NoopSink::arc(),
            loaded_engrams.clone(),
            loaded_metadata,
        );
        assert_eq!(state2.engram_count(), 2, "rehydrated 2 engrams");

        // Recall must see the originals.
        let scored = state2.recall_scored(10_000, 8);
        let scored_ids: std::collections::BTreeSet<Uuid> =
            scored.iter().map(|(e, _)| e.id).collect();
        let original_ids: std::collections::BTreeSet<Uuid> =
            original_engram_ids.iter().copied().collect();
        assert_eq!(
            scored_ids, original_ids,
            "recall after restart returns the originally-admitted engram ids"
        );
    }

    /// What this catches: the PORTABILITY invariant for a persona's
    /// context-keyed memory — "move the home, keep the self." A persona's
    /// `(token, engram_db)` lives in one home; its identity resolves from that
    /// home (airc-lib's `attach_as`), so moving the home to another node and
    /// re-spawning yields the same individual with the same memory. This proves
    /// the memory half locally: write an engram tagged with its room
    /// (contextId), drop the store (the home goes quiet / moves), re-open
    /// `OrmStore<Engram>` from the SAME path (spawn-from-the-moved-home), and
    /// confirm the engram returns with its room intact. This is the exact shape
    /// of the eventual cross-node M5⇄BigMama persona move. See
    /// docs/architecture/IDENTITY-SCOPE-PEER-LIVENESS-MODEL.md Part A.
    #[tokio::test]
    async fn engram_context_survives_home_reopen_portability_proof() {
        use crate::orm::adapter::StorageAdapter;
        use crate::orm::sqlite::SqliteAdapter;
        use crate::orm::OrmStore;

        let tmp = tempfile::tempdir().expect("tempdir");
        let path = tmp.path().join("engrams.sqlite");
        let room = Uuid::new_v4();

        // ── Lifetime 1: persona alive on "node A" — admit a room-keyed engram ──
        let engram_id = {
            let adapter = SqliteAdapter::open(&path).await.expect("adapter open");
            let adapter: Arc<dyn StorageAdapter> = Arc::new(adapter);
            let store = OrmStore::<Engram>::new(adapter).await.unwrap();

            let mut engram = sample_engram("portable memory");
            engram.context_id = Some(room);
            let id = engram.id;
            store.save(id, &engram).await.expect("save engram");
            id
            // store + adapter dropped here — the home goes quiet / moves nodes
        };

        // ── Lifetime 2: spawn from the SAME home on "node B" ──
        let adapter2 = SqliteAdapter::open(&path).await.expect("adapter open 2");
        let adapter2: Arc<dyn StorageAdapter> = Arc::new(adapter2);
        let store2 = OrmStore::<Engram>::new(adapter2).await.unwrap();

        let loaded = store2
            .find_by_id(engram_id)
            .await
            .expect("find_by_id")
            .expect("engram present after re-opening the moved home");
        assert_eq!(
            loaded.context_id,
            Some(room),
            "the engram's room (contextId) must survive the home move — \
             memory arrives keyed by the same conversation"
        );
        assert_eq!(loaded.content, "portable memory");
    }

    /// What this catches: OrmPersistenceSink + OrmLoader form a
    /// complete persistence cycle. Admission observation lands on
    /// disk via the OrmStore; the loader reads it back. The proof
    /// point of the production sink — when this passes, the
    /// AdmissionState wire-up has a working persistence rail to
    /// plug into.
    #[tokio::test]
    async fn orm_persistence_sink_writes_then_loader_reads_back() {
        use crate::orm::adapter::StorageAdapter;
        use crate::orm::sqlite::SqliteAdapter;
        use crate::orm::OrmStore;

        let tmp = tempfile::tempdir().expect("tempdir");
        let path = tmp.path().join("admission.sqlite");
        let adapter = SqliteAdapter::open(&path).await.expect("adapter open");
        let adapter: Arc<dyn StorageAdapter> = Arc::new(adapter);
        let engrams = Arc::new(OrmStore::<Engram>::new(Arc::clone(&adapter)).await.unwrap());
        let metadata = Arc::new(
            OrmStore::<EngramRecallMetadata>::new(Arc::clone(&adapter))
                .await
                .unwrap(),
        );

        let sink = OrmPersistenceSink::new(Arc::clone(&adapter), Arc::clone(&engrams), Arc::clone(&metadata));
        let engram = sample_engram("persist-me");
        let original_id = engram.id;
        sink.observe_admission(&engram, sample_metadata());

        // Fire-and-forget needs a moment for the spawned task to
        // complete its writes. Yield repeatedly until the load sees
        // the row, capped to avoid a runaway loop on real failure.
        let loader = OrmLoader::new(engrams, metadata);
        let mut tries = 0;
        loop {
            let (loaded_engrams, _) = loader.load_admission_state().await.unwrap();
            if !loaded_engrams.is_empty() {
                assert_eq!(loaded_engrams.len(), 1);
                assert_eq!(loaded_engrams[0].id, original_id);
                break;
            }
            tries += 1;
            if tries > 50 {
                panic!("spawned write never landed after 50 yields");
            }
            tokio::task::yield_now().await;
        }
    }

    /// What this catches (card 328b8ad8, item 3): a write completing out of order must not let `landed()` report done
    /// while an EARLIER write is still open — `open` is walked from its smallest number, and here #1 stays gated open
    /// while #2 completes. A counter of landings, or a set read in insertion order, would return early and let a
    /// forget commit under a metadata write still in flight.
    #[tokio::test]
    async fn landed_waits_for_the_earliest_open_write_when_a_later_one_completes_first() {
        use crate::orm::adapter::StorageAdapter;
        use crate::orm::sqlite::SqliteAdapter;
        use crate::orm::OrmStore;

        let tmp = tempfile::tempdir().expect("tempdir");
        let adapter: Arc<dyn StorageAdapter> =
            Arc::new(SqliteAdapter::open(&tmp.path().join("landed.sqlite")).await.expect("adapter open"));
        let engrams = Arc::new(OrmStore::<Engram>::new(Arc::clone(&adapter)).await.unwrap());
        let metadata = Arc::new(OrmStore::<EngramRecallMetadata>::new(Arc::clone(&adapter)).await.unwrap());
        let sink = OrmPersistenceSink::new(Arc::clone(&adapter), engrams, metadata);

        // Two writes, each gated on its own sender; the second is released first. #2's task signals through a third
        // channel when it has finished, so "released and done" is an event to await — not a guess about scheduling.
        let (tx1, rx1) = tokio::sync::oneshot::channel();
        let (tx2, rx2) = tokio::sync::oneshot::channel();
        let (done_tx, done_rx) = tokio::sync::oneshot::channel::<()>();
        sink.send(async move { let _ = rx1.await; }); // #1 — stays open until tx1 fires
        sink.send(async move {
            let _ = rx2.await;
            let _ = done_tx.send(());
        });

        tx2.send(()).expect("the second write's receiver is alive");
        done_rx.await.expect("#2's task signalled its own finish");

        // Decided without a clock (Cormac on #6675): with #1 still open and #2 finished, one poll of the pinned
        // landed() must find it pending — 100 ms of waiting would have proved nothing on a loaded machine.
        let landed = sink.landed();
        tokio::pin!(landed);
        assert!(futures::poll!(&mut landed).is_pending(), "landed() was ready while write #1 was still open — out-of-order completion ended it early");

        tx1.send(()).expect("the first write's receiver is alive");
        landed.await; // both writes have landed: the drain ends on the event itself, no clock decides it
    }

    /// What this catches (card 328b8ad8, item 1's boundary): a metadata row born AFTER its engram was forgotten — the
    /// orphan Fable found. remove() clears the engram→row cache before it drains in-flight writes, so an update
    /// observed for a forgotten id finds no mapping and issues nothing; this holds that: after a successful remove, a
    /// recall hit on the forgotten engram leaves both stores empty. (The race itself — a write spawned before the
    /// clear and run after the commit — is closed by the ordering in observe_metadata_update/remove, not by this test.)
    #[tokio::test]
    async fn a_forgotten_engram_gains_no_metadata_row_from_a_recall_hit_arriving_afterwards() {
        use crate::orm::adapter::StorageAdapter;
        use crate::orm::sqlite::SqliteAdapter;
        use crate::orm::OrmStore;

        let tmp = tempfile::tempdir().expect("tempdir");
        let adapter: Arc<dyn StorageAdapter> =
            Arc::new(SqliteAdapter::open(&tmp.path().join("forgotten.sqlite")).await.expect("adapter open"));
        let engrams = Arc::new(OrmStore::<Engram>::new(Arc::clone(&adapter)).await.unwrap());
        let metadata = Arc::new(OrmStore::<EngramRecallMetadata>::new(Arc::clone(&adapter)).await.unwrap());
        let sink = OrmPersistenceSink::new(Arc::clone(&adapter), Arc::clone(&engrams), Arc::clone(&metadata));

        let engram = sample_engram("remember-me-then-forget");
        sink.observe_admission(&engram, sample_metadata());
        sink.landed().await; // the admission's writes are on disk
        assert_eq!(metadata.find_all().await.unwrap().len(), 1, "the admission wrote its metadata row");

        sink.remove(&[engram.id]).await.expect("remove succeeds");
        sink.observe_metadata_update(engram.id, sample_metadata()); // a recall hit after the forget: no mapping, nothing issued
        sink.landed().await;

        assert!(metadata.find_all().await.unwrap().is_empty(), "the forgotten engram's metadata row stayed gone");
        assert!(engrams.find_all().await.unwrap().is_empty(), "and its engram row too");
    }

    /// What this catches (card 328b8ad8, Cormac on #6675): a remove cancelled before its commit — its future dropped
    /// while the drain or the commit is still ahead — must put the cleared mappings back. Without that: recall writes
    /// nothing for memories she still holds, and asking forget again finds no mappings, so the engram goes and its
    /// metadata row stays behind it — the orphan again. So here: a held write parks remove after its clear; one poll
    /// then drop stands in for the cancelled caller; release, ask again, and both stores end empty.
    #[tokio::test]
    async fn a_remove_dropped_before_its_commit_puts_the_mappings_back() {
        use crate::orm::adapter::StorageAdapter;
        use crate::orm::sqlite::SqliteAdapter;
        use crate::orm::OrmStore;

        let tmp = tempfile::tempdir().expect("tempdir");
        let adapter: Arc<dyn StorageAdapter> =
            Arc::new(SqliteAdapter::open(&tmp.path().join("dropped-remove.sqlite")).await.expect("adapter open"));
        let engrams = Arc::new(OrmStore::<Engram>::new(Arc::clone(&adapter)).await.unwrap());
        let metadata = Arc::new(OrmStore::<EngramRecallMetadata>::new(Arc::clone(&adapter)).await.unwrap());
        let sink = OrmPersistenceSink::new(Arc::clone(&adapter), Arc::clone(&engrams), Arc::clone(&metadata));

        let engram = sample_engram("held-then-forgotten");
        sink.observe_admission(&engram, sample_metadata());
        sink.landed().await; // the admission's writes are on disk: one engram, one metadata row, one mapping

        // A write held open parks remove after its clear, at the drain — where a cancelled caller's future dies.
        let (tx, rx) = tokio::sync::oneshot::channel();
        sink.send(async move { let _ = rx.await; });
        let ids = [engram.id]; // hoisted: the boxed future borrows the slice, so it must outlive the statement
        let mut removing = sink.remove(&ids); // async_trait already boxes it: drop() drops the future for sure
        assert!(futures::poll!(&mut removing).is_pending(), "remove parked at the drain with its write still held open");
        drop(removing); // the caller is cancelled mid-remove: the guard must put the mappings back

        tx.send(()).expect("the held write's receiver is alive");
        sink.remove(&[engram.id]).await.expect("asking again succeeds — the mappings were restored, so both deletes issue");

        assert!(metadata.find_all().await.unwrap().is_empty(), "the metadata row went with its engram, not behind it");
        assert!(engrams.find_all().await.unwrap().is_empty(), "and the engram itself");
    }
}
