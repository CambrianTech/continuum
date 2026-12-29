use super::*;
use crate::identity::is_uuid_shape;
use std::sync::atomic::{AtomicU64, Ordering};
use tokio::sync::Notify;

// Adapter builders interpolate field/table identifiers. The generic API accepts
// names, not SQL expressions: otherwise a public-table projection or filter
// could subquery a protected collection. Values remain ordinary bound data.
pub(super) fn require_identifier(name: &str) -> Result<(), String> {
    let mut bytes = name.bytes();
    if !bytes
        .next()
        .is_some_and(|b| b.is_ascii_alphabetic() || b == b'_')
        || !bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_')
    {
        return Err("invalid storage identifier: expected letters, digits, and underscores".into());
    }
    Ok(())
}

pub(super) fn require_field_name(name: &str) -> Result<(), String> {
    for segment in name.split('.') {
        require_identifier(segment)?;
    }
    Ok(())
}

pub(super) fn require_query_fields(
    filter: &Option<HashMap<String, FieldFilter>>,
    sort: &Option<Vec<SortSpec>>,
    select: &Option<Vec<String>>,
) -> Result<(), String> {
    for name in filter.iter().flat_map(|fields| fields.keys()) {
        require_field_name(name)?;
    }
    for clause in sort.iter().flatten() {
        require_field_name(&clause.field)?;
    }
    for name in select.iter().flatten() {
        require_field_name(name)?;
    }
    Ok(())
}

pub(super) fn require_record_fields(data: &Value) -> Result<(), String> {
    if let Some(fields) = data.as_object() {
        for name in fields.keys() {
            require_identifier(name)?;
        }
    }
    Ok(())
}

/// Private substrate records are reachable only through their owning command.
/// Match adapter table naming so camelCase aliases cannot bypass the gate.
pub(super) fn require_public_collection(collection: &str) -> Result<(), String> {
    require_identifier(collection)?;
    let table = crate::orm::adapter::naming::to_table_name(collection);
    if let Some(owner) = crate::orm::entity::ProtectedCollection::find(&table) {
        return Err(format!(
            "protected collection: use {}",
            owner.owning_command
        ));
    }
    Ok(())
}

// ============================================================================
// Paginated Query State
// ============================================================================
/// Paginated query state - server-side cursor management
/// Advantage over TypeScript: no IPC per page, just in-memory state
#[derive(Debug)]
pub(super) struct PaginatedQueryState {
    // NOTE: query_id is NOT stored here - it's the DashMap key
    pub(super) db_path: String,
    pub(super) collection: String,
    pub(super) filter: Option<std::collections::HashMap<String, FieldFilter>>,
    pub(super) sort: Option<Vec<crate::orm::query::SortSpec>>,
    pub(super) page_size: usize,
    /// Exact row count from the open-time COUNT(*). Only populated when the
    /// caller passed `count_exact: true`; otherwise 0 means "not requested",
    /// which is the default behavior (QW#2 — skip the full-table scan when
    /// the caller only needs has_more, which is derived from LIMIT N+1).
    pub(super) total_count: u64,
    pub(super) current_page: usize,
    /// Cursor: last ID from previous page for efficient keyset pagination
    pub(super) cursor_id: Option<String>,
    pub(super) has_more: bool,
    /// Creation time for future TTL-based cleanup of stale queries
    #[allow(dead_code)]
    pub(super) created_at: std::time::Instant,
}

// ============================================================================
// In-Flight Result Bytes (ONE-BUDGET claim pattern)
// ============================================================================
/// Byte-weighted admission for in-flight query results: a caller claims an estimated result size before materializing, reconciles to the measured bytes after, and releases any over-claim immediately. Excess callers wait on the pool rather than being refused — bounded concurrency, not dropped work.
///
/// The pool is sized from measurement, never a local constant: it is the host's available RAM as published by the memory pressure monitor (the authority's probe). Until a real reading has been published (tests, boot), the gate stays open and claims carry zero; the first reading sizes it for good. Each handle learns its own high-water bytes-per-row from what actually materialized, so a bounded estimate is `rows × learned` capped at the pool; an unbounded (full-scan) query claims up to the whole pool until one of the handle's settled scans measures it, and is then capped at that measured total-bytes high-water.
///
/// Cheaply cloneable: clones share one pool (the Arc), so a handler task can hold its own claim against the state's gate without moving it.
#[derive(Default, Clone)]
pub(super) struct InFlightBytes {
    inner: Arc<InFlightInner>,
}

