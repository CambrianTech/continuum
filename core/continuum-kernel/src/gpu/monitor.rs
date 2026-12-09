//! GPU/memory monitor — adapter trait per platform.
//!
//! Per §12 of docs/architecture/PERSONA-CONTEXT-PAGING.md: the
//! current `GpuMemoryManager` is the symptom of an anti-pattern —
//! one struct with `#[cfg]` branches, each platform doing different
//! (and uneven) things. The Metal path returns
//! `recommendedMaxWorkingSetSize` (a static lifetime hint, NOT live
//! free memory); pressure is computed from internal accounting only;
//! a video game grabbing VRAM doesn't register.
//!
//! This module defines the right shape: a `GpuMonitor` trait per
//! platform. Each implementation talks to its platform's actual
//! monitoring API. The `PagingPolicy` (and the existing
//! `GpuMemoryManager` once retrofitted) holds an `Arc<dyn GpuMonitor>`
//! and never branches on platform.
//!
//! Phase 2.0 ships:
//!   - The trait
//!   - `MockMonitor` (test-only) for unit testing the policy without a real GPU
//!
//! There is NO CpuMonitor / no-GPU fallback adapter: GPU acceleration is
//! required (`detect_gpu()` hard-fails without it, #980), and a CPU stand-in
//! would only mask a missing device with silently-wrong numbers — turning a
//! GPU build "all CPU again" without anyone noticing. Absent device → fail
//! loud at the seam, never substitute.
//!
//! Phase 2.0a (follow-up):
//!   - `MetalMonitor` via IOReport FFI (the actual fix for the
//!     macbook monitoring bug that motivated §12). Requires a small
//!     IOReport FFI shim — not in any maintained crate.
//!   - `NvidiaMonitor` via NVML (`nvml-wrapper` crate)
//!   - `VulkanMonitor` via VK_EXT_memory_budget for cross-vendor

use serde::{Deserialize, Serialize};
use std::sync::Arc;
use tokio::sync::watch;
use ts_rs::TS;

/// Live, fast-to-read memory + utilization signals for the policy.
/// Each implementation talks to its platform's actual monitoring API.
/// The trait normalizes the shape so the policy doesn't care which
/// platform produced the signals.
/// Whether the GPU draws on its own memory or shares the host's.
///
/// Detected from the platform (Metal's `hasUnifiedMemory`), never inferred from the
/// OS — an Intel Mac with a discrete AMD card runs macOS and is NOT unified, so a
/// `cfg!(target_os = "macos")` guard would be wrong on real hardware.
///
/// This used to live inside `metal_monitor` as a private sampling detail, on the
/// stated assumption that "production callers should use the trait methods, which
/// abstract the mode away". That assumption held for pressure (a ratio is a ratio)
/// and broke for the ResourceGovernor, which must know whether VRAM and RAM are two
/// pools or one before it can hand out bytes of either — see
/// [`UnifiedMemoryPool`](crate::resources::UnifiedMemoryPool).
/// One probe tick's memory reading: free bytes, what THIS process held in that same tick (Unavailable when
/// the tick did not read it), and the instant the probe began (card c964c4c3: one sample epoch per place).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GpuFrame {
    pub free: u64,
    pub ours: crate::resources::Reading,
    pub observed: crate::resources::Observed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemoryMode {
    /// Apple Silicon — GPU and CPU share one address space and one physical pool.
    /// System VM free pages ARE the GPU free signal, and a byte leased as VRAM is
    /// the same byte as one leased as RAM.
    Unified,
    /// Discrete GPU — its own VRAM pool, physically separate from system DRAM.
    /// The two axes are genuinely independent.
    Discrete,
}

pub trait GpuMonitor: Send + Sync {
    /// Platform identifier — "metal" | "cuda" | "vulkan" | "cpu" | "mock".
    fn platform(&self) -> &'static str;

