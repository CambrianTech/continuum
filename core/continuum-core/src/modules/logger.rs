//! LoggerModule — Absorbs the standalone logger worker into the unified runtime.
//!
//! High-performance log file management with:
//! - Batched flushing (every 250ms or 200 messages)
//! - Per-category rate limiting (100 msg/sec default)
//! - File handle caching (files stay open)
//! - Auto-recovery if log files deleted
//! - Per-file locking (no global contention)
//! - Global sender for clog_* macros (non-blocking)
//!
//! Commands:
//! - log/write: Write log entry to file
//! - log/ping: Health check with stats
//!
//! Usage from Rust code:
//! ```rust
//! use crate::clog_info;
//! clog_info!("Session started");  // Non-blocking, routes to modules/voice.log
//! ```
//!
//! Migration from: workers/logger (222 lines main.rs + 4 modules)

use crate::runtime::{CommandResult, ModuleConfig, ModuleContext, ModulePriority, ServiceModule};
use crate::sdk_codegen::DynCommand;
use crate::routing::capped_appender::{CappedAppender, MAX_LOG_BYTES};
use async_trait::async_trait;
use chrono::{SecondsFormat, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::any::Any;
use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use parking_lot::Mutex;
use std::sync::{mpsc, Arc, OnceLock};
use std::thread;
use std::time::{Duration, Instant};
use ts_rs::TS;

// ============================================================================
// Global Logger Sender — For clog_* Macros
// ============================================================================

/// Global sender for clog_* macros. Set by LoggerModule::new().
/// A send never blocks: the queue is bounded in bytes where an entry is admitted.
static GLOBAL_LOG_SENDER: OnceLock<mpsc::Sender<WriteLogPayload>> = OnceLock::new();

/// Bytes of log text queued and not yet written. The queue holds at most one log file's worth
/// ([`MAX_LOG_BYTES`], the kernel's one decided log bound): past it a line from [`enqueue_log`] is dropped, never
/// waited for.
static QUEUED_BYTES: AtomicU64 = AtomicU64::new(0);

fn text_bytes(payload: &WriteLogPayload) -> u64 {
    (payload.category.len() + payload.component.len() + payload.message.len()) as u64
}

/// The log queue's admission gate: is the queue accepting, and how many entries are in
/// it, in ONE word.
///
/// Depth is distinct from `LoggerCommandState::pending_writes`, which counts entries the
/// writer has already WRITTEN and not yet flushed. Both are needed to answer "is this
/// module drained": one covers the channel, the other the file buffers, and a stop that
/// checked only the second would flush an empty buffer and report success while entries
/// were still queued behind it. `SyncSender` exposes no length, so depth is counted
/// rather than inferred.
///
/// This was a separate `ADMITTING` bool beside a separate counter, which is the race the
/// turn gate had just been fixed for — check admission, close lands, drain reads zero,
/// reservation increments a queue whose writer is being joined. It is the SAME type as
/// the turn gate now, so the invariant has one implementation instead of two that must be
/// kept agreeing.
static QUEUE: crate::runtime::AdmissionGate = crate::runtime::AdmissionGate::new();

/// Stop accepting new log entries. Returns whether THIS call closed admission.
pub fn close_log_admission() -> bool {
    QUEUE.close()
}

/// Entries sitting in the channel right now. Read by the drain phase of shutdown.
pub fn queued_log_entries() -> u64 {
    QUEUE.in_flight()
}

/// The WRITER's release: one entry has left the channel AND been written.
///
/// Paired with the `forget` in the enqueue path — the producer hands the count to the
/// writer, and the writer gives it back only after the write, so an entry being written
/// is still in flight and a drain waiting on zero cannot race the write it is waiting for.
fn release_queued_entry(payload: &WriteLogPayload) {
    QUEUED_BYTES.fetch_sub(text_bytes(payload), Ordering::Relaxed);
    // Constructing a permit to drop it would be clearer, but `Permit` borrows the gate and
    // exists only to be RAII; the writer's release is a plain decrement of the same word.
    QUEUE.release_one();
}

/// THE ONLY WAY INTO THE LOG QUEUE. Returns whether the entry was accepted.
///
/// One choke point on purpose: the depth was first counted inside `queue_log`, and
/// `log/write` and `log/write-batch` send straight down `state.log_tx`, so two of the
/// three producers were invisible and the drain would call the module quiet with entries
/// still queued behind it. Anything that can enqueue must come through here, or the
/// counter is decoration.
pub fn enqueue_log_blocking(
    sender: &mpsc::Sender<WriteLogPayload>,
    payload: WriteLogPayload,
) -> Result<(), mpsc::SendError<WriteLogPayload>> {
    // The BLOCKING form, for `log/write`, whose caller is waiting on a result and must
    // not have its entry silently dropped when the queue is full. Same counter, same
    // rule — count only what the channel accepted.
    // ADMISSION AND RESERVATION ARE ONE STEP. Checking a flag and then incrementing a
    // separate counter lets a close land between them: the drain reads zero, declares the
    // module quiet, and this entry then joins a queue whose writer is being joined.
    //
    // Reserved BEFORE the send, too: the writer runs concurrently, so an entry published
    // before its count lands can be popped and decremented first, underflowing the depth
    // and making the drain wait forever.
    // ADMISSION AND RESERVATION ARE ONE STEP. Checking a flag and then incrementing a
    // separate counter lets a close land between them: the drain reads zero, declares the
    // module quiet, and this entry then joins a queue whose writer is being joined.
    let Some(permit) = QUEUE.admit() else {
        return Err(mpsc::SendError(payload));
    };
    let bytes = text_bytes(&payload);
    QUEUED_BYTES.fetch_add(bytes, Ordering::Relaxed);
    if let Err(e) = sender.send(payload) {
        QUEUED_BYTES.fetch_sub(bytes, Ordering::Relaxed);
        return Err(e); // permit drops here: the entry was never queued, so release it
    }
    // The entry is now the WRITER's to release, not ours — it stays counted until the
    // writer has written it. `forget` transfers that ownership; dropping here would
    // uncount an entry that is still in the channel.
    std::mem::forget(permit);
    Ok(())
}

pub fn enqueue_log(sender: &mpsc::Sender<WriteLogPayload>, payload: WriteLogPayload) -> bool {
    // Counted only on a SUCCESSFUL send: a dropped entry was never queued, and counting
    // it leaves a depth that never returns to zero and a drain that can never complete.
    // Same single-step admission+reservation as the blocking form, for the same reason.
    let Some(permit) = QUEUE.admit() else {
        return false;
    };
    let bytes = text_bytes(&payload);
    if QUEUED_BYTES.load(Ordering::Relaxed).saturating_add(bytes) > MAX_LOG_BYTES {
        return false; // permit drops: the queue is full, so it was never queued
    }
    QUEUED_BYTES.fetch_add(bytes, Ordering::Relaxed);
    if sender.send(payload).is_ok() {
        std::mem::forget(permit); // handed to the writer; see the blocking form
        true
    } else {
        QUEUED_BYTES.fetch_sub(bytes, Ordering::Relaxed);
        false // permit drops: the writer ended, so it was never queued
    }
}

/// Is the in-process file-log sink up? `logging::clog_layer` consults this BEFORE
/// formatting a clog_*/log_* event's message, so lines fired before the LoggerModule
/// exists are dropped at zero formatting cost.
#[inline]
pub fn log_sink_ready() -> bool {
    GLOBAL_LOG_SENDER.get().is_some()
}

/// Queue a log entry for async writing (called by `logging::clog_layer` for the clog_*/log_* macros).
/// Never blocks: an entry past the queue's byte bound is dropped.
/// If LoggerModule not yet initialized, message is dropped.
#[inline]
pub fn queue_log(category: &str, level: LogLevel, component: &str, message: &str) {
    if let Some(sender) = GLOBAL_LOG_SENDER.get() {
        let payload = WriteLogPayload {
            category: category.to_string(),
            level,
            component: component.to_string(),
            message: message.to_string(),
            args: None,
        };
        // If channel full, message dropped - NEVER blocks caller
        let _ = enqueue_log(sender, payload);
    }
    // If GLOBAL_LOG_SENDER not set, silently drop (LoggerModule not initialized yet)
}

// ============================================================================
// Types (matches legacy worker's messages.rs)
// ============================================================================

/// Log levels matching TypeScript LogLevel type.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, TS, schemars::JsonSchema)]
#[ts(export, export_to = "../../../protocol/typescript/logger/LogLevel.ts")]
#[serde(rename_all = "lowercase")]
pub enum LogLevel {
    Debug,
    Info,
    Warn,
    Error,
}

impl std::fmt::Display for LogLevel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LogLevel::Debug => write!(f, "debug"),
            LogLevel::Info => write!(f, "info"),
            LogLevel::Warn => write!(f, "warn"),
            LogLevel::Error => write!(f, "error"),
        }
    }
}

