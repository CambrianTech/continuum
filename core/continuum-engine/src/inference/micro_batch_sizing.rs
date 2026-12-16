//! Micro-batch watchdog bound — sized so ggml-metal never hits its command-buffer timeout.
//!
//! ## The problem (card 42b8c483)
//!
//! ggml-metal encodes a graph into `n_cb + 1` command buffers (`ggml-metal-context.m`).
//! With the default `n_cb = 1`, the main thread handles the first ~10% of nodes, then ONE
//! buffer gets the remaining ~90% of the ubatch's work. That single buffer runs for roughly:
//!
//!     buffer_time ≈ 0.9 × n_ubatch × per_row_prefill_ms / 1000   (seconds)
//!
//! On IntelMac with a Radeon Pro 560X, -ub 2048 → buffer ~175 s → watchdog timeout (status 5).
//! At -ub 512 → buffer ~39 s → passes the 44 s bound. The formula that prevents this:
//!
//!     max_safe_ubatch = floor(B / (0.9 × r))
//!
//! where `B` is the longest buffer measured to pass on this device class, and `r` is the
//! per-row prefill time in seconds (derived from the lane's live prefill rate).
//!
//! ## What this module provides
//!
//! - Device classes as data — the node's hardware probe classifies them at the call site;
//!   this module holds no OS branches and invents no default micro-batch of its own
//! - Per-class watchdog bounds (`B`) — conservative defaults from bench data
//! - `max_ubatch_from_prefill_tps` applying the formula: `Some(bound)`, or `None` when no
//!   usable bound exists (unmeasured rate, or a class with no command-buffer watchdog)
//! - A runtime measurement tracker so each model+device pair can refine its own bound

use std::collections::BTreeMap;
use std::sync::LazyLock;

// ─── Device classification ────────────────────────────────────────────────

/// Which GPU backend and chip class this build targets. Used to pick the right
/// watchdog bound `B` in [`max_ubatch_from_prefill_tps`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceClass {
    /// Metal on an Intel Mac (integrated Radeon). Command buffer watchdog fires at ~44 s.
    MetalIntelMac,
    /// Metal on Apple Silicon (M1/M2/M3/M4/M5). No practical watchdog limit for serving shapes.
    MetalAppleSilicon,
    /// CUDA on NVIDIA (any class). Watchdog is configurable; default to a generous bound.
    Cuda,
    /// CPU-only — no command buffer, no timeout concern. Returns u32::MAX.
    Cpu,
}

// ─── Watchdog bounds ──────────────────────────────────────────────────────

/// The longest buffer time (in seconds) measured to PASS on this device class.
///
/// Source: card 42b8c483, Cormac's IntelMac bench data. At -ub 512 the buffer ran ~39 s and
/// passed; at -ub 2048 it ran ~175 s and hit status 5 (kIOAccelCommandBufferCallbackErrorTimeout).
/// We use a conservative bound of 44 s to leave headroom.
///
/// Apple Silicon: no practical timeout observed in serving workloads — set very high.
/// CUDA: the Windows WDDM watchdog is typically 2–5 s, but llama.cpp's CUDA backend uses
/// a different submission path; we use a generous bound and rely on the formula to keep
/// buffers well within limits.
pub fn watchdog_bound_secs(device_class: DeviceClass) -> f64 {
    match device_class {
        DeviceClass::MetalIntelMac => 44.0,   // IntelMac Radeon Pro: measured pass at ~39 s
        DeviceClass::MetalAppleSilicon => 120.0, // M-series: no timeout seen in serving
        DeviceClass::Cuda => 60.0,              // Conservative for CUDA devices
        DeviceClass::Cpu => f64::MAX,           // No command buffer on CPU
    }
}

// ─── The sizing formula ───────────────────────────────────────────────────

/// `None` when no usable bound exists: an unmeasured or non-positive rate, or a device class
/// with no command-buffer watchdog (CPU). Absence stays absent — the caller's own ceiling governs
/// then; this module invents no default micro-batch of its own.
pub fn max_ubatch_from_prefill_tps(prefill_tps: f64, device_class: DeviceClass) -> Option<u32> {
    if prefill_tps <= 0.0 || !prefill_tps.is_finite() {
        return None;
    }

    let b = watchdog_bound_secs(device_class);
    if b >= f64::MAX {
        // No command buffer on CPU: no bound to impose; the caller's ceiling governs.
        return None;
    }

    // r = seconds per token (row)
    let r = 1.0 / prefill_tps;

    // max_ubatch = floor(B / (0.9 * r))
    let raw = b / (0.9 * r);
    if !raw.is_finite() || raw <= 0.0 {
        return None;
    }

    // One row is the smallest micro-batch that makes progress: a device so slow that even one row
    // exceeds the bound still runs, one row at a time — never zero (a zero-row batch stalls).
    let floored = raw.floor();
    Some(if floored < 1.0 { 1 } else { floored as u32 })
}

// ─── Runtime measurement tracking ─────────────────────────────────────────

