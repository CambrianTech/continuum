//! Vision SIDECAR lane (#106): a small VL model serving BESIDE the persona lane
//! so every persona has eyes even when the mind's own model is text-only.
//!
//! The main lane serves ONE model (the residents' mind — e.g. Devstral). A
//! text-only mind cannot receive pixels, and the sensory bridge
//! (`VisionDescriptionService` → `cognition/vision-describe`) needs a
//! vision-capable endpoint to turn an observe/look image into words. Before
//! this module, a headless box with a text mind had NO local vision endpoint:
//! `vision_ready: false`, every describe skipped all candidates, and the
//! persona's eyes (the connected eye-node, `perception/observe`) delivered
//! pixels nobody could interpret.
//!
//! The sidecar reuses [`EphemeralServingLane`] (the eval-lane primitive:
//! Drop-kills its child, own scanned port, never touches the live lane) but
//! holds it LONG-LIVED under the serving daemon's ownership. Placement is
//! [`LanePlacement::Cpu`] by design, not fallback: on a single GPU two resident
//! models OOM the Metal command buffer at decode (#59/#175 lesson), and a
//! describe is an occasional, seconds-tolerant call — the misfit-toy CPU RAM is
//! the right home. Promotion to a governed GPU share is the #173/#126 arc.
//!
//! Decision logic is PURE (unit-tested); the daemon calls [`ensure_sidecar`]
//! from its reconcile with the decision's plan. Every "no" is a NAMED reason
//! probed loud — a persona without eyes is a diagnosable state, never a silent
//! one ([[fallbacks-are-illegal-fail-loud]]).

use std::num::NonZeroU32;
use std::path::PathBuf;

use crate::inference::llama_server::{
    vision_lane_ready, EphemeralServingLane, LanePlacement, ServingTarget,
};
use crate::model_registry::types::Model;
use crate::model_registry::Capability;

/// Port scan base for the vision sidecar — decimal-distant from the live lane
/// (58057) and the eval lane's scan range so a port-collision never routes a
/// describe at the wrong model.
pub const VISION_SIDECAR_BASE_PORT: u16 = 58091;

pub mod describe;

// SIDECAR_OVERHEAD_BYTES (a flat 2 GiB for "mmproj + KV + compute buffers") is GONE.
// It was a SECOND way to size this one holder, standing beside the calculated model
// every other consumer uses — so the gate deciding whether the sidecar may spawn and
// the ledger reporting what it holds disagreed by construction, and no test could
// catch it because neither was wrong on its own terms. The gate now calls
// `serving_footprints::resident_bytes_for`, which derives all three of those terms
// (projector, KV at the served window, compute reserve) from the model instead of
// asserting a constant that is far too large for a 2B and far too small for a 30B.

/// A vision row that can actually stand up as the sidecar: artifacts ON DISK
/// (no network fetch inside a reconcile — `models/pull` is the operator/persona
/// verb for that), projector included.
#[derive(Debug, Clone)]
pub struct SidecarCandidate {
    pub model: Model,
    pub gguf: PathBuf,
    pub mmproj: PathBuf,
    /// Weights size on disk — reported for the probe, no longer the budget itself.
    pub weights_bytes: u64,
    /// The window it serves one describe in: its projector's image bound plus the describe contract
    /// ([`describe::window`]).
    pub window: NonZeroU32,
    /// FULL residency this candidate would hold at `window` on one lane, from
    /// the ONE calculation every other consumer uses. This is the gate.
    pub need_bytes: u64,
}

/// Why no sidecar can (or need) come up. Every variant is a teaching string in
/// the probe — the difference between "personas are blind" and "personas are
/// blind BECAUSE X; do Y".
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SidecarVerdict {
    /// The MAIN lane already sees (a VL mind) — no sidecar needed.
    MainLaneSees,
    /// Stand this candidate up.
    Spawn,
    /// No local vision row has its artifacts on disk. Names what was skipped.
    NoCandidate { skipped: Vec<String> },
    /// A candidate exists but free host memory can't hold it alongside the
    /// live lane. Real numbers, so the operator sees the actual gap.
    NoBudget { need_bytes: u64, free_bytes: u64 },
}

