//! System Resources — CPU, memory, and system-wide resource monitoring.
//!
//! Follows the same architecture as gpu/:
//!   - Core types with ts-rs for TypeScript generation
//!   - Singleton monitor with cached readings
//!   - IPC module in modules/system_resources.rs
//!
//! Two monitoring systems:
//!   - `SystemResourceMonitor` — on-demand snapshots (request/response via IPC)
//!   - `MemoryPressureMonitor` — autonomous loop, watch channel, pressure-driven
//!
//! Uses the `sysinfo` crate for cross-platform (macOS/Linux/Windows) monitoring.

pub mod absence_watch;
pub mod airc_worktree_pool;
pub mod bounded_command;
pub mod cargo_discovery;
pub mod child_class;
pub mod citizen_workspace_pool;
pub mod concurrency;
pub mod confinement;
pub mod dev_worktree_pool;
pub mod disk_eviction;
pub mod disk_pressure;
pub mod disk_relief;
pub mod disk_reporters;
pub mod drives;
pub mod eye_reaper;
pub mod fd_gauge;
pub mod fd_pressure;
pub mod hands_lease;
pub mod hardware_profile;
pub mod harness_archive;
pub mod memory_pressure;
pub mod monitor;
pub mod ports;
pub mod power_assertion;
pub mod process_anomaly;
pub mod process_tree;
pub mod rotation_log_pool;
pub mod sustained;
pub mod swap_activity;

pub use concurrency::local_inference_capacity;

pub use disk_eviction::{
    cargo_target_budget_bytes, serving_active_artifacts, serving_tier_capacity_bytes,
    ActiveArtifactSet, CargoTargetPool, NvmeServingTierPool, DEFAULT_CARGO_TARGET_BUDGET_BYTES,
};
pub use disk_pressure::{
    is_disk_gate_closed, DiskPathReport, DiskPressureLevel, DiskPressureMonitor,
    DiskPressureSnapshot, DiskReporter,
};
pub use disk_reporters::{
    install_tracked_dirs, standard_tracked_dirs, tracked_dir, DiskUsageScanner, TrackedDir,
    CARGO_TARGET_CLASSES,
};
pub use memory_pressure::{
    current_available_bytes, is_memory_gate_closed, MemoryBudgetAllocation, MemoryBudgetSnapshot,
    MemoryBudgetSpec, MemoryPressureMonitor, MemoryPriority, MemoryReporter, ModuleMemoryReport,
    PressureLevel, PressureSnapshot,
};
pub use monitor::{
    CpuStats, MemoryStats, ProcessStats, SystemResourceMonitor, SystemResourceSnapshot, TopProcess,
};
pub use rotation_log_pool::RotationLogPool;