struct InFlightInner {
    /// Bytes currently claimed by in-flight results (what the pool has handed out).
    held: AtomicU64,
    /// The pool's size in bytes; 0 until a memory reading publishes it (gate open).
    budget: AtomicU64,
    /// Wakes waiters when a claim releases bytes.
    wake: Notify,
    /// handle -> high-water bytes-per-row learned from measured results.
    per_row: DashMap<String, u64>,
    /// handle -> high-water of total result BYTES a settled full scan actually took; caps later unbounded claims on that handle to measured size (never a local guess).
    total_hw: DashMap<String, u64>,
}

impl Default for InFlightInner {
    fn default() -> Self {
        Self {
            held: AtomicU64::new(0),
            budget: AtomicU64::new(0),
            wake: Notify::new(),
            per_row: DashMap::new(),
            total_hw: DashMap::new(),
        }
    }
}

/// A claim on the gate for one in-flight result. Releases its remaining share when dropped; an early [`InFlightBytes::settle`] has already released any over-claim (the delta).
pub(super) struct ResultClaim {
    gate: Arc<InFlightInner>,
    held: u64,
    /// True when this claim was taken for a query with no row bound (a full scan). Only settled full scans install the total-bytes high-water that caps later unbounded claims — a bounded page says nothing about what an unbounded scan takes.
    unbounded: bool,
}

impl InFlightBytes {
    /// A gate that takes its size from the memory pressure monitor's published reading.
    pub(super) fn new() -> Self {
        Self::default()
    }

    /// A gate sized from a fixed pool (test-only): its size comes in as input, never a local guess.
    #[cfg(test)]
    pub(super) fn with_budget(bytes: u64) -> Self {
        let gate = Self::new();
        gate.inner.budget.store(bytes, Ordering::Release);
        gate
    }

    /// Bytes currently claimed by in-flight results (test-only readout).
    #[cfg(test)]
    pub(super) fn in_flight(&self) -> u64 {
        self.inner.in_flight()
    }

    /// Claim `rows` worth of result bytes for `handle`, before materializing. Waits while in-flight plus this claim would exceed the measured pool; excess callers queue rather than being refused. A zero estimate (no reading published yet, or nothing to bound) passes without touching the pool.
    pub(super) async fn claim(&self, handle: &str, rows: Option<u64>) -> ResultClaim {
        let est = self.inner.estimate(handle, rows);
        if est == 0 {
            return ResultClaim { gate: self.inner.clone(), held: 0, unbounded: rows.is_none() };
        }
        loop {
            // Arm the waiter before re-checking: a release that lands in between already notified it (Notify wakes every pending `notified()` future), and one that landed earlier is caught by the check.
            let wait = self.inner.wake.notified();
            if self.inner.try_claim(est) {
                return ResultClaim { gate: self.inner.clone(), held: est, unbounded: rows.is_none() };
            }
            wait.await;
        }
    }

    /// Reconcile a settled result for `handle`: learn this handle's row high-water from what actually materialized (and its total-bytes high-water when the query was an unbounded full scan), and release any over-claim (the delta) now. The claim keeps holding the rest until it drops.
    pub(super) fn settle(&self, claim: &mut ResultClaim, handle: &str, actual_bytes: u64, actual_rows: usize) {
        if actual_rows > 0 {
            // High-water only: a row that grows later must never shrink the gate's view of this handle.
            let per_row = (actual_bytes + actual_rows as u64 - 1) / (actual_rows as u64); // ceil division, so no measured byte goes unaccounted
            self.inner.per_row.entry(handle.to_string()).and_modify(|learned| if per_row > *learned { *learned = per_row }).or_insert(per_row);
        }
        // Only a settled full scan measures what this handle's results take without a caller limit: install/raise its total-bytes high-water, so later unbounded claims are capped to measured size. A bounded page — empty or not — never installs it (a zero or tiny high-water would admit full scans for free).
        if claim.unbounded && actual_bytes > 0 {
            self.inner.total_hw.entry(handle.to_string()).and_modify(|hw| if actual_bytes > *hw { *hw = actual_bytes }).or_insert(actual_bytes);
        }
        let excess = claim.held.saturating_sub(actual_bytes);
        if excess > 0 {
            self.inner.release(excess);
            claim.held -= excess; // held ≥ excess by construction: the delta was cut from this claim's own share
        }
    }

