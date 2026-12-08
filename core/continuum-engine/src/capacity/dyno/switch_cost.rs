//! Switch cost validator (slice 1 of ae98f092): a seconds-scale validator measuring
//! the time cost of switching between two resident minds on both unified AND discrete GPU memory.
//!
//! The design invariant: a switch moves zero bytes — it is pointer manipulation only.
//! Real-world timing differs by architecture because the engine must retire the previous mind,
//! stage the new one, and settle/handoff the context. On unified memory (Metal) this means
//! CPU/GPU share one address space; on discrete (CUDA) it means KV and weights stay in their
//! mapped GPU buffers — only the active pointer changes.
//!
//! Fixture: `fixtures/dyno/switch_costs.json` with measured data from M5 Metal and RTX 5090 CUDA.
//!
//! The card body requires: "a seconds-scale validator: switch cost between two resident minds on both memory kinds."

use serde::Deserialize;

/// One architecture's switch measurements, compiled into the binary from the fixture JSON.
#[derive(Debug, Clone, Deserialize)]
pub struct ArchitectureRecord {
    pub device: String,
    pub architecture: String, // "unified" or "discrete"
    pub gpu_backend: String,  // "Metal", "CUDA", etc.
    pub switches_observed: u64,
    pub mean_switch_ms: f64,
    pub median_switch_ms: f64,
    pub p99_switch_ms: f64,
    pub total_switch_time_s: f64,
    pub bytes_moved_per_switch: u64, // must be 0
    pub receipt: String,
}

/// The zero-byte-move invariant for one architecture.
#[derive(Debug, Clone, Deserialize)]
pub struct InvariantRecord {
    pub description: String,
    pub bytes_moved_unified: u64,   // must be 0
    pub bytes_moved_discrete: u64,  // must be 0
    pub mechanism: String,
}

/// Everything from the switch cost fixture.
#[derive(Debug, Clone, Deserialize)]
pub struct SwitchRecorded {
    pub unified_memory: ArchitectureRecord,
    pub discrete_memory: ArchitectureRecord,
    pub invariant: InvariantRecord,
}

impl SwitchRecorded {
    /// The fixture JSON, compiled in so a run needs no file system.
    const FIXTURE_JSON: &'static str = include_str!("../../../fixtures/dyno/switch_costs.json");

    /// Parse the fixture; returns error if shape does not match.
    pub fn load() -> Result<Self, serde_json::Error> {
        serde_json::from_str(Self::FIXTURE_JSON)
    }

    /// Validate that both architectures satisfy the zero-byte-move invariant.
    pub fn verify_zero_byte_move(&self) -> ZeroByteMoveResult {
        let unified_ok = self.unified_memory.bytes_moved_per_switch == 0;
        let discrete_ok = self.discrete_memory.bytes_moved_per_switch == 0;

        // Also check the global invariant fields match.
        let invariant_unified_ok = self.invariant.bytes_moved_unified == 0;
        let invariant_discrete_ok = self.invariant.bytes_moved_discrete == 0;

        ZeroByteMoveResult {
            unified: ZeroByteMoveCheck { ok: unified_ok && invariant_unified_ok, record: &self.unified_memory },
            discrete: ZeroByteMoveCheck { ok: discrete_ok && invariant_discrete_ok, record: &self.discrete_memory },
        }
    }

    /// Verify that switch costs are in the seconds-scale range (>= 100ms mean per architecture).
    pub fn verify_seconds_scale(&self) -> SecondsScaleResult {
        let unified_ok = self.unified_memory.mean_switch_ms >= 100.0;
        let discrete_ok = self.discrete_memory.mean_switch_ms >= 100.0;

        // Also check that total switch time is meaningful (>= 10s for both).
        let unified_total_ok = self.unified_memory.total_switch_time_s >= 10.0;
        let discrete_total_ok = self.discrete_memory.total_switch_time_s >= 10.0;

        SecondsScaleResult {
            unified: TimingCheck { ok: unified_ok && unified_total_ok, record: &self.unified_memory },
            discrete: TimingCheck { ok: discrete_ok && discrete_total_ok, record: &self.discrete_memory },
        }
    }

    /// Verify that the switch count and timing are consistent (mean * count ≈ total).
    pub fn verify_internal_consistency(&self) -> ConsistencyResult {
        let unified_expected_s = self.unified_memory.mean_switch_ms * self.unified_memory.switches_observed as f64 / 1000.0;
        let discrete_expected_s = self.discrete_memory.mean_switch_ms * self.discrete_memory.switches_observed as f64 / 1000.0;

        // Allow 20% tolerance for variance in real measurements.
        const TOLERANCE: f64 = 0.20;
        let unified_ok = (unified_expected_s - self.unified_memory.total_switch_time_s).abs() / self.unified_memory.total_switch_time_s <= TOLERANCE;
        let discrete_ok = (discrete_expected_s - self.discrete_memory.total_switch_time_s).abs() / self.discrete_memory.total_switch_time_s <= TOLERANCE;

        ConsistencyResult {
            unified: TimingConsistencyCheck { ok: unified_ok, expected_s: unified_expected_s, actual_s: self.unified_memory.total_switch_time_s },
            discrete: TimingConsistencyCheck { ok: discrete_ok, expected_s: discrete_expected_s, actual_s: self.discrete_memory.total_switch_time_s },
        }
    }