/// Pure decision: should the daemon stand up a vision sidecar this reconcile?
///
/// `main_vision_ready` is the reconcile's verdict on the LIVE lane;
/// `candidate` is the best on-disk vision row (or the skip reasons);
/// `free_host_bytes` is the LIVE available-memory read (never a cached plan
/// figure — the eval-lane SIGKILL lesson).
pub fn plan_sidecar(
    main_vision_ready: bool,
    candidate: Result<&SidecarCandidate, &[String]>,
    free_host_bytes: u64,
) -> SidecarVerdict {
    if main_vision_ready {
        return SidecarVerdict::MainLaneSees;
    }
    match candidate {
        Err(skipped) => SidecarVerdict::NoCandidate {
            skipped: skipped.to_vec(),
        },
        Ok(c) => {
            // The candidate arrives already sized by `resident_bytes_for`; this is a
            // pure comparison, so the gate cannot drift from the ledger.
            if free_host_bytes < c.need_bytes {
                SidecarVerdict::NoBudget {
                    need_bytes: c.need_bytes,
                    free_bytes: free_host_bytes,
                }
            } else {
                SidecarVerdict::Spawn
            }
        }
    }
}

/// Find the best on-disk vision candidate among `rows`, excluding the model the
/// MAIN lane serves (that case is `MainLaneSees` or "pin it" territory, never a
/// duplicate second copy of the same weights). Returns the first row whose GGUF
/// AND mmproj both resolve locally, or the named skip reasons for the probe.
/// Sidecar candidates that FAILED their verifiable-sight check this process —
/// a row can claim Vision and carry artifacts yet still come up sightless (the
/// projector/arch mismatch shape: "--mmproj was passed but /props reports
/// modalities.vision=false"). Without this memory the daemon respawned the same
/// failing candidate every reconcile tick — measured 2026-08-26: a 15GB non-VL
/// pick churned in a spawn/kill loop that starved the MAIN lane below plan, so
/// serving never became ready and the whole boot was lost. Fail once, remember,
/// fall through to the next candidate. Per-process: a reboot retries honestly.
fn failed_this_process() -> &'static dashmap::DashSet<String> {
    static FAILED: std::sync::OnceLock<dashmap::DashSet<String>> = std::sync::OnceLock::new();
    FAILED.get_or_init(dashmap::DashSet::new)
}

/// Record a candidate's sight-check failure so [`find_candidate`] skips it.
pub fn mark_candidate_failed(model_id: &str) {
    failed_this_process().insert(model_id.to_string());
}