    /// Whether this device shares the host's physical memory.
    ///
    /// Defaults to [`MemoryMode::Discrete`] — the correct answer for every discrete
    /// card, and the behavior the governor had before unified memory was modeled at
    /// all, so an adapter that does not override this is unchanged rather than
    /// silently wrong. Metal overrides it with the real `hasUnifiedMemory` answer.
    /// A future UMA backend (an ARM iGPU via Vulkan) MUST override it.
    fn memory_mode(&self) -> MemoryMode {
        MemoryMode::Discrete
    }

    /// Human-readable device name (e.g. "Apple M5 Pro", "NVIDIA RTX 5090",
    /// "CPU (no GPU)"). For logs and the policy's "what hardware are we
    /// on" decisions.
    fn device_name(&self) -> &str;

    /// Total physical VRAM in bytes (or, for unified-memory architectures
    /// like Apple Silicon, the share of unified memory the GPU can address).
    fn total_bytes(&self) -> u64;

    /// CURRENTLY free bytes — observed from the platform, NOT from our
    /// internal allocation accounting. This is the signal that lets the
    /// policy detect a video game grabbing our headroom.
    ///
    /// `None` is "unknown", NEVER "zero" and never "all of it" — before the
    /// monitor's first sample, or when the platform read fails. Same law as
    /// [`HostMemoryReader::available_bytes`](crate::resources::capacity::HostMemoryReader::available_bytes),
    /// which is this signal's host-RAM sibling; the degradation policy for an
    /// unknown reading is the CAPACITY SOURCE's to decide, not the monitor's.
    ///
    /// This returned `Option` in place of a `u64` because the Metal impl was
    /// answering a failed Mach syscall with `total_bytes` — i.e. "the syscall
    /// broke, so assume every byte is free", the most optimistic possible lie
    /// told directly to the governor. An unreadable sensor is not a full tank.
    fn free_bytes(&self) -> Option<u64>;

    /// The last tick that measured free: its free bytes, what THIS process held in that same tick, and the
    /// instant the probe STARTED (a cached frame answers with its own instant, never the time it was asked).
    /// None until a real reading lands.
    fn frame(&self) -> Option<GpuFrame>;

    /// Bytes allocated by OUR process specifically. Lets the policy
    /// distinguish "system is tight" from "we are tight" and react
    /// differently (system-tight → spill our slots; we-tight → just
    /// rebalance internally).
    fn process_bytes(&self) -> u64;

    /// Compute utilization (0.0..1.0). Important for the policy's
    /// latency model — if the GPU is already busy with something else,
    /// our inference latency goes up. High utilization with low memory
    /// pressure still means "now is a bad time to start a heavy turn."
    fn utilization(&self) -> f32;

    /// Optional thermals in Celsius. Throttling kicks in around 90-95°C
    /// on most GPUs; the policy should downgrade non-critical work
    /// when approaching throttle.
    fn temperature_c(&self) -> Option<f32>;

    /// Optional current power draw (watts). Battery scenarios: policy
    /// can prefer cheaper-paged states when on battery vs plugged-in.
    fn power_watts(&self) -> Option<f32>;

    /// Subscribe to live pressure updates (free→used ratio + utilization
    /// blend). Tick rate is platform-specific (Metal: ~1Hz cheap;
    /// NVML: 10Hz cheap; nvidia-smi: 1Hz expensive — implementation
    /// hides the cost). The policy reads from this on its rebalance loop.
    fn pressure_rx(&self) -> watch::Receiver<f32>;

    /// Snapshot of all the signals at one moment, for telemetry capture
    /// (the FootprintRegistry sanity check, the learned policy's training
    /// corpus). Default impl synthesizes from the individual getters; a
    /// platform-native impl can return them atomically (single OS call
    /// → all fields) for slightly cheaper sampling.
    fn snapshot(&self) -> GpuSnapshot {
        GpuSnapshot {
            platform: self.platform().to_string(),
            device_name: self.device_name().to_string(),
            total_bytes: self.total_bytes(),
            free_bytes: self.free_bytes(),
            process_bytes: self.process_bytes(),
            utilization: self.utilization(),
            temperature_c: self.temperature_c(),
            power_watts: self.power_watts(),
            pressure: *self.pressure_rx().borrow(),
        }
    }
}