/// Payload for log/write requests. Shared between the `log/write` command
/// (params) and the in-process `queue_log`/`clog_*` macro path.
#[derive(Debug, Clone, Serialize, Deserialize, TS, schemars::JsonSchema)]
#[ts(
    export,
    export_to = "../../../protocol/typescript/logger/WriteLogPayload.ts"
)]
#[serde(rename_all = "camelCase")]
pub struct WriteLogPayload {
    pub category: String,
    pub level: LogLevel,
    pub component: String,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    #[ts(type = "any", optional)]
    pub args: Option<Value>,
}

// The `log/*` result types (WriteLogResult, WriteLogBatchPayload/Result,
// LoggerPingResult) live with their commands under `commands/log/` — they are
// pure command wire types with no other consumer in the module.

// ============================================================================
// Rate Limiter (from legacy rate_limiter.rs)
// ============================================================================

/// Per-category rate state
struct CategoryRate {
    count: u32,
    dropped: u32,
    window_start: Instant,
    limit: u32,
}

/// Result of checking rate limit
enum RateDecision {
    Allow,
    Drop,
    BurstEnded(u32),
}

/// Rate limiter for log categories
struct RateLimiter {
    categories: HashMap<String, CategoryRate>,
    default_limit: u32,
    window_duration: Duration,
}

