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
//!   this module holds no OS branches, and every number here is a measurement or absent
//! - The one MEASURED watchdog bound (`B`) — the Intel Mac's bench data; every other class
//!   imposes no bound until it is measured, because an invented number is worse than none
//! - `max_ubatch_from_prefill_tps` applying the formula: `Some(bound)`, or `None` when no
//!   usable bound exists (unmeasured rate, or a class with no measured command-buffer watchdog)
//! - `safe_start_batch` — the batch MEASURED to pass where a model has no own rate yet: on a
//!   class with a watchdog, a cold start never reads absence as "ceiling governs"
//! - `launch_batch_for` — the pure launch seam: the chosen batch lowered by the bound (formula
//!   where an own rate exists, safe start where none does), unchanged where no bound is measured

// ─── Device classification ────────────────────────────────────────────────

/// Which GPU backend and chip class this build targets. Used to pick the right
/// watchdog bound `B` in [`max_ubatch_from_prefill_tps`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceClass {
    /// Metal on an Intel Mac (integrated Radeon). Command buffer watchdog fires at ~44 s.
    MetalIntelMac,
    /// Metal on Apple Silicon (M1/M2/M3/M4/M5). No command-buffer timeout measured for serving
    /// shapes, so this class imposes no bound.
    MetalAppleSilicon,
    /// CUDA on NVIDIA (any class). The Windows WDDM watchdog is typically 2–5 s; nothing has been
    /// measured here and a guessed "generous" bound would not even protect it — so no bound.
    Cuda,
    /// CPU-only — no command buffer, no timeout concern, no bound.
    Cpu,
}

// ─── Watchdog bounds ──────────────────────────────────────────────────────

/// The longest buffer time (in seconds) MEASURED to pass on this device class, or `None` when
/// nothing has been measured here — a class with no measurement imposes no bound, exactly as CPU does.
///
/// Source: card 42b8c483, Cormac's IntelMac bench data. At -ub 512 the buffer ran ~39 s and
/// passed; at -ub 2048 it ran ~175 s and hit status 5 (kIOAccelCommandBufferCallbackErrorTimeout).
/// 44 s sits between those two measurements with headroom.
///
/// Apple Silicon and CUDA carry no bound: no timeout has been measured for serving shapes, and
/// the Windows WDDM watchdog is typically 2–5 s — a guessed "generous" bound would not even
/// protect it. An invented number is worse than none; when a class gets measured, it gets a row.
pub fn watchdog_bound_secs(device_class: DeviceClass) -> Option<f64> {
    match device_class {
        DeviceClass::MetalIntelMac => Some(44.0), // IntelMac Radeon Pro: measured pass at ~39 s, timeout at ~175 s
        DeviceClass::MetalAppleSilicon => None,   // no command-buffer timeout measured for serving shapes
        DeviceClass::Cuda => None,                // WDDM watchdog is 2–5 s; an invented bound would be fiction
        DeviceClass::Cpu => None,                 // no command buffer on CPU
    }
}

// ─── The sizing formula ───────────────────────────────────────────────────