    /// Measured bytes of a payload about to leave a handler — what in-flight accounting has to cover (materialization + JSON serialization). Serialized straight into a counting sink: the payload is measured without materializing a throwaway buffer on top of what IPC already carries.
    pub(super) fn value_bytes(value: &impl Serialize) -> u64 {
        let mut len = ByteLen(0);
        match serde_json::to_writer(&mut len, value) { // boundary: counts the exact bytes this payload will carry across the command-result IPC envelope
            Ok(()) => len.0 as u64,
            // a `Value` never fails to serialize; any other shape that does is an under-claim (the gate errs toward the caller, not a crash)
            Err(_) => 0,
        }
    }
}

/// A length-accumulating write sink: serialization flows through it and only the byte count survives.
struct ByteLen(usize);

impl std::io::Write for ByteLen {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0 += buf.len();
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl InFlightInner {
    #[cfg(test)]
    fn in_flight(&self) -> u64 {
        self.held.load(Ordering::Acquire)
    }

    /// What this query claims before it runs: `rows × learned bytes-per-row` for a bounded query on a handle with a measured history; otherwise (unbounded, or no row learning yet) the handle's measured total-bytes high-water — installed only by its own settled full scans. A first touch with no measurement at all still claims up to the whole pool: admitting it on a smaller guess would be an under-claim that overflows the budget, and that one-shot claim collapses to measured size as soon as one of the handle's scans settles. Capping unbounded queries by what they actually take — instead of letting each hold the whole pool — is what keeps small learned queries from queueing behind full scans (the head-of-line failure the old count-based gate had).
    fn estimate(&self, handle: &str, rows: Option<u64>) -> u64 {
        let budget = self.resolve_budget();
        if budget == 0 {
            return 0; // no reading published yet: the gate is open until one arrives
        }
        match (rows, self.per_row.get(handle)) {
            (Some(rows), Some(learned)) => rows.saturating_mul(*learned.value()).min(budget),
            _ => match self.total_hw.get(handle) {
                Some(hw) => (*hw).min(budget), // capped at the pool: a measured result larger than it stays bounded by what the gate can hand out
                None => budget,
            },
        }
    }

    /// The first published memory reading sizes the pool from measurement — the host's available RAM as read by the authority's probe. Returns the budget in force (0 while no real reading has arrived).
    fn resolve_budget(&self) -> u64 {
        if self.budget.load(Ordering::Acquire) > 0 {
            return self.budget.load(Ordering::Acquire);
        }
        if let Some(mut rx) = continuum_kernel::system_resources::MemoryPressureMonitor::subscribe_published() {
            let reading = rx.borrow_and_update();
            // A zero is a probe with nothing to report, not a machine with no RAM: stay open until a real number arrives.
            if reading.available_bytes > 0 {
                self.budget.store(reading.available_bytes, Ordering::Release);
            }
        }
        self.budget.load(Ordering::Acquire)
    }

    /// Reserve `est` bytes against the pool; true only when the reservation was made — in-flight plus this claim fits under the pool.
    fn try_claim(&self, est: u64) -> bool {
        let mut current = self.held.load(Ordering::Acquire);
        loop {
            if current.saturating_add(est) <= self.budget.load(Ordering::Acquire) {
                match self.held.compare_exchange_weak(current, current.saturating_add(est), Ordering::AcqRel, Ordering::Acquire) {
                    Ok(_) => return true,
                    Err(actual) => current = actual,
                }
            } else {
                return false;
            }
        }
    }

    /// Give bytes back to the pool and wake anyone waiting on them. Only ever called with a share this gate handed out, so `held` cannot underflow.
    fn release(&self, bytes: u64) {
        self.held.fetch_sub(bytes, Ordering::AcqRel);
        self.wake.notify_waiters();
    }
}

impl Drop for ResultClaim {
    fn drop(&mut self) {
        if self.held > 0 {
            self.gate.release(self.held);
        }
    }
}

/// The node's recall embedder, asked for each time vectors are to be stored: a node whose embedding model arrives after
/// boot answers with it from then on. Opening the model is the engine's, so the boot supplies the question.
pub type RecallEmbedder = fn() -> futures::future::BoxFuture<'static, Arc<dyn continuum_embedding::EmbeddingProvider>>;

/// DataState holds the storage substrate shared between the [`DataModule`]
/// (its `ServiceModule` shell) and the typed `data/*` commands in
/// `commands/data/*`. Both capture the same `Arc<DataState>` — the
/// CodeState/CodeModule convention — so a migrated command drives the exact
/// state the module owns. Database path comes from each request.
///
/// Adapter-agnostic: connection string determines which adapter is used.
/// - File paths or `:memory:` → SqliteAdapter (worker thread with mpsc)
///
/// NOTE: SqliteAdapter is internally thread-safe via mpsc channels.
pub struct DataState {
    /// Asked at each backfill, never once at boot.
    pub(super) recall_embedder: RecallEmbedder,
    /// Adapter cache: connection_string -> initialized adapter (polymorphic)
    /// Lazy initialization per unique connection string
    pub(crate) adapters: DashMap<String, Arc<dyn StorageAdapter>>,
    /// Caller handle -> resolved connection string, pinned at FIRST resolution. An opened store keeps its file: `resolve_handle` reads process env (`HOME` for `"main"`), and a test's HomeGuard pins those vars mid-run — re-reading them per call would move the ensure from one database to an empty other under a live store ("no such table", card e29b2b80).
    pub(super) handle_bindings: DashMap<String, String>,
    /// Mutex only used during adapter initialization (one-time setup)
    pub(super) init_lock: Mutex<()>,
    /// Each resolved backend/collection owns a detachable corpus cell.
    pub(super) vector_cache: crate::runtime::shared_compute::SharedCompute,
    /// Paginated query state: queryId -> per-cursor mutex.
    ///
    /// Server-side cursor management for efficient pagination. The
    /// per-cursor `tokio::sync::Mutex` serializes concurrent
    /// `query-next` / `query-close` calls on the SAME cursor — the
    /// read-then-async-then-write pattern in `handle_query_next` would
    /// otherwise race when N personas (or a retrying single persona)
    /// call next on the same handle concurrently, causing every
    /// caller to read the same page snapshot and produce duplicate
    /// page-1 reads.
    ///
    /// Per Joel 2026-05-30: "Each persona exists in its own threads."
    /// Independent cursors stay parallel (DashMap's per-shard locking
    /// preserves the lock-free read path for different cursor ids);
    /// only same-cursor concurrent activity is serialized, which is
    /// the minimum required for cursor-state correctness.
    pub(super) paginated_queries: DashMap<String, Arc<tokio::sync::Mutex<PaginatedQueryState>>>,
    /// Module context for inter-module communication (event bus, shared compute)
    /// Set during initialize(), used to publish data change events
    pub(crate) context: RwLock<Option<Arc<ModuleContext>>>,
    /// Active migration handle for status/pause/verify (lightweight, lock-free)
    pub(super) active_migration: Mutex<Option<MigrationHandle>>,
    /// Pre-cutover connection string (for rollback)
    pub(super) previous_connection: Mutex<Option<String>>,
    /// Byte-weighted admission for in-flight query results (ONE-BUDGET claim pattern): bounds peak heap across every handle on this state — main plus each persona DB — by the bytes actually claimed, not a count of queries. The pool is measured host headroom; excess callers wait rather than being refused.
    pub(super) query_gate: InFlightBytes,
}

impl DataState {
    pub fn new(recall_embedder: RecallEmbedder) -> Self {
        Self {
            recall_embedder,
            adapters: DashMap::new(),
            handle_bindings: DashMap::new(),
            init_lock: Mutex::new(()),
            vector_cache: crate::runtime::shared_compute::SharedCompute::new(),
            paginated_queries: DashMap::new(),
            context: RwLock::new(None),
            active_migration: Mutex::new(None),
            previous_connection: Mutex::new(None),
            query_gate: InFlightBytes::new(),
        }
    }