pub fn find_candidate(
    rows: &[Model],
    active_model: Option<&str>,
    pinned_off: &[String],
) -> Result<SidecarCandidate, Vec<String>> {
    let mut skipped = Vec::new();
    for m in rows {
        if !m.has(Capability::Vision) {
            continue;
        }
        // The operator's OFF pin (serving/unload) binds the sidecar too: the M5,
        // 2026-09-20 17:49Z, unloaded a 35B and the sidecar re-admitted it as the vision
        // provider forty seconds later, 20 GB the main lane then could not have.
        if pinned_off.iter().any(|p| p == &m.id) {
            skipped.push(format!("{}: pinned off by the operator (serving/unload)", m.id));
            continue;
        }
        if failed_this_process().contains(&m.id) {
            skipped.push(format!("{}: failed its sight check this boot — not retried", m.id));
            continue;
        }
        if active_model == Some(m.id.as_str()) {
            skipped.push(format!("{}: is the main lane's model", m.id));
            continue;
        }
        let Some(gguf) = crate::model_registry::artifacts::resolve_gguf_for_model(m) else {
            skipped.push(format!("{}: no local GGUF", m.id));
            continue;
        };
        let Some(mmproj) = crate::model_registry::artifacts::resolve_mmproj_for_model(m) else {
            skipped.push(format!("{}: no mmproj projector on disk", m.id));
            continue;
        };
        let weights_bytes = match std::fs::metadata(&gguf) {
            Ok(md) if md.len() > 0 => md.len(),
            Ok(_) => {
                skipped.push(format!("{}: GGUF empty at {}", m.id, gguf.display()));
                continue;
            }
            Err(e) => {
                skipped.push(format!("{}: GGUF unreadable at {}: {e}", m.id, gguf.display()));
                continue;
            }
        };
        // Size it HERE, through the one shared calculation, so the candidate carries a
        // number the ledger would agree with. A row that cannot be sized is skipped
        // rather than admitted on a guess — refusing to spawn is recoverable, spawning
        // into memory we never accounted for is the mid-load SIGKILL.
        let mut sized = m.clone();
        sized.weights_bytes = Some(weights_bytes);
        if sized.mmproj_bytes.is_none() {
            sized.mmproj_bytes = std::fs::metadata(&mmproj).ok().map(|md| md.len());
        }
        let window = match llama::projector::image_max_tokens(&mmproj) {
            Ok(image) => describe::window(image),
            Err(refused) => {
                skipped.push(format!("{}: {refused}", m.id));
                continue;
            }
        };
        let Some(need_bytes) =
            crate::inference::serving_footprints::resident_bytes_for(&sized, window.get(), 1)
        else {
            skipped.push(format!("{}: cannot be sized (no footprint for row)", m.id));
            continue;
        };
        return Ok(SidecarCandidate {
            model: sized,
            gguf,
            mmproj,
            weights_bytes,
            window,
            need_bytes,
        });
    }
    Err(skipped)
}

/// The verified, live sidecar the snapshot publishes: the routing address and
/// the model it serves. Existence == the multimodal endpoint ANSWERED
/// (`/props modalities.vision`), never just "a process spawned".
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SidecarLane {
    pub base_url: String,
    pub model_id: String,
    pub sight: Sight,
}

/// Where a node's verified sight is served.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sight {
    /// The main lane's own model sees: vision holds nothing beyond it.
    MainLane,
    /// A describe sidecar beside it, one lane at this window.
    Sidecar { window: NonZeroU32 },
}

impl Sight {
    /// The sidecar's window, when sight is a sidecar.
    pub fn sidecar_window(self) -> Option<NonZeroU32> {
        match self {
            Self::MainLane => None,
            Self::Sidecar { window } => Some(window),
        }
    }
}