impl RateLimiter {
    fn new(default_limit: u32) -> Self {
        Self {
            categories: HashMap::new(),
            default_limit,
            window_duration: Duration::from_secs(1),
        }
    }

    fn check(&mut self, category: &str) -> RateDecision {
        let now = Instant::now();
        let default_limit = self.default_limit;
        let window = self.window_duration;

        let state = self
            .categories
            .entry(category.to_string())
            .or_insert_with(|| CategoryRate {
                count: 0,
                dropped: 0,
                window_start: now,
                limit: default_limit,
            });

        // Check if window has elapsed
        if now.duration_since(state.window_start) >= window {
            let prev_dropped = state.dropped;
            state.count = 1;
            state.dropped = 0;
            state.window_start = now;

            if prev_dropped > 0 {
                return RateDecision::BurstEnded(prev_dropped);
            }
            return RateDecision::Allow;
        }

        if state.limit == 0 {
            state.count += 1;
            return RateDecision::Allow;
        }

        if state.count < state.limit {
            state.count += 1;
            RateDecision::Allow
        } else {
            state.dropped += 1;
            RateDecision::Drop
        }
    }
}

// ============================================================================
// File Manager (from legacy file_manager.rs)
// ============================================================================

/// One category's open log: where it is, and the writer that bounds it.
pub struct OpenLog {
    path: PathBuf,
    file: Mutex<CappedAppender>,
}

type LockedFile = Arc<OpenLog>;
type FileCache = Arc<Mutex<HashMap<String, LockedFile>>>;