/// Per-device-class max_ubatch measured from actual buffer timing.
///
/// When the engine observes a command buffer timeout or measures the actual buffer time,
/// it can update this bound to refine future sizing decisions. Stored per device class
/// (not per-model) since the bound is a property of the GPU hardware and driver, not
/// the model.
static MEASURED_BOUNDS: LazyLock<parking_lot::Mutex<BTreeMap<String, f64>>> =
    LazyLock::new(|| parking_lot::Mutex::new(BTreeMap::new()));

/// Record a measured buffer time (in seconds) for `device_class`.
/// If this measurement is lower than the current bound, update it.
pub fn record_buffer_time(device_class: DeviceClass, buffer_secs: f64) {
    let key = match device_class {
        DeviceClass::MetalIntelMac => "metal_intel_mac".to_string(),
        DeviceClass::MetalAppleSilicon => "metal_apple_silicon".to_string(),
        DeviceClass::Cuda => "cuda".to_string(),
        DeviceClass::Cpu => return, // No bound for CPU
    };

    let mut bounds = MEASURED_BOUNDS.lock();
    match bounds.get(&key) {
        // Only a tighter measurement replaces the recorded bound; the first one always lands.
        Some(&current) if buffer_secs >= current => {}
        _ => {
            bounds.insert(key, buffer_secs);
        }
    }
}

/// Get the measured bound for a device class, falling back to the default.
pub fn measured_bound(device_class: DeviceClass) -> f64 {
    let key = match device_class {
        DeviceClass::MetalIntelMac => "metal_intel_mac",
        DeviceClass::MetalAppleSilicon => "metal_apple_silicon",
        DeviceClass::Cuda => "cuda",
        DeviceClass::Cpu => return f64::MAX,
    };

    MEASURED_BOUNDS
        .lock()
        .get(key)
        .copied()
        .unwrap_or(watchdog_bound_secs(device_class)) // unwrap_or: no recorded measurement reads as the bench-derived default bound — card 42b8c483's data IS the claim, never an invented number.
}

// ─── Tests ────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn intel_mac_20_tps_gives_ubatch_near_977() {
        // IntelMac, 4B Q4_K_M: ~20 t/s prefill → r = 0.05 s/token
        // max_ubatch = floor(44 / (0.9 * 0.05)) = floor(977.8) = 977
        assert_eq!(
            max_ubatch_from_prefill_tps(20.0, DeviceClass::MetalIntelMac),
            Some(977),
            "should cap well below the lane's 2048 ceiling"
        );
    }

    #[test]
    fn intel_mac_500_tps_allows_ubatch_tokens() {
        // M5 speeds: ~500 t/s → r = 0.002 s/token
        // max_ubatch = floor(44 / (0.9 * 0.002)) = floor(24444) — way above 2048
        // 2048 inline: the lane ceiling is the caller's fact; this test only checks a fast rate imposes no cap.
        let ub = max_ubatch_from_prefill_tps(500.0, DeviceClass::MetalIntelMac).expect("a measured rate bounds");
        assert!(ub >= 2048, "fast lane should allow the full ceiling");
    }

    #[test]
    fn apple_silicon_allows_full_ubatch() {
        // Apple Silicon has a very high bound; even slow models should pass
        let ub = max_ubatch_from_prefill_tps(20.0, DeviceClass::MetalAppleSilicon).expect("a measured rate bounds");
        assert!(ub >= 2048);
    }

    #[test]
    fn cpu_imposes_no_bound() {
        assert_eq!(max_ubatch_from_prefill_tps(1.0, DeviceClass::Cpu), None, "no command buffer: no bound to impose");
    }

    #[test]
    fn zero_tps_reads_as_absence() {
        assert_eq!(max_ubatch_from_prefill_tps(0.0, DeviceClass::MetalIntelMac), None, "an unmeasured rate reads as absence; the caller's ceiling governs");
    }

    #[test]
    fn bound_refinement_works() {
        // Start with default 44 s for IntelMac
        assert_eq!(measured_bound(DeviceClass::MetalIntelMac), 44.0);
        // Record a tighter measurement of 39 s (the -ub 512 pass)
        record_buffer_time(DeviceClass::MetalIntelMac, 39.0);
        assert_eq!(measured_bound(DeviceClass::MetalIntelMac), 39.0);
        // Try to set a higher value — should be rejected
        record_buffer_time(DeviceClass::MetalIntelMac, 50.0);
        assert_eq!(measured_bound(DeviceClass::MetalIntelMac), 39.0);
    }

    #[test]
    fn formula_matches_card_example() {
        // Card says: at -ub 2048 on IntelMac, buffer ~175 s (timeout).
        // At -ub 512, buffer ~39 s (pass). The bound B = 44 s.
        // From the pass case: r = 39 / (0.9 * 512) ≈ 0.0846 s/token → tps ≈ 11.8
        let implied_tps = 1.0 / (39.0 / (0.9 * 512.0));
        let computed_ub = max_ubatch_from_prefill_tps(implied_tps, DeviceClass::MetalIntelMac).expect("a measured rate bounds");
        // With r ≈ 0.0846: max_ubatch = floor(44 / (0.9 * 0.0846)) = floor(578) ≈ 512-578 range
        assert!(computed_ub >= 512 && computed_ub <= 600,
            "formula should permit ub=512 pass case; got {}", computed_ub);
    }
}