/// Atomic snapshot of all monitor signals. Used by the FootprintRegistry
/// sanity check, the learned-policy training corpus capture, and — as a
/// ts-rs wire type — the Positron SYS-gauge GPU series (device-wide
/// `used = total_bytes - free_bytes`, the same system-wide framing the
/// CPU/MEM series already use; `process_bytes` is our-process-only and is
/// deliberately kept distinct).
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../protocol/typescript/gpu/GpuSnapshot.ts")]
pub struct GpuSnapshot {
    pub platform: String,
    pub device_name: String,
    #[ts(type = "number")]
    pub total_bytes: u64,
    /// Absent when the platform has no free-bytes reading yet — a renderer
    /// must show "unknown", never compute `used = total - 0` and paint a
    /// full bar. See [`GpuMonitor::free_bytes`].
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub free_bytes: Option<u64>,
    #[ts(type = "number")]
    pub process_bytes: u64,
    pub utilization: f32,
    #[ts(optional)]
    pub temperature_c: Option<f32>,
    #[ts(optional)]
    pub power_watts: Option<f32>,
    pub pressure: f32,
}

// NOTE: there is deliberately NO `CpuMonitor`. A "no-GPU fallback"
// monitor is the exact plague `detect_gpu()` already outlaws (#980): GPU
// acceleration is REQUIRED, and a CPU stand-in only masks a missing real
// device with silently-wrong numbers. Absent GPU → fail loud, never
// substitute. `MockMonitor` below is the test double; it is NOT a
// production fallback (it lives for `#[cfg(test)]` policy scenarios only).

// ─── MockMonitor — for unit tests of the policy ──────────────────────

/// Scriptable monitor for unit-testing policy behavior under specific
/// memory/utilization scenarios. Each field can be set independently;
/// pressure can be driven via the channel for time-series tests
/// ("game starts at t=10s, ends at t=30s").
pub struct MockMonitor {
    device_name: String,
    total_bytes: u64,
    free_bytes: std::sync::atomic::AtomicU64,
    process_bytes: std::sync::atomic::AtomicU64,
    utilization_x1000: std::sync::atomic::AtomicU32,
    temperature_c: std::sync::atomic::AtomicI32,
    power_watts: std::sync::atomic::AtomicI32,
    pressure_tx: watch::Sender<f32>,
    pressure_rx: watch::Receiver<f32>,
}

impl MockMonitor {
    pub fn new(total_bytes: u64) -> Self {
        let (pressure_tx, pressure_rx) = watch::channel(0.0);
        Self {
            device_name: "Mock GPU".to_string(),
            total_bytes,
            free_bytes: std::sync::atomic::AtomicU64::new(total_bytes),
            process_bytes: std::sync::atomic::AtomicU64::new(0),
            utilization_x1000: std::sync::atomic::AtomicU32::new(0),
            temperature_c: std::sync::atomic::AtomicI32::new(i32::MIN), // sentinel = None
            power_watts: std::sync::atomic::AtomicI32::new(i32::MIN),
            pressure_tx,
            pressure_rx,
        }
    }

    pub fn set_free_bytes(&self, b: u64) {
        self.free_bytes
            .store(b, std::sync::atomic::Ordering::Relaxed);
    }
    pub fn set_process_bytes(&self, b: u64) {
        self.process_bytes
            .store(b, std::sync::atomic::Ordering::Relaxed);
    }
    pub fn set_utilization(&self, u: f32) {
        let scaled = (u.clamp(0.0, 1.0) * 1000.0) as u32;
        self.utilization_x1000
            .store(scaled, std::sync::atomic::Ordering::Relaxed);
    }
    pub fn set_temperature_c(&self, t: f32) {
        self.temperature_c
            .store(t as i32, std::sync::atomic::Ordering::Relaxed);
    }
    pub fn set_power_watts(&self, p: f32) {
        self.power_watts
            .store(p as i32, std::sync::atomic::Ordering::Relaxed);
    }
    pub fn set_pressure(&self, p: f32) {
        let _ = self.pressure_tx.send(p.clamp(0.0, 1.0));
    }
}