    /// Publish a data change event to the message bus.
    /// Events follow pattern: data:{collection}:{action}
    /// Actions: created, updated, deleted, batch
    pub(super) fn publish_event(&self, collection: &str, action: &str, payload: serde_json::Value) {
        let ctx_guard = self.context.read().unwrap_or_else(|e| e.into_inner()); // unwrap_or_else: a poisoned read still holds its last context; recover it rather than drop the work
        if let Some(ctx) = ctx_guard.as_ref() {
            let event_name = format!("data:{}:{}", collection, action);
            ctx.bus.publish_async_only(&event_name, payload);
        }
    }

    /// Log a slow query to the module's dedicated log file.
    /// Only logs if duration exceeds threshold (50ms).
    pub(super) fn log_slow_query(&self, operation: &str, collection: &str, duration_ms: u128) {
        if duration_ms < 50 {
            return;
        }
        let ctx_guard = self.context.read().unwrap_or_else(|e| e.into_inner()); // unwrap_or_else: a poisoned read still holds its last context; recover it rather than drop the work
        if let Some(ctx) = ctx_guard.as_ref() {
            let logger = ctx.logger("data");
            logger.timing_with_meta(
                operation,
                duration_ms as u64,
                &format!("collection={}", collection),
            );
        }
    }

    /// Resolve a caller-supplied HANDLE to the backend connection string.
    ///
    /// Callers pass opaque handles across the IPC boundary — they never
    /// construct URLs, filenames, or any other backend-specific identifier.
    /// This function is the ONLY place in the codebase that maps
    /// handle → connection string; downstream adapter selection in
    /// `get_adapter` then routes by the resolved string's shape.
    ///
    /// Resolution rules:
    /// - `"main"` — primary database. Uses `DATABASE_URL` env when set
    ///   (a SQLite path); otherwise
    ///   defaults to a local SQLite file at
    ///   `$HOME/.continuum/database/main.db`.
    /// - `"@persona:<slug>"` — per-persona long-term memory DB. Resolves
    ///   to `$HOME/.continuum/personas/<slug>/data/longterm.db` on the
    ///   host. Mac Option B requires this — TS in container builds
    ///   container-rooted paths (`/root/...`) that the native core on
    ///   host can't open; the sentinel lets each side resolve to its
    ///   own filesystem view of the shared `~/.continuum` mount.
    /// - `"@metrics"` — telemetry SQLite. Resolves to
    ///   `$HOME/.continuum/metrics/metrics.sqlite` on the host. Same
    ///   Mac Option B rationale.
    /// - `"@node"` — machine-local SQLite ownership state under the native continuum home;
    ///   never follows the shared DATABASE_URL backend.
    /// - 36-char UUID shape — per-persona database (UUID-keyed variant).
    ///   Maps to `$HOME/.continuum/personas/<uuid>/longterm.db`. Kept
    ///   for back-compat with callers using UUIDs as identity.
    /// - Starts with a filesystem path —
    ///   legacy passthrough. Logged at WARN so remaining leak sites show
    ///   up in the next audit. Will be removed once every caller migrates.
    ///
    /// This keeps the abstraction enforced at the caller boundary: SQL,
    /// URLs, and filenames simply do not exist in the caller's language.
    /// `$HOME` remains the explicit home override; otherwise the native home
    /// directory is used (including Windows launches without a shell's HOME).
    pub(super) fn resolve_handle(&self, handle: &str) -> Result<String, String> {
        // An opened store keeps its file (cards e29b2b80/b52c14ed/20b8245a): the first successful resolution is pinned to this state, and every later call — adapter pool, vector corpus, cache invalidation — reuses that binding. `resolve_handle` reads process env (`HOME` for `"main"`), and tests pin those vars mid-run (HomeGuard) — re-reading per call would land the ensure on one database and the next batch on an empty other ("no such table: chat_arrivals"). A FAILED resolution is not pinned: it retries next time. The pin lives in the resolver itself so no site can bypass it (card 20b8245a).
        if let Some(pinned) = self.handle_bindings.get(handle) {
            return Ok(pinned.value().clone());
        }
        let resolved = Self::resolve_node_or_backend(handle, crate::paths::continuum_home, ||
            Self::resolve_handle_with(handle, |key| std::env::var(key).ok(), dirs::home_dir))?;
        // Stored copy: insert takes ownership and this call returns `resolved`.
        let binding = resolved.clone();
        self.handle_bindings.insert(handle.to_string(), binding);
        Ok(resolved)
    }