/// Resolve category to proper log path based on concern hierarchy.
///
/// Categories follow a structured naming convention:
/// - `system/{component}` → .continuum/jtag/logs/system/{component}.log
/// - `modules/{module}` → .continuum/jtag/logs/modules/{module}.log
/// - `personas/{uniqueId}/{subsystem}` → .continuum/personas/{uniqueId}/logs/{subsystem}.log
/// - `sentinels/{handle}/{stream}` → .continuum/jtag/logs/system/sentinels/{handle}/{stream}.log
/// - `daemons/{name}` → .continuum/jtag/logs/system/daemons/{name}.log
/// - Anything else → .continuum/jtag/logs/system/{category}.log (legacy fallback)
fn resolve_log_path(category: &str, log_dir: &str, continuum_root: &Path) -> PathBuf {
    let parts: Vec<&str> = category.split('/').collect();

    match parts.as_slice() {
        // personas/{uniqueId}/{subsystem} → $HOME/.continuum/personas/{uniqueId}/logs/{subsystem}.log
        ["personas", unique_id, subsystem] => {
            continuum_root.join(format!("personas/{unique_id}/logs/{subsystem}.log"))
        }
        // personas/{uniqueId} → $HOME/.continuum/personas/{uniqueId}/logs/general.log
        ["personas", unique_id] => {
            continuum_root.join(format!("personas/{unique_id}/logs/general.log"))
        }
        // sentinels/{handle}/{stream} → {log_dir}/sentinels/{handle}/{stream}.log
        ["sentinels", handle, stream] => {
            PathBuf::from(log_dir).join(format!("sentinels/{handle}/{stream}.log"))
        }
        // sentinels/{handle} → {log_dir}/sentinels/{handle}/execution.log
        ["sentinels", handle] => {
            PathBuf::from(log_dir).join(format!("sentinels/{handle}/execution.log"))
        }
        // modules/{module} → {log_dir}/modules/{module}.log
        ["modules", module] => PathBuf::from(log_dir).join(format!("modules/{module}.log")),
        // daemons/{name} → {log_dir}/daemons/{name}.log
        ["daemons", name] => PathBuf::from(log_dir).join(format!("daemons/{name}.log")),
        // system/{component} → {log_dir}/{component}.log
        ["system", component] => PathBuf::from(log_dir).join(format!("{component}.log")),
        // Legacy/fallback: put in system dir with category as filename
        _ => {
            // Replace slashes with underscores for legacy categories
            let safe_name = category.replace('/', "_");
            PathBuf::from(log_dir).join(format!("{safe_name}.log"))
        }
    }
}

/// The open logs of this process's logger, for the disk pool that evicts the rest.
static OPEN_LOGS: OnceLock<FileCache> = OnceLock::new();

/// Delete a module log unless the logger has it open: checked and deleted under the logger's own lock, so no
/// log is opened between the two.
pub fn evict_unless_open(path: &Path) -> crate::paging::filesystem_tier_pool::Removal {
    use crate::paging::filesystem_tier_pool::Removal;
    let Some(open) = OPEN_LOGS.get() else {
        return Removal::Protected; // no logger yet: whether a log is in use is not known
    };
    let open = open.lock();
    if open.values().any(|log| log.path == path) {
        return Removal::Protected;
    }
    std::fs::remove_file(path).into()
}

/// The category's open file, opened with its header the first time this process writes it. The kernel's
/// [`CappedAppender`] owns the bound, counting bytes as they are written: no stat per line.
fn open_log(payload: &WriteLogPayload, path: &Path, timestamp: &str, file_cache: &FileCache) -> std::io::Result<LockedFile> {
    let mut cache = file_cache.lock();
    if let Some(open) = cache.get(&payload.category) {
        return Ok(Arc::clone(open));
    }
    let (Some(dir), Some(name)) = (path.parent(), path.file_name().and_then(|name| name.to_str())) else {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, format!("{} names no log file", path.display())));
    };
    let mut file = CappedAppender::new(dir, name)?;
    file.write_all(header(payload, timestamp).as_bytes())?;
    let open = Arc::new(OpenLog { path: path.to_path_buf(), file: Mutex::new(file) });
    cache.insert(payload.category.clone(), Arc::clone(&open));
    Ok(open)
}

fn write_log_message(payload: &WriteLogPayload, log_dir: &str, continuum_root: &Path, file_cache: &FileCache) -> std::io::Result<()> {
    let path = resolve_log_path(&payload.category, log_dir, continuum_root);
    let timestamp = Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true);
    let open = open_log(payload, &path, &timestamp, file_cache)?;
    let mut file = open.file.lock();
    file.write_all(format_log_entry(payload, &timestamp).as_bytes())
}

fn header(payload: &WriteLogPayload, timestamp: &str) -> String {
    format!(
        "=== {} ({}) pid {} started {timestamp}; lines are: [RUST] [timestamp] [LEVEL] component: message [args]\n",
        payload.component,
        payload.category,
        std::process::id()
    )
}

fn format_log_entry(payload: &WriteLogPayload, timestamp: &str) -> String {
    let base = format!(
        "[RUST] [{}] [{}] {}: {}",
        timestamp,
        payload.level.to_string().to_uppercase(),
        payload.component,
        payload.message
    );

    if let Some(args) = &payload.args {
        format!("{base} {args}\n")
    } else {
        format!("{base}\n")
    }
}