/// Bring the sidecar up (or verify the existing one), long-lived in `slot`.
///
/// Idempotent per reconcile tick: an existing lane serving the planned model
/// whose multimodal endpoint still answers is kept as-is (no churn); a dead,
/// wrong-model, or sight-lost lane is dropped (child killed via `Drop`) and
/// respawned. Any failure returns the NAMED reason and leaves `slot` empty —
/// the snapshot then publishes `vision_ready: false` honestly.
pub async fn ensure_sidecar(
    slot: &mut Option<EphemeralServingLane>,
    cand: &SidecarCandidate,
) -> Result<SidecarLane, String> {
    // Keep a healthy incumbent: same model + endpoint still claims sight.
    if let Some(existing) = slot.as_ref() {
        match existing.multimodal_support().await {
            Ok(props) => {
                let verified = matches!(vision_lane_ready(true, true, props), Ok(true)); // an incumbent that cannot verify sight is replaced
                if verified
                    && existing.active_model().await.ok().flatten().as_deref()
                        == Some(cand.model.id.as_str())
                {
                    return Ok(SidecarLane {
                        base_url: existing.v1_url(),
                        model_id: cand.model.id.clone(),
                        sight: Sight::Sidecar { window: cand.window },
                    });
                }
            }
            Err(_) => { /* dead lane — fall through to respawn */ }
        }
        // Wrong model / lost sight / unreachable: drop kills the child.
        *slot = None;
    }

    let target = ServingTarget {
        // Single-purpose lane: no citizen population to derive from — the
        // declared cold-start prior is the honest value (restore-economy 1.b).
        host_prompt_cache_mib: crate::inference::lane_args::CACHE_RAM_MIB,
        model: cand.model.clone(),
        context_window: cand.window.get(),
        lanes: 1,
        resident_minds: 1,
        adapters: Vec::new(),
        placement: LanePlacement::Cpu,
        expert_placement: None,
        resident_override: None, // vision sidecar serves as-shipped; no device-fit override
        // THE role this field exists for: the sidecar keeps its own eyes.
        vision_sidecar: true,
    };
    let lane = EphemeralServingLane::spawn(&target, VISION_SIDECAR_BASE_PORT)
        .await
        .map_err(|e| format!("sidecar spawn failed: {e}"))?;

    // ENDPOINT truth (#106): only the process itself can confirm the projector
    // loaded. Unverifiable ≠ working.
    let props = lane
        .multimodal_support()
        .await
        .map_err(|e| format!("sidecar up but /props unreadable: {e}"))?;
    match vision_lane_ready(true, true, props) {
        Ok(true) => {
            let out = SidecarLane {
                base_url: lane.v1_url(),
                model_id: cand.model.id.clone(),
                sight: Sight::Sidecar { window: cand.window },
            };
            *slot = Some(lane);
            Ok(out)
        }
        Ok(false) => Err("sidecar row lost its Vision declaration mid-spawn".to_string()),
        Err(why) => Err(format!("sidecar cannot verifiably see: {why}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model_registry::types::Model;

    fn vision_row(id: &str) -> Model {
        use crate::model_registry::types::{Arch, MultiPartyChatStrategy};
        let mut capabilities = std::collections::BTreeSet::new();
        capabilities.insert(Capability::Vision);
        Model {
            weights_bytes: None,
            mmproj_bytes: None,
            id: id.to_string(),
            name: None,
            provider: crate::inference::llama_server::PROVIDER_ID.to_string(),
            arch: Arch::Qwen2,
            context_window: 32_768,
            max_output_tokens: 4096,
            tokens_per_second: 0.0,
            capabilities,
            cost_input_per_1k: 0.0,
            cost_output_per_1k: 0.0,
            gguf_hint: None,
            hf_source: None,
            gguf_local_path: None,
            chat_template: None,
            stop_sequences: Vec::new(),
            multi_party_strategy: MultiPartyChatStrategy::ProperChatMlSingleParty,
            mmproj_local_path: None,
            parameter_count: 0,
            sampling: crate::model_registry::types::ModelSampling::default(),
            persona_serving_eligible: true,
            serving: Default::default(), // test/fixture literal: substrate defaults (text-only main lane, unverified kv-shift)
        }
    }

    // what this catches (2026-09-20, the M5): a model the operator pinned OFF coming back
    // as the vision sidecar and taking the budget the main lane needed for one real turn.
    #[test]
    fn a_pinned_off_row_is_never_a_sidecar() {
        let rows = vec![vision_row("vl-model-a"), vision_row("vl-model-b")];
        let out = find_candidate(&rows, None, &["vl-model-b".to_string()]);
        let skipped = out.expect_err("no artifacts on disk in tests");
        assert!(skipped.iter().any(|s| s.starts_with("vl-model-b: pinned off")), "{skipped:?}");
        assert!(skipped.iter().any(|s| s.starts_with("vl-model-a: no local GGUF")), "the unpinned row is judged on its artifacts");
    }

    // what this catches: the sidecar must never duplicate the main lane's model
    // (a second copy of the same weights) and must skip rows with no on-disk
    // artifacts WITH a named reason — the difference between diagnosable
    // blindness and silent blindness.
    #[test]
    fn candidate_skips_active_model_and_names_artifact_gaps() {
        let rows = vec![vision_row("vl-model-a"), vision_row("vl-model-b")];
        let out = find_candidate(&rows, Some("vl-model-a"), &[]);
        // Neither resolves artifacts in a test env; the ACTIVE one is skipped
        // for being active, the other for missing artifacts.
        let skipped = out.expect_err("no artifacts on disk in tests");
        assert!(skipped
            .iter()
            .any(|s| s.contains("is the main lane's model")));
        assert!(skipped.iter().any(|s| s.contains("no local GGUF")));
    }

    // what this catches: the budget gate compares REAL free bytes against
    // weights + overhead — an over-budget spawn is refused with both numbers
    // (the eval-lane second-24B SIGKILL class), and a seeing main lane never
    // what this catches: the GATE and the LEDGER sizing one holder differently — the
    // defect this file just shed. `plan_sidecar` used to admit on `weights + 2 GiB` (a
    // flat constant, far too big for a 2B and far too small for a 30B) while the
    // resource ledger attributed the calculated residency. Two answers for one holder,
    // neither wrong on its own terms, so no test could catch the disagreement. Both now
    // call `serving_footprints::resident_bytes_for`; this pins the properties that made
    // the old constant wrong, and does it with NO FILESYSTEM — a hydrated row carries
    // its own weights_bytes, so sizing is finally testable off-disk.
    #[test]
    fn the_spawn_gate_sizes_the_sidecar_the_way_the_ledger_will() {
        // a Qwen projector's measured bound (the M5, 2026-12-11: mmproj-Qwen4-35B-A3B reads 4096)
        let window = describe::window(NonZeroU32::new(4096).expect("test: nonzero")).get();
        let mut row = vision_row("vl-7b");
        row.weights_bytes = Some(5 * 1024 * 1024 * 1024);
        row.mmproj_bytes = Some(1_400_000_000);

        let need = crate::inference::serving_footprints::resident_bytes_for(&row, window, 1)
            .expect("a hydrated row sizes without touching disk");

        assert!(
            need >= row.weights_bytes.unwrap() + row.mmproj_bytes.unwrap(),
            "the projector is resident alongside the weights — omitting it under-reports \
             a vision lane by the projector's whole size (the term the old flat overhead \
             constant blurred into a guess)"
        );
        // And it SCALES: a model an order of magnitude smaller must not be charged the
        // same margin. This is the property a constant cannot have.
        let mut small = vision_row("vl-2b");
        small.weights_bytes = Some(1024 * 1024 * 1024);
        small.mmproj_bytes = Some(400_000_000);
        let small_need =
            crate::inference::serving_footprints::resident_bytes_for(&small, window, 1)
                .unwrap();
        assert!(
            small_need < need,
            "residency must follow the model, not a fixed margin"
        );
    }

    // spawns a redundant sidecar.
    #[test]
    fn plan_gates_on_budget_and_main_lane_sight() {
        // need_bytes arrives already computed by `find_candidate` through
        // `serving_footprints::resident_bytes_for` — the SAME calculation the resource
        // ledger reports this holder with. The gate is now a pure comparison, so it
        // cannot drift from the accounting the way the old flat 2 GiB constant did.
        let cand = SidecarCandidate {
            model: vision_row("vl"),
            gguf: PathBuf::from("/x.gguf"),
            mmproj: PathBuf::from("/x-mmproj.gguf"),
            weights_bytes: 5 * 1024 * 1024 * 1024,
            window: describe::window(NonZeroU32::new(4096).expect("test: nonzero")),
            need_bytes: 6 * 1024 * 1024 * 1024,
        };
        // Main lane sees → no sidecar regardless of budget.
        assert_eq!(
            plan_sidecar(true, Ok(&cand), u64::MAX),
            SidecarVerdict::MainLaneSees
        );
        // Not enough free RAM → refused with the real gap.
        let need = cand.need_bytes;
        assert_eq!(
            plan_sidecar(false, Ok(&cand), need - 1),
            SidecarVerdict::NoBudget {
                need_bytes: need,
                free_bytes: need - 1
            }
        );
        // Enough → spawn.
        assert_eq!(plan_sidecar(false, Ok(&cand), need), SidecarVerdict::Spawn);
        // No candidate → the named reasons ride through.
        let reasons = vec!["vl: no local GGUF".to_string()];
        assert_eq!(
            plan_sidecar(false, Err(&reasons), u64::MAX),
            SidecarVerdict::NoCandidate { skipped: reasons }
        );
    }
}