impl GpuMonitor for MockMonitor {
    fn platform(&self) -> &'static str {
        "mock"
    }
    fn device_name(&self) -> &str {
        &self.device_name
    }
    fn total_bytes(&self) -> u64 {
        self.total_bytes
    }
    fn free_bytes(&self) -> Option<u64> {
        // A scripted mock always HAS a reading — the scenario set it. The
        // unknown state is a property of real sensors, so tests that want it
        // reach for a monitor that models the failure, not a `None` here.
        Some(self.free_bytes.load(std::sync::atomic::Ordering::Relaxed))
    }
    fn frame(&self) -> Option<GpuFrame> {
        // the scenario sets the reading as it happens: observed now, taken before the read
        let observed = crate::resources::Observed::now();
        let ours = crate::resources::Reading::Measured(self.process_bytes());
        self.free_bytes().map(|free| GpuFrame {
            free,
            ours,
            observed,
        })
    }
    fn process_bytes(&self) -> u64 {
        self.process_bytes
            .load(std::sync::atomic::Ordering::Relaxed)
    }
    fn utilization(&self) -> f32 {
        self.utilization_x1000
            .load(std::sync::atomic::Ordering::Relaxed) as f32
            / 1000.0
    }
    fn temperature_c(&self) -> Option<f32> {
        let v = self
            .temperature_c
            .load(std::sync::atomic::Ordering::Relaxed);
        if v == i32::MIN {
            None
        } else {
            Some(v as f32)
        }
    }
    fn power_watts(&self) -> Option<f32> {
        let v = self.power_watts.load(std::sync::atomic::Ordering::Relaxed);
        if v == i32::MIN {
            None
        } else {
            Some(v as f32)
        }
    }
    fn pressure_rx(&self) -> watch::Receiver<f32> {
        self.pressure_rx.clone()
    }
}

// ─── detect — the live-monitor analog of GpuMemoryManager::detect ────

/// Detect and construct the **live-scanning** GPU monitor for THIS host.
///
/// This is the live-signal sibling of [`GpuMemoryManager::detect`](crate::gpu::memory_manager::GpuMemoryManager::detect):
/// where that one captures a *static* working-set hint at boot,
/// this one returns a monitor that re-samples free/process VRAM every
/// tick (the signal that lets the resource governor SEE a game or
/// renderer grabbing our headroom — the whole point of the
/// net-of-external ceiling in [`GpuCapacitySource`](crate::resources::capacity::GpuCapacitySource)).
///
/// Returns `None` when no live-scanning adapter exists *for this
/// platform yet* — `MetalMonitor` is the only one built today;
/// `NvidiaMonitor` (NVML) and `VulkanMonitor` (`VK_EXT_memory_budget`)
/// are the documented Phase 2.0a follow-ups. `None` is an honest
/// **capability gap**, and it is emphatically NOT a cue to substitute a
/// CPU monitor: a fake-GPU-monitor reporting RAM-as-VRAM is the exact
/// "all CPU again" plague — it would silently mask a real GPU we should
/// be using behind fabricated numbers. The caller (the governor boot
/// site) MUST surface `None` loudly by name and fail at the seam; it must
/// never swallow `None` into "use total" or "no governance needed".
///
/// To be precise about the one legitimate CPU scenario: the rule is GPU
/// for all models, with a SINGLE sanctioned exception — a standalone
/// install on a GPU-less Intel Mac with no grid peer to offload to. That
/// is a deliberate, explicitly-chosen, loudly-logged deployment path, not
/// a value this function ever silently returns. (Contrast
/// [`detect_gpu`](crate::gpu::memory_manager) which today hard-fails on a
/// genuinely GPU-less host; that absolute is the #980 stance and any CPU
/// deployment path must be its own explicit branch, never a swallowed
/// `None` here.)
///
/// On Apple Silicon the returned monitor is unified-memory aware, so
/// its `free_bytes()` tracks real system headroom — exactly the live
/// number serving's budget should be capped at.
pub fn detect() -> Option<Arc<dyn GpuMonitor>> {
    first_monitor(inventory::iter::<GpuBackendFactory>())
}