    pub(super) fn resolve_node_or_backend(
        handle: &str,
        node_home: impl FnOnce() -> Result<PathBuf, String>,
        backend: impl FnOnce() -> Result<String, String>,
    ) -> Result<String, String> {
        if handle == "@node" {
            // Local filesystem ownership never follows a remote DATABASE_URL.
            // The existing node-home policy also provides isolated test homes.
            return node_home()?.join("database/node.db")
                .into_os_string().into_string()
                .map_err(|_| "node database path is not valid UTF-8".to_string());
        }
        backend()
    }

    /// Keep environment access at the resolution boundary so all local handle
    /// families share one home policy, independently of the launching shell.
    pub(super) fn resolve_handle_with(
        handle: &str,
        env: impl Fn(&str) -> Option<String>,
        native_home: impl FnOnce() -> Option<PathBuf>,
    ) -> Result<String, String> {
        // Lazy: configured backends and legacy paths do not need a home lookup.
        let resolve_home = || {
            if let Some(home) = env("HOME") {
                return Ok(home);
            }
            native_home()
                .ok_or_else(|| format!("resolve_handle('{handle}'): home directory unavailable"))?
                .into_os_string()
                .into_string()
                .map_err(|_| {
                    format!("resolve_handle('{handle}'): home directory is not valid UTF-8")
                })
        };

        // Main DB sentinel — honors DATABASE_URL env, falls back to SQLite.
        if handle == "main" {
            if let Some(url) = env("DATABASE_URL") {
                if !url.is_empty() {
                    return Ok(url);
                }
            }
            let home = resolve_home()?;
            return Ok(format!("{}/.continuum/database/main.db", home));
        }

        // Per-CITIZEN slug-shape sentinel: @persona:<slug> / @agent:<slug> /
        // @human:<slug>. Slug matches the on-disk dir under
        // $HOME/.continuum/<bucket>/. First-class citizenship (Joel 2026-07-25):
        // an external coding agent and a human get the SAME per-citizen
        // longterm store a persona has, so the `/continuum:memory` skill gives
        // an agent durable, own-dir memory (the amnesia fix). One resolution
        // rule, three buckets. Mac Option B fix — the sentinel lets each side
        // resolve to its own filesystem view of the shared `~/.continuum` mount.
        for (sentinel, bucket) in [
            ("@persona:", "personas"),
            ("@agent:", "agents"),
            ("@human:", "humans"),
        ] {
            if let Some(slug) = handle.strip_prefix(sentinel) {
                if slug.is_empty() {
                    return Err(format!("resolve_handle('{sentinel}'): empty slug"));
                }
                // Defensive: slug must be a single path segment — no escapes.
                if slug.contains('/') || slug.contains('\\') || slug.contains("..") {
                    return Err(format!(
                        "resolve_handle('{sentinel}{slug}'): slug must be a single path segment"
                    ));
                }
                let home = resolve_home()?;
                return Ok(format!(
                    "{home}/.continuum/{bucket}/{slug}/data/longterm.db"
                ));
            }
        }

        // Telemetry SQLite sentinel.
        if handle == "@metrics" {
            let home = resolve_home()?;
            return Ok(format!("{}/.continuum/metrics/metrics.sqlite", home));
        }

        // Per-persona UUID shape: 8-4-4-4-12 hex chars with hyphens (36 total).
        // Safe to check without crate parsing — the shape is unambiguous.
        if is_uuid_shape(handle) {
            let home = resolve_home()?;
            return Ok(format!(
                "{}/.continuum/personas/{}/longterm.db",
                home, handle
            ));
        }

        // Legacy passthrough — log so we can hunt remaining callers.
        if handle.starts_with('/')
            || handle.starts_with('.')
            || handle.contains(".db")
        {
            log_info!(
                "data",
                "resolve_handle",
                "LEGACY connection string at IPC boundary: {} — caller should pass a handle ('main', '@persona:<slug>', '@metrics', or persona UUID)",
                handle
            );
            return Ok(handle.to_string());
        }

        Err(format!(
            "Unknown database handle: '{}'. Valid handles are 'main', '@persona:<slug>', \
             '@metrics', or a persona UUID. Custom backends must be opened via data/open (future).",
            handle
        ))
    }


}



// Command param structs for the remaining legacy arms (still dbPath-shaped).
// The migrated CRUD commands (data/create|read|update|delete) carry their own
// clean `handle`-based params in `commands/data/*.rs`.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct QueryParams {
    pub(super) db_path: String,
    pub(super) collection: String,
    #[serde(default)]
    pub(super) filter: Option<std::collections::HashMap<String, FieldFilter>>,
    #[serde(default)]
    pub(super) sort: Option<Vec<crate::orm::query::SortSpec>>,
    #[serde(default)]
    pub(super) limit: Option<usize>,
    #[serde(default)]
    pub(super) offset: Option<usize>,
    #[serde(default)]
    pub(super) select: Option<Vec<String>>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct QueryWithJoinParams {
    pub(super) db_path: String,
    pub(super) collection: String,
    #[serde(default)]
    pub(super) filter: Option<std::collections::HashMap<String, FieldFilter>>,
    #[serde(default)]
    pub(super) sort: Option<Vec<crate::orm::query::SortSpec>>,
    #[serde(default)]
    pub(super) limit: Option<usize>,
    #[serde(default)]
    pub(super) offset: Option<usize>,
    #[serde(default)]
    pub(super) joins: Option<Vec<crate::orm::query::JoinSpec>>,
    #[serde(default)]
    pub(super) select: Option<Vec<String>>,
}

// Vector command params (collection/search/index/backfill/stats) moved to their
// typed command files under `commands/vector/*.rs`; the DataState methods they
// call take plain args (handle, collection, …). The `default_k`/`default_true`/
// `default_batch_size` serde helpers moved with them.

// ============================================================================
// Paginated Query Params
// ============================================================================
pub(super) fn default_page_size() -> usize {
    100
}

/// Open paginated query params
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct QueryOpenParams {
    pub(super) db_path: String,
    pub(super) collection: String,
    #[serde(default)]
    pub(super) filter: Option<std::collections::HashMap<String, FieldFilter>>,
    #[serde(default)]
    pub(super) sort: Option<Vec<crate::orm::query::SortSpec>>,
    #[serde(default = "default_page_size")]
    pub(super) page_size: usize,
    /// Opt in to a SELECT COUNT(*) at open time so callers that show
    /// "X of N" displays get an exact total. Default false: skip the scan
    /// (a ~1M-row chat_messages table no longer pays a full-table cost on
    /// every scrollback open). When false the response carries
    /// `totalCount: 0` as the "not requested" sentinel — `hasMore` is
    /// always authoritative regardless and is derived from the LIMIT N+1
    /// probe in `handle_query_next`.
    #[serde(default)]
    pub(super) count_exact: bool,
}

/// Get next page params.
///
/// The cursor id reaches this handler one of two ways:
/// - Legacy flat `queryId` string field on the params body (what TS
///   consumers send today and will keep sending through the migration
///   window).
/// - Kernel-level `handle: HandleRef` on the [`CommandRequest`]
///   envelope (the canonical post-PR #1486 shape — minted by
///   `data/query-open` via `CommandResponse::with_handle`).
///
/// `resolve_query_cursor_id` walks the envelope first, falls back to
/// the legacy field, and fails loud when neither is present so a
/// caller who simply forgot the cursor sees a typed error instead of
/// silently no-op'ing.
#[derive(Debug, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub(super) struct QueryNextParams {
    #[serde(default)]
    pub(super) query_id: Option<String>,
}