/// Failures the writer could not report, counted so a STOP can.
///
/// The writer thread runs with nowhere to return an error to, so a failed write or flush
/// was printed to stderr and dropped. That is defensible while the process runs — a log
/// line is not worth killing a node over — and indefensible at shutdown, where the module
/// then returned `Ok(())` and the receipt said `Clean` over writes that never landed.
///
/// PER-INSTANCE, not a global. As a `static` it could not be tested: driving a real write
/// failure would have left the count non-zero for the whole test binary, so every later
/// `shutdown()` would report a dirty stop. That is the third time in this rail that a
/// process-wide global was the reason a test had to be fake rather than the reason it was
/// hard — see `AdmissionGate` and `ShutdownOperation`.
pub type WriteFailures = Arc<AtomicU64>;

/// Whether a stop may be reported clean, given what this module failed to write.
///
/// Pure, and separate from `shutdown` so it can be tested against a real failure count
/// without constructing a module around env vars. The decision is the load-bearing part:
/// with only a fully completed stop supporting durability, a module that cannot confirm
/// its content reached disk must fail the stop rather than let the CLI's exit code claim
/// the citizens' logs are safe.
/// WRITE AND LATCH: attempt one log write and record the failure if it does not land.
///
/// One operation, shared by the writer thread and by tests, because a test that performs
/// the latch ITSELF proves only that a counter can be incremented — not that production
/// increments it. Deleting the production increments would have left the earlier version
/// of the logger regression green. Astra's discriminator, and she was right.
fn write_and_latch(
    payload: &WriteLogPayload,
    log_dir: &str,
    continuum_root: &Path,
    file_cache: &FileCache,
    failures: &WriteFailures,
) -> bool {
    match write_log_message(payload, log_dir, continuum_root, file_cache) {
        Ok(_) => true,
        Err(e) => {
            let failed = failures.fetch_add(1, Ordering::Relaxed) + 1;
            // Said at the 1st, 2nd, 4th, 8th... failure: a full disk wrote 206,581 of these lines to the disk that
            // was full (the M5, 2026-12-17).
            if failed.is_power_of_two() {
                eprintln!("❌ LoggerModule write error ({failed} so far): {e}");
            }
            false
        }
    }
}

fn stop_outcome(failures: u64) -> Result<(), String> {
    if failures > 0 {
        return Err(format!(
            "{failures} log write(s)/flush(es) failed in this process — some log content              did not reach disk"
        ));
    }
    Ok(())
}

fn flush_all(file_cache: &FileCache, failures: &WriteFailures) {
    let handles: Vec<LockedFile> = {
        let cache = file_cache.lock();
        cache.values().cloned().collect()
    };

    for locked_file in handles {
        let mut file = locked_file.file.lock();
        // A flush that failed at shutdown is the whole reason `shutdown` exists for this
        // module. Swallowing it here and returning Ok() above made the receipt claim
        // durability for content still sitting in a buffer that never reached disk.
        if let Err(e) = file.flush() {
            failures.fetch_add(1, Ordering::Relaxed);
            eprintln!("❌ LoggerModule flush error: {e}");
        }
    }
}

// ============================================================================
// LoggerModule — ServiceModule Implementation
// ============================================================================

pub struct LoggerModule {
    log_dir: String,
    /// Shared state the `log/*` commands operate over (queue sender, open-file
    /// cache, lifetime counters). The writer thread holds its own clones captured
    /// at construction; this is the surface the commands read/write.
    state: Arc<LoggerCommandState>,
}

/// State shared by every `log/*` command — the queue sender (writes), the
/// open-file cache (ping's active-category count), and the lifetime counters.
/// Built once in [`LoggerModule::new`] and handed to each command via
/// [`crate::commands::log::command_objects`].
pub struct LoggerCommandState {
    pub log_tx: mpsc::Sender<WriteLogPayload>,
    pub file_cache: FileCache,
    pub started_at: Instant,
    pub requests_processed: AtomicU64,
    pub pending_writes: Arc<AtomicU64>,
    /// Writes and flushes this module could not complete. Non-zero means some log content
    /// is gone, and a stop must not be reported as clean.
    pub write_failures: WriteFailures,
}