/// A compiled GPU backend's way to bring up its live monitor. Each backend registers one from its own
/// module, which `backends` already compiles only where it can run (Metal on macOS, NVIDIA everywhere), so
/// detection names no platform: it asks every compiled backend, in a stable preference order, and stops
/// at the first one that finds a device. A Vulkan or MLX adapter is one more registration, nothing else.
pub struct GpuBackendFactory {
    /// Lower is asked first, independent of link order: Metal 0 (a Mac's own GPU), NVIDIA 1.
    pub preference: u8,
    pub name: &'static str,
    /// The backend's monitor, or `None` when this host has no device it can read.
    pub monitor: fn() -> Option<Arc<dyn GpuMonitor>>,
}

inventory::collect!(GpuBackendFactory);

/// The first monitor any factory brings up, asking in preference order; later factories are never called.
fn first_monitor<'a>(
    factories: impl IntoIterator<Item = &'a GpuBackendFactory>,
) -> Option<Arc<dyn GpuMonitor>> {
    let mut ordered: Vec<&GpuBackendFactory> = factories.into_iter().collect();
    ordered.sort_by_key(|factory| factory.preference);
    ordered.into_iter().find_map(|factory| (factory.monitor)())
}

// ─── Tests ─────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    /// What this catches: MockMonitor not actually being mutable
    /// (e.g. a typo storing into the wrong field, or atomics dropped).
    /// Tests of the policy depend on driving the mock's signals
    /// dynamically.
    ///
    /// Validated 2026-04-21: forgot to actually store free_bytes in
    /// set_free_bytes (no-op'd it), test fails because get returns initial.
    #[test]
    fn mock_monitor_setters_actually_update_observable_state() {
        let m = MockMonitor::new(16 * 1024 * 1024 * 1024);
        m.set_free_bytes(1024);
        m.set_process_bytes(8192);
        m.set_utilization(0.75);
        m.set_temperature_c(82.5);
        m.set_power_watts(45.0);
        m.set_pressure(0.6);

        assert_eq!(m.free_bytes(), Some(1024));
        assert_eq!(m.process_bytes(), 8192);
        assert!((m.utilization() - 0.75).abs() < 0.01);
        assert_eq!(m.temperature_c(), Some(82.0)); // i32 truncation
        assert_eq!(m.power_watts(), Some(45.0));
        assert!((*m.pressure_rx().borrow() - 0.6).abs() < 0.01);
    }

    /// What this catches: MockMonitor's optional fields (temperature,
    /// power) not properly defaulting to None when unset. The sentinel
    /// (i32::MIN) approach must survive the round-trip through atomics.
    ///
    /// Validated 2026-04-21: changed sentinel check to `== 0` (which 0°C
    /// would falsely match), test fails when set_temperature_c(0.0)
    /// returns None instead of Some(0.0).
    #[test]
    fn mock_monitor_temperature_and_power_default_to_none() {
        let m = MockMonitor::new(1024);
        assert_eq!(m.temperature_c(), None);
        assert_eq!(m.power_watts(), None);

        // After setting, returns Some(value) — including 0.0 boundary
        m.set_temperature_c(0.0);
        assert_eq!(m.temperature_c(), Some(0.0));
        m.set_power_watts(0.0);
        assert_eq!(m.power_watts(), Some(0.0));
    }

    /// What this catches: snapshot() composing fields incorrectly
    /// (e.g. swapping free/process or losing the pressure value).
    /// The default trait impl must faithfully reflect each getter.
    ///
    /// Validated 2026-04-21: swapped free_bytes and process_bytes in
    /// the default impl, test fails on the assertion below.
    #[test]
    fn snapshot_atomically_reflects_individual_getters() {
        let m = MockMonitor::new(1_000_000);
        m.set_free_bytes(700_000);
        m.set_process_bytes(200_000);
        m.set_utilization(0.4);
        m.set_pressure(0.3);

        let snap = m.snapshot();
        assert_eq!(snap.platform, "mock");
        assert_eq!(snap.total_bytes, 1_000_000);
        assert_eq!(snap.free_bytes, Some(700_000));
        assert_eq!(snap.process_bytes, 200_000);
        assert!((snap.utilization - 0.4).abs() < 0.01);
        assert!((snap.pressure - 0.3).abs() < 0.01);
    }

    /// What this catches: pressure_rx returning a stale receiver that
    /// doesn't see new pressure values. This would break the policy's
    /// rebalance loop (it'd never see updates).
    ///
    /// Validated 2026-04-21: returned a freshly-constructed receiver
    /// instead of cloning the stored one, test fails because the new
    /// receiver doesn't see the update.
    #[test]
    fn pressure_rx_receives_subsequent_updates() {
        let m = MockMonitor::new(1024);
        let rx = m.pressure_rx();
        m.set_pressure(0.42);
        // borrow() reads latest published value
        assert!((*rx.borrow() - 0.42).abs() < 0.01);
    }

    /// What this catches: detect() handing back a monitor with a
    /// garbage capacity (the `total == 0 → None` guard regressing) or a
    /// bogus platform tag. Deliberately environment-INDEPENDENT (task
    /// #72): a headless build env with no Metal device returns None, and
    /// that's a valid pass — we only assert the invariant that WHEN a
    /// live monitor is detected it reports real capacity and a known
    /// platform. `#[tokio::test]` because MetalMonitor::new spawns its
    /// sampling daemon on the shared runner, which needs a reactor.
    // what this catches (#6124, replacing detect()'s cfg(macos) arm): backends asked out of preference
    // order, a backend asked after one already found a device, or a missing device read as a monitor.
    #[test]
    fn the_first_preferred_backend_with_a_device_wins_and_later_ones_are_never_asked() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static LATE_ASKS: AtomicUsize = AtomicUsize::new(0);
        fn absent() -> Option<Arc<dyn GpuMonitor>> {
            None
        }
        fn found() -> Option<Arc<dyn GpuMonitor>> {
            Some(Arc::new(MockMonitor::new(7)))
        }
        fn late() -> Option<Arc<dyn GpuMonitor>> {
            LATE_ASKS.fetch_add(1, Ordering::SeqCst);
            Some(Arc::new(MockMonitor::new(9)))
        }
        let late_factory = GpuBackendFactory {
            preference: 2,
            name: "late",
            monitor: late,
        };
        let found_factory = GpuBackendFactory {
            preference: 1,
            name: "found",
            monitor: found,
        };
        let absent_factory = GpuBackendFactory {
            preference: 0,
            name: "absent",
            monitor: absent,
        };
        // registration order is not preference order
        let chosen = first_monitor([&late_factory, &found_factory, &absent_factory])
            .map(|m| m.total_bytes());
        assert_eq!(
            chosen,
            Some(7),
            "the preferred backend with a device answers"
        );
        assert_eq!(
            LATE_ASKS.load(Ordering::SeqCst),
            0,
            "a backend after the winner is never asked"
        );
        assert!(
            first_monitor([&absent_factory]).is_none(),
            "no device on any backend is None, never a stand-in"
        );
    }

    #[tokio::test]
    async fn detect_yields_a_sane_monitor_or_honest_none() {
        match detect() {
            Some(m) => {
                assert!(
                    m.total_bytes() > 0,
                    "a detected live monitor must report real VRAM capacity, not 0"
                );
                assert!(
                    matches!(m.platform(), "metal" | "cuda" | "vulkan"),
                    "unexpected live-monitor platform tag: {}",
                    m.platform()
                );
            }
            // No live-scanning adapter for this platform/host yet — an
            // honest capability gap, not a failure. The governor boot
            // site is responsible for surfacing it loudly.
            None => {}
        }
    }
}