/// Close query params. Same dual-shape contract as
/// [`QueryNextParams`] — see its docs for the legacy/envelope handoff.
#[derive(Debug, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub(super) struct QueryCloseParams {
    #[serde(default)]
    pub(super) query_id: Option<String>,
}

/// The canonical type tag for cursor handles minted by `data/query-open`.
/// Lives here so cross-module callers can match on it without depending
/// on string magic.
pub(super) const QUERY_CURSOR_TYPE_TAG: &str = "data::QueryCursor";

/// The canonical owner string for handles this module mints. Matches
/// the module's `name` in `ModuleConfig`. Centralized so a future rename
/// of the module name is a single edit.
pub(super) const DATA_MODULE_OWNER: &str = "data";

/// Response payload shape for `data/query-open`. Lives in a typed struct
/// so the typed envelope can flatten it cleanly — the legacy wire shape
/// nests every field under a `data:` key, so we preserve that here.
#[derive(Debug, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub(super) struct QueryOpenResponseShape {
    /// Nested for back-compat with the pre-envelope wire shape that
    /// TS consumers currently parse as `response.data.queryId`. New
    /// consumers should read the kernel-level `handle` instead.
    pub(super) data: QueryOpenInner,
}

/// Inner payload — the historical fields the cursor returns at open
/// time. `query_id` stays for back-compat (it's the same UUID stringly
/// rendered as the `handle.id`); new consumers thread the handle.
#[derive(Debug, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub(super) struct QueryOpenInner {
    pub(super) query_id: String,
    pub(super) collection: String,
    pub(super) total_count: u64,
    pub(super) page_size: usize,
    pub(super) has_more: bool,
}