#[cfg(test)]
impl LoggerCommandState {
    /// Build a standalone state backed by a throwaway bounded channel for
    /// command-level tests. Returns the receiver so the test can assert what was
    /// enqueued (and keeps it alive so `send` succeeds).
    pub(crate) fn new_for_test() -> (Arc<Self>, mpsc::Receiver<WriteLogPayload>) {
        let (log_tx, rx) = mpsc::channel::<WriteLogPayload>();
        let state = Arc::new(Self {
            log_tx,
            file_cache: Arc::new(Mutex::new(HashMap::new())),
            started_at: Instant::now(),
            requests_processed: AtomicU64::new(0),
            pending_writes: Arc::new(AtomicU64::new(0)),
            write_failures: Arc::new(AtomicU64::new(0)),
        });
        (state, rx)
    }
}

impl LoggerModule {
    /// Build a module around an existing state, so a test can drive the REAL `shutdown`
    /// over a failure count it produced through the real write path. `new()` reads env
    /// vars and spawns a writer thread; a test needs neither, and needs the state it can
    /// see.
    #[cfg(test)]
    pub(crate) fn with_state(state: Arc<LoggerCommandState>) -> Self {
        Self {
            log_dir: String::new(),
            state,
        }
    }

    pub fn new() -> Self {
        let continuum_root = crate::paths::continuum_root();

        let log_dir = match std::env::var("JTAG_LOG_DIR") {
            Ok(dir) => dir,
            Err(_) => continuum_root.join("jtag").join("logs").join("system").to_string_lossy().to_string(),
        };

        let file_cache: FileCache = Arc::new(Mutex::new(HashMap::new()));
        let _ = OPEN_LOGS.set(Arc::clone(&file_cache)); // a second logger (a test's) leaves the first in place
        let pending_writes = Arc::new(AtomicU64::new(0));
        let write_failures: WriteFailures = Arc::new(AtomicU64::new(0));

        // The queue never blocks a producer: it is bounded in bytes where an entry is admitted ([`enqueue_log`]).
        let (log_tx, log_rx) = mpsc::channel::<WriteLogPayload>();

        // Set global sender for clog_* macros (if not already set)
        let _ = GLOBAL_LOG_SENDER.set(log_tx.clone());

        // Spawn dedicated writer thread (same architecture as legacy worker)
        let writer_file_cache = file_cache.clone();
        let writer_log_dir = log_dir.clone();
        let writer_continuum_root = continuum_root.clone();
        let writer_pending = pending_writes.clone();
        let writer_failures = write_failures.clone();

        thread::spawn(move || {
            let mut pending: usize = 0;
            let mut limiter = RateLimiter::new(100);

            let process_payload =
                |payload: &WriteLogPayload, limiter: &mut RateLimiter, pending: &mut usize| {
                    match limiter.check(&payload.category) {
                        RateDecision::Allow => {
                            write_and_latch(
                                payload,
                                &writer_log_dir,
                                &writer_continuum_root,
                                &writer_file_cache,
                                &writer_failures,
                            );
                            *pending += 1;
                        }
                        RateDecision::Drop => {}
                        RateDecision::BurstEnded(dropped) => {
                            let warning = WriteLogPayload {
                                category: payload.category.clone(),
                                level: LogLevel::Warn,
                                component: "RateLimiter".to_string(),
                                message: format!(
                                    "Rate limit: dropped {} messages from '{}' (>100/sec)",
                                    dropped, payload.category
                                ),
                                args: None,
                            };
                            // Counted like every other write. It is the rate-limit
                            // warning — the line that explains why other lines are
                            // missing — so losing it silently is the one loss that also
                            // erases the evidence of the losses.
                            write_and_latch(
                                &warning,
                                &writer_log_dir,
                                &writer_continuum_root,
                                &writer_file_cache,
                                &writer_failures,
                            );
                            write_and_latch(
                                payload,
                                &writer_log_dir,
                                &writer_continuum_root,
                                &writer_file_cache,
                                &writer_failures,
                            );
                            *pending += 2;
                        }
                    }
                };

            // Each burst is written as it arrives and flushed when the queue empties: no timer, no batch size.
            while let Ok(payload) = log_rx.recv() {
                // Released AFTER the write, not on receipt: an entry popped off the channel and still being
                // written is in flight, and a drain that stopped waiting at the pop would race the write.
                process_payload(&payload, &mut limiter, &mut pending);
                release_queued_entry(&payload);
                while let Ok(payload) = log_rx.try_recv() {
                    process_payload(&payload, &mut limiter, &mut pending);
                    release_queued_entry(&payload);
                    writer_pending.store(pending as u64, Ordering::Relaxed);
                }
                flush_all(&writer_file_cache, &writer_failures);
                writer_pending.store(0, Ordering::Relaxed);
                pending = 0;
            }
        });

        let state = Arc::new(LoggerCommandState {
            log_tx,
            file_cache,
            started_at: Instant::now(),
            requests_processed: AtomicU64::new(0),
            pending_writes,
            write_failures,
        });

        Self { log_dir, state }
    }
}