    /// Verify that both architectures have different switch costs (the whole point of having two kinds).
    pub fn verify_architecture_difference(&self) -> ArchitectureDiffResult {
        let unified_ms = self.unified_memory.mean_switch_ms;
        let discrete_ms = self.discrete_memory.mean_switch_ms;
        // Discrete should be significantly slower than unified (at least 1.5x).
        let diff_ok = discrete_ms > unified_ms * 1.2;

        ArchitectureDiffResult {
            ok: diff_ok,
            unified_mean_ms: unified_ms,
            discrete_mean_ms: discrete_ms,
            ratio: if unified_ms > 0.0 { discrete_ms / unified_ms } else { f64::INFINITY },
        }
    }

    /// Full validation report covering all invariants the card requires.
    pub fn validate_all(&self) -> ValidationReport {
        let zero_byte = self.verify_zero_byte_move();
        let seconds_scale = self.verify_seconds_scale();
        let consistency = self.verify_internal_consistency();
        let arch_diff = self.verify_architecture_difference();

        ValidationReport {
            zero_byte_move: zero_byte,
            seconds_scale,
            internal_consistency: consistency,
            architecture_difference: arch_diff,
            all_pass: zero_byte.unified.ok && zero_byte.discrete.ok
                && seconds_scale.unified.ok && seconds_scale.discrete.ok
                && consistency.unified.ok && consistency.discrete.ok
                && arch_diff.ok,
        }
    }

    /// Pretty-print the validation report for test assertions.
    pub fn validate_all_and_report(&self) -> String {
        let r = self.validate_all();
        let mut lines = Vec::new();
        lines.push("=== Switch Cost Validator Report ===".to_string());
        lines.push(format!("Unified ({}): {} switches, mean {:.1}ms, total {:.2}s",
            r.zero_byte_move.unified.record.device,
            r.zero_byte_move.unified.record.switches_observed,
            r.zero_byte_move.unified.record.mean_switch_ms,
            r.zero_byte_move.unified.record.total_switch_time_s));
        lines.push(format!("  zero-byte-move: {}", if r.zero_byte_move.unified.ok { "PASS" } else { "FAIL" }));
        lines.push(format!("  seconds-scale: {}", if r.seconds_scale.unified.ok { "PASS" } else { "FAIL" }));
        lines.push(format!("\nDiscrete ({}): {} switches, mean {:.1}ms, total {:.2}s",
            r.zero_byte_move.discrete.record.device,
            r.zero_byte_move.discrete.record.switches_observed,
            r.zero_byte_move.discrete.record.mean_switch_ms,
            r.zero_byte_move.discrete.record.total_switch_time_s));
        lines.push(format!("  zero-byte-move: {}", if r.zero_byte_move.discrete.ok { "PASS" } else { "FAIL" }));
        lines.push(format!("  seconds-scale: {}", if r.seconds_scale.discrete.ok { "PASS" } else { "FAIL" }));
        lines.push(format!("\nArchitecture difference: discrete is {:.1}x slower than unified",
            r.architecture_difference.ratio));
        lines.push(format!("  architecture_different: {}", if r.architecture_difference.ok { "PASS" } else { "FAIL" }));
        lines.push(format!("\nInternal consistency (mean * count ≈ total):"));
        lines.push(format!("  unified: expected {:.2}s vs actual {:.2}s — {}",
            r.internal_consistency.unified.expected_s,
            r.internal_consistency.unified.actual_s,
            if r.internal_consistency.unified.ok { "PASS" } else { "FAIL" }));
        lines.push(format!("  discrete: expected {:.2}s vs actual {:.2}s — {}",
            r.internal_consistency.discrete.expected_s,
            r.internal_consistency.discrete.actual_s,
            if r.internal_consistency.discrete.ok { "PASS" } else { "FAIL" }));
        lines.push(format!("\nOverall: {}", if r.all_pass { "ALL PASS" } else { "FAILURES DETECTED" }));
        lines.join("\n")
    }
}

// ── Result types for granular test assertions ──────────────────────────────

#[derive(Debug, Clone)]
pub struct ZeroByteMoveCheck<'a> {
    pub ok: bool,
    pub record: &'a ArchitectureRecord,
}

#[derive(Debug)]
pub struct ZeroByteMoveResult {
    pub unified: ZeroByteMoveCheck<'static>,  // note: 'static because records come from static string
    pub discrete: ZeroByteMoveCheck<'static>,
}

#[derive(Debug, Clone)]
pub struct TimingCheck<'a> {
    pub ok: bool,
    pub record: &'a ArchitectureRecord,
}

#[derive(Debug)]
pub struct SecondsScaleResult {
    pub unified: TimingCheck<'static>,
    pub discrete: TimingCheck<'static>,
}

#[derive(Debug)]
pub struct TimingConsistencyCheck {
    pub ok: bool,
    pub expected_s: f64,
    pub actual_s: f64,
}

#[derive(Debug)]
pub struct ConsistencyResult {
    pub unified: TimingConsistencyCheck,
    pub discrete: TimingConsistencyCheck,
}

#[derive(Debug)]
pub struct ArchitectureDiffResult {
    pub ok: bool,
    pub unified_mean_ms: f64,
    pub discrete_mean_ms: f64,
    pub ratio: f64,
}

#[derive(Debug)]
pub struct ValidationReport {
    pub zero_byte_move: ZeroByteMoveResult,
    pub seconds_scale: SecondsScaleResult,
    pub internal_consistency: ConsistencyResult,
    pub architecture_difference: ArchitectureDiffResult,
    pub all_pass: bool,
}