// ============================================================================
// Tests
// ============================================================================
#[cfg(test)]
mod in_flight_tests {
    use super::*;

    #[tokio::test]
    async fn a_claim_holds_its_share_until_settled_then_releases_the_delta() {
        let gate = InFlightBytes::with_budget(1000);
        let mut claim = gate.claim("main", Some(4)).await; // unlearned handle: claims the whole pool
        assert_eq!(gate.in_flight(), 1000);
        gate.settle(&mut claim, "main", 400, 8); // measured 400 bytes over 8 rows -> releases the 600-byte delta now
        assert_eq!(gate.in_flight(), 400);
        drop(claim);
        assert_eq!(gate.in_flight(), 0);
    }

    #[tokio::test]
    async fn learned_row_sizes_cap_the_claim_below_the_pool() {
        let gate = InFlightBytes::with_budget(10_000);
        let mut first = gate.claim("h", Some(5)).await; // unlearned: the whole pool
        gate.settle(&mut first, "h", 2000, 4); // learns 500 bytes/row (high-water)
        drop(first);
        let _second = gate.claim("h", Some(10)).await; // 10 rows × 500 learned
        assert_eq!(gate.in_flight(), 5000);
    }

    #[tokio::test]
    async fn a_later_claim_waits_while_the_pool_is_held_and_proceeds_on_release() {
        let gate = InFlightBytes::with_budget(1000);
        let (started, mut started_rx) = tokio::sync::oneshot::channel::<()>();
        let gate_for_waiter = gate.clone(); // clones share one pool: the other task's claim still sees this hold
        let waiter = tokio::spawn(async move {
            let claim = gate_for_waiter.claim("b", None).await; // unlearned: needs the whole pool
            let _ = started.send(());
            claim
        });
        let holder = gate.claim("a", Some(2)).await; // holds the whole pool first
        tokio::task::yield_now().await;
        assert!(started_rx.try_recv().is_err(), "the waiter must queue while the pool is held, not be refused");
        drop(holder); // releases -> wakes the waiter
        let _ = waiter.await.expect("waiter task: a panicked claim is a test failure");
    }