impl Default for LoggerModule {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl ServiceModule for LoggerModule {
    fn config(&self) -> ModuleConfig {
        ModuleConfig {
            name: "logger",
            priority: ModulePriority::Background,
            command_prefixes: &["log/"],
            event_subscriptions: &[],
            needs_dedicated_thread: false, // Writer thread is internal
            max_concurrency: 0,
            tick_interval: None,
        }
    }

    async fn initialize(&self, _ctx: &ModuleContext) -> Result<(), String> {
        // Ensure log directory exists
        std::fs::create_dir_all(&self.log_dir).map_err(|e| format!("Failed to create log dir: {e}"))?;
        Ok(())
    }

    async fn handle_command(&self, command: &str, _params: Value) -> Result<CommandResult, String> {
        // Migrated to the typed registry (`commands/log/{write,write_batch,ping}.rs`).
        // The legacy string-match surface is retired; fail loud rather than silently
        // route a stale name (per Joel's never-swallow rule).
        Err(format!(
            "logger command surface is migrated to the typed registry; '{command}' has no legacy handler"
        ))
    }

    fn commands(&self) -> Vec<Arc<dyn DynCommand>> {
        crate::commands::log::command_objects(self.state.clone())
    }

    /// Wait for the log queue to empty, bounded.
    ///
    /// The first real implementation of the drain contract, and it is here because the
    /// loss is concrete: `queue_log` hands entries to a writer THREAD, and `shutdown`
    /// only ever flushed the open files. Anything still in the channel when the core
    /// stopped was never written and never counted — including, on a bad stop, the log
    /// lines explaining why it was stopping.
    ///
    /// Polls rather than signals: the writer is a plain `std::thread` on a blocking
    /// `recv`, so there is no async completion to await. Returning the residual count rather than an error is what lets
    /// the receipt say how many lines were lost instead of only that some were.
    async fn drain(&self) -> Result<u32, String> {
        // CLOSE ADMISSION FIRST. Waiting for the depth to reach zero while producers are
        // still free to enqueue measures a moment, not a drain — the count can be zero
        // and one `clog_*` later be one again, with the writer already joined.
        close_log_admission();
        const POLL: std::time::Duration = std::time::Duration::from_millis(25);
        // Bounded strictly inside the runtime's 2s phase bound, so the deadline that
        // fires is this one — with a count — rather than the outer timeout, which
        // produces no number at all.
        const BUDGET: std::time::Duration = std::time::Duration::from_millis(1_500);
        let deadline = std::time::Instant::now() + BUDGET;
        while std::time::Instant::now() < deadline {
            if queued_log_entries() == 0 && self.state.pending_writes.load(Ordering::Relaxed) == 0 {
                return Ok(0);
            }
            tokio::time::sleep(POLL).await;
        }
        // Both halves count: entries still in the channel, plus writes the writer has
        // made but not flushed. A drain that reported only the channel would call a
        // module drained while its file buffers still held lines.
        let left = queued_log_entries() + self.state.pending_writes.load(Ordering::Relaxed);
        Ok(left.min(u32::MAX as u64) as u32)
    }

    async fn shutdown(&self) -> Result<(), String> {
        // Flush any pending writes
        flush_all(&self.state.file_cache, &self.state.write_failures);
        // AND SAY SO IF ANY OF IT FAILED. Returning Ok() here made the receipt report
        // `Clean` for a module whose writes and flushes had been failing all along — the
        // errors went to stderr, which on a stopping node is nobody. A module that cannot
        // confirm its content reached disk must not let the stop be called durable.
        stop_outcome(self.state.write_failures.load(Ordering::Relaxed))
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

#[cfg(test)]
mod tests;