/// `None` when no usable bound exists: an unmeasured or non-positive rate, or a device class with
/// no MEASURED command-buffer watchdog. Absence stays absent — the caller's own ceiling governs
/// then; this module invents no default micro-batch of its own.
pub fn max_ubatch_from_prefill_tps(prefill_tps: f64, device_class: DeviceClass) -> Option<u32> {
    if prefill_tps <= 0.0 || !prefill_tps.is_finite() {
        return None;
    }

    let Some(b) = watchdog_bound_secs(device_class) else {
        // No measured bound for this class: nothing to impose; the caller's ceiling governs.
        return None;
    };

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

// ─── Cold start ──────────────────────────────────────────────────────────────

/// The batch MEASURED to pass on this device class — the known-safe START where a model has no rate of its own yet,
/// not the ceiling and not a guess. `None` for classes with nothing measured here.
///
/// IntelMac: at -ub 512 one buffer ran ~39 s and passed; at -ub 2048 it ran ~175 s and hit the watchdog
/// (card 42b8c483, 12-05 llama-bench). That number was measured on a 4B Q4_K_M — say so wherever it is used:
/// a model far slower per row than that one could still exceed the bound at 512 until its own rate is measured
/// (the first completed prefill feeds `prefill_rate::observe`, and from then on the formula governs).
pub fn safe_start_batch(device_class: DeviceClass) -> Option<u32> {
    match device_class {
        // Measured to pass at -ub 512 (~39 s/buffer) on a Radeon Pro 560X with a 4B Q4_K_M.
        DeviceClass::MetalIntelMac => Some(512),
        DeviceClass::MetalAppleSilicon | DeviceClass::Cuda | DeviceClass::Cpu => None,
    }
}

/// The batch a launch may use for one model on this node: `chosen` lowered (never raised) by the device-class
/// watchdog bound. Pure — the caller supplies the class and the model's OWN measured rate (`None` when it has
/// none); this module reads no globals. A class with no measured command-buffer watchdog keeps `chosen` as is;
/// a class with one bounds it by the formula where an own rate exists, and otherwise starts from
/// [`safe_start_batch`] — a cold start is when the failure happened (Fable's re-review of 23f255e0), so absence
/// never reads as "ceiling governs" there.
pub fn launch_batch_for(chosen: u32, own_rate_tps: Option<f64>, device_class: DeviceClass) -> u32 {
    if watchdog_bound_secs(device_class).is_none() {
        return chosen; // no measured command-buffer watchdog on this class: the ceiling governs
    }
    match own_rate_tps.filter(|t| t.is_finite() && *t > 0.0) {
        Some(tps) => max_ubatch_from_prefill_tps(tps, device_class).map_or(chosen, |bound| chosen.min(bound)),
        None => safe_start_batch(device_class).map_or(chosen, |start| chosen.min(start)),
    }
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
    fn unmeasured_classes_impose_no_bound() {
        // No measured watchdog on these classes: absence stays absent, the caller's ceiling governs.
        assert_eq!(max_ubatch_from_prefill_tps(20.0, DeviceClass::MetalAppleSilicon), None);
        assert_eq!(max_ubatch_from_prefill_tps(20.0, DeviceClass::Cuda), None);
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

    #[test]
    fn intel_mac_without_an_own_rate_starts_below_the_ceiling() {
        // Fable's re-review item 1: on a cold start the trusted-rate gate reads None, and unwrapping to the
        // ceiling would run the ~175 s buffer that timed out on 12-05. With no own rate the chosen batch must
        // NOT be the ceiling — it starts from the batch measured to pass there.
        let chosen = launch_batch_for(2048, None, DeviceClass::MetalIntelMac);
        assert_ne!(chosen, 2048, "a cold Intel Mac start must not run the ceiling batch");
        assert_eq!(chosen, 512, "the measured safe start governs first launches");
    }

    #[test]
    fn stale_rate_still_bounds() {
        // A persisted-but-stale point of this model ranks above having none: it bounds as a fresh one would.
        assert_eq!(launch_batch_for(2048, Some(20.0), DeviceClass::MetalIntelMac), 977);
    }

    #[test]
    fn ceiling_below_the_safe_start_is_kept() {
        // The bound only ever LOWERS: a catalog ceiling under the safe start governs unchanged.
        assert_eq!(launch_batch_for(256, None, DeviceClass::MetalIntelMac), 256);
    }

    #[test]
    fn unbounded_classes_keep_the_chosen_batch() {
        // No measured watchdog: neither a rate nor the safe start touches the answer.
        assert_eq!(launch_batch_for(2048, Some(1.0), DeviceClass::MetalAppleSilicon), 2048);
        assert_eq!(launch_batch_for(2048, None, DeviceClass::Cuda), 2048);
        assert_eq!(launch_batch_for(2048, Some(0.5), DeviceClass::Cpu), 2048);
    }
}