    #[tokio::test]
    async fn only_a_settled_full_scan_caps_later_unbounded_claims() {
        let gate = InFlightBytes::with_budget(10_000);
        // A bounded page, however small or empty, says nothing about a full scan: no cap.
        let mut paged = gate.claim("h", Some(4)).await; // unlearned handle: the whole pool
        gate.settle(&mut paged, "h", 800, 2); // learns 400 bytes/row only — a bounded result never installs the total cap
        drop(paged);
        let still_whole = gate.claim("h", None).await; // h has no full-scan measurement yet: the whole pool
        assert_eq!(gate.in_flight(), 10_000);
        drop(still_whole);
        // A settled full scan installs the cap for everyone after.
        let mut scan = gate.claim("h", None).await;
        gate.settle(&mut scan, "h", 3_000, 12); // measured: this handle's results take 3_000 bytes unbounded
        drop(scan);
        let _capped = gate.claim("h", None).await; // later full scans claim the measured 3_000, not the whole pool — small learned queries are no longer queued behind them
        assert_eq!(gate.in_flight(), 3_000);
    }

    #[tokio::test]
    async fn an_empty_full_scan_installs_no_cap() {
        let gate = InFlightBytes::with_budget(10_000);
        let mut scan = gate.claim("h", None).await; // unlearned handle: the whole pool
        assert_eq!(gate.in_flight(), 10_000);
        gate.settle(&mut scan, "h", 0, 0); // empty result: nothing measured (a zero high-water would admit every later full scan for free)
        drop(scan);
        let _again = gate.claim("h", None).await; // still a first-touch handle: the whole pool until something real is measured
        assert_eq!(gate.in_flight(), 10_000);
    }

    #[tokio::test]
    async fn under_claiming_holds_only_what_was_claimed() {
        let gate = InFlightBytes::with_budget(1000);
        let mut first = gate.claim("h", Some(5)).await; // unlearned: the whole pool
        gate.settle(&mut first, "h", 900, 3); // measured under the claim: delta released now
        assert_eq!(gate.in_flight(), 900);
        let (started, mut started_rx) = tokio::sync::oneshot::channel::<()>();
        let gate_for_waiter = gate.clone(); // clones share one pool: the other task's claim still sees this hold
        let waiter = tokio::spawn(async move {
            let claim = gate_for_waiter.claim("k", Some(1)).await; // unlearned handle k wants the whole pool -> queues behind h's remaining share
            let _ = started.send(());
            claim
        });
        tokio::task::yield_now().await;
        assert!(started_rx.try_recv().is_err(), "k must queue while h still holds 900 of the 1000-byte pool, not be refused");
        drop(first); // h's result leaves scope: releases its remaining share
        let _claim = waiter.await.expect("waiter task: a panicked claim is a test failure");
        assert_eq!(gate.in_flight(), 1000); // k admitted with the whole pool once h released
    }
}
