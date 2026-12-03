//! Vision SIDECAR lane (#106): a small VL model serving BESIDE the persona lane
//! so every persona has eyes even when the mind's own model is text-only.
//!
//! The main lane serves ONE model (the residents' mind — e.g. Devstral). A
//! text-only mind cannot receive pixels, and the sensory bridge
//! (`VisionDescriptionService` → `cognition/vision-describe`) needs a
//! vision-capable endpoint to turn an observe/look image into words. Before
//! this module, a headless box with a text mind had NO local vision endpoint:
//! no vision endpoint, every describe skipped all candidates, and the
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
    vision_lane_ready, EphemeralServingLane, LanePlacement, LlamaServerError, ServingTarget,
};
use crate::model_registry::types::Model;
use crate::inference::vision_demand::VisionNeed;
use crate::model_registry::Capability;

/// Port scan base for the vision sidecar — decimal-distant from the live lane
/// (58057) and the eval lane's scan range so a port-collision never routes a
/// describe at the wrong model.
pub const VISION_SIDECAR_BASE_PORT: u16 = 58091;

// SIDECAR_CTX (a flat 8,192-token window "for one image + a short instruction") is GONE (card
// ea0cc485): the window is the largest request the model has been measured to need
// (`vision_demand`), counted by the fork's own tokenizer at admission. With no recorded need no
// sidecar runs; a larger need relaunches it at the new window.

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
/// verb for that), projector included. Sized per window by [`plan_sidecar`].
#[derive(Debug, Clone)]
pub struct SidecarCandidate {
    /// The row, hydrated with its on-disk weights and projector sizes.
    pub model: Model,
    pub gguf: PathBuf,
    pub mmproj: PathBuf,
    /// Weights size on disk — reported for the probe, no longer the budget itself.
    pub weights_bytes: u64,
}

/// Why no sidecar can (or need) come up. Every variant is a teaching string in
/// the probe — the difference between "personas are blind" and "personas are
/// blind BECAUSE X; do Y".
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SidecarVerdict {
    /// The MAIN lane already sees (a VL mind) — no sidecar needed.
    MainLaneSees,
    /// Stand this candidate up at `window`, where it holds `need_bytes`.
    Spawn { window: NonZeroU32, need_bytes: u64 },
    /// No request has measured what this candidate must hold: it is published as pending, and
    /// the first request's admission records the need that sizes it.
    AwaitingDemand,
    /// No local vision row has its artifacts on disk. Names what was skipped.
    NoCandidate { skipped: Vec<String> },
    /// The candidate's residency cannot be calculated (no footprint, or an unresolved projector
    /// size): refused rather than admitted on a guess.
    Unsized { window: NonZeroU32 },
    /// A candidate exists but free host memory can't hold it at the needed window alongside
    /// the live lane. Real numbers, so the operator sees the actual gap.
    NoBudget { window: NonZeroU32, need_bytes: u64, free_bytes: u64 },
}

/// Pure decision: should the daemon stand up a vision sidecar this reconcile, and at what window?
///
/// `main_vision_ready` is the reconcile's verdict on the LIVE lane;
/// `candidate` is the best on-disk vision row (or the skip reasons);
/// `need` is the candidate's recorded demand (`vision_demand::need_for`);
/// `free_host_bytes` is the LIVE available-memory read (never a cached plan
/// figure — the eval-lane SIGKILL lesson).
pub fn plan_sidecar(
    main_vision_ready: bool,
    candidate: Result<&SidecarCandidate, &[String]>,
    need: Option<VisionNeed>,
    free_host_bytes: u64,
) -> SidecarVerdict {
    if main_vision_ready {
        return SidecarVerdict::MainLaneSees;
    }
    let c = match candidate {
        Err(skipped) => {
            return SidecarVerdict::NoCandidate {
                skipped: skipped.to_vec(),
            }
        }
        Ok(c) => c,
    };
    let Some(need) = need else {
        return SidecarVerdict::AwaitingDemand;
    };
    let window = need.window;
    // Sized through the one shared calculation at the needed window, so the gate cannot drift
    // from the ledger, which charges the snapshot's served window the same way.
    let Some(need_bytes) =
        crate::inference::serving_footprints::resident_bytes_for(&c.model, window.get(), 1)
    else {
        return SidecarVerdict::Unsized { window };
    };
    if free_host_bytes < need_bytes {
        return SidecarVerdict::NoBudget {
            window,
            need_bytes,
            free_bytes: free_host_bytes,
        };
    }
    SidecarVerdict::Spawn { window, need_bytes }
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
        let weights_bytes = match std::fs::metadata(&gguf).map(|md| md.len()) {
            Ok(len) if len > 0 => len,
            read => {
                skipped.push(format!("{}: GGUF unreadable or empty at {} ({read:?})", m.id, gguf.display()));
                continue;
            }
        };
        let mut sized = m.clone();
        sized.weights_bytes = Some(weights_bytes);
        if sized.mmproj_bytes.is_none() {
            sized.mmproj_bytes = std::fs::metadata(&mmproj).ok().map(|md| md.len());
        }
        return Ok(SidecarCandidate {
            model: sized,
            gguf,
            mmproj,
            weights_bytes,
        });
    }
    Err(skipped)
}

/// The verified, live vision endpoint the snapshot publishes: the routing address, the model it
/// serves, and the per-slot window it serves off its own `/props`. Existence == the multimodal
/// endpoint ANSWERED (`/props modalities.vision`), never just "a process spawned".
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SidecarLane {
    pub base_url: String,
    pub model_id: String,
    pub window: u32,
}

impl SidecarLane {
    /// The verified endpoint the snapshot publishes for this lane.
    pub fn into_endpoint(self) -> crate::inference::llama_server::VisionEndpoint {
        crate::inference::llama_server::VisionEndpoint::Ready { base_url: self.base_url, model: self.model_id, window: self.window }
    }
}

/// Why the sidecar did not come up at the planned window.
#[derive(Debug, thiserror::Error)]
pub enum SidecarRefused {
    #[error("sidecar spawn failed: {0}")]
    Spawn(LlamaServerError),
    #[error("sidecar up but /props unreadable: {0}")]
    Props(LlamaServerError),
    #[error("sidecar up but its served window is unreadable: {0}")]
    Window(LlamaServerError),
    #[error("sidecar row lost its Vision declaration mid-spawn")]
    LostVision,
    #[error("sidecar cannot verifiably see: {0}")]
    CannotSee(String),
    #[error("sidecar serves a {served}-token window, below the {needed} it was launched for")]
    BelowNeed { served: u32, needed: NonZeroU32 },
}

/// Is the incumbent the sidecar the plan wants: the planned model, still seeing, at a served
/// window that holds the need? `Some(window)` when it is; `None` = drop and respawn.
async fn incumbent_holds(existing: &EphemeralServingLane, cand: &SidecarCandidate, window: NonZeroU32) -> Option<u32> {
    let props = existing.multimodal_support().await.ok()?; // unreachable = a dead lane, respawned
    // A lane whose sight cannot be confirmed is respawned; the reason is kept.
    match vision_lane_ready(true, true, props) {
        Ok(true) => {}
        Ok(false) => return None,
        Err(why) => {
            continuum_base::probe!(target: "continuum_core::inference::vision_sidecar", class = "vision.sidecar_unverified",
                model = cand.model.id.as_str(),
                why = why.as_str(),
                "the incumbent vision sidecar no longer confirms sight; respawning it",
            );
            return None;
        }
    }
    if existing.active_model().await.ok().flatten().as_deref() != Some(cand.model.id.as_str()) {
        return None;
    }
    let served = existing.served_context_window().await.ok()?; // an unreadable window cannot be shown to hold the need
    if served < window.get() {
        continuum_base::probe!(target: "continuum_core::inference::vision_sidecar", class = "vision.sidecar_outgrown",
            model = cand.model.id.as_str(),
            served,
            needed = window.get(),
            "a request measured more than the sidecar serves: relaunching it at the recorded need",
        );
        return None;
    }
    Some(served)
}

/// Bring the sidecar up at `window` (or verify the existing one), long-lived in `slot`.
///
/// Idempotent per reconcile tick: an existing lane serving the planned model whose multimodal
/// endpoint still answers at a window that holds `window` is kept as-is (no churn); a dead,
/// wrong-model, sight-lost or outgrown lane is dropped (child killed via `Drop`) and respawned at
/// `window`. Any failure returns the NAMED reason and leaves `slot` empty — the snapshot then
/// publishes no vision endpoint, honestly.
pub async fn ensure_sidecar(
    slot: &mut Option<EphemeralServingLane>,
    cand: &SidecarCandidate,
    window: NonZeroU32,
) -> Result<SidecarLane, SidecarRefused> {
    if let Some(existing) = slot.as_ref() {
        if let Some(served) = incumbent_holds(existing, cand, window).await {
            return Ok(SidecarLane {
                base_url: existing.v1_url(),
                model_id: cand.model.id.clone(),
                window: served,
            });
        }
        // Wrong model / lost sight / outgrown / unreachable: drop kills the child.
        *slot = None;
    }

    let target = ServingTarget {
        // Single-purpose lane: one job at a time in one slot. The host prompt cache holds states a slot
        // switched away from, which this lane never does, so it is granted none (card ea0cc485).
        host_prompt_cache_mib: 0,
        model: cand.model.clone(),
        context_window: window.get(),
        lanes: 1,
        adapters: Vec::new(),
        placement: LanePlacement::Cpu,
        expert_placement: None,
        resident_override: None, // vision sidecar serves as-shipped; no device-fit override
        // THE role this field exists for: the sidecar keeps its own eyes.
        vision_sidecar: true,
    };
    let lane = EphemeralServingLane::spawn(&target, VISION_SIDECAR_BASE_PORT)
        .await
        .map_err(SidecarRefused::Spawn)?;

    // ENDPOINT truth (#106): only the process itself can confirm the projector
    // loaded. Unverifiable ≠ working.
    let props = lane.multimodal_support().await.map_err(SidecarRefused::Props)?;
    match vision_lane_ready(true, true, props) {
        Ok(true) => {
            let served = lane.served_context_window().await.map_err(SidecarRefused::Window)?;
            if served < window.get() {
                return Err(SidecarRefused::BelowNeed { served, needed: window });
            }
            let out = SidecarLane {
                base_url: lane.v1_url(),
                model_id: cand.model.id.clone(),
                window: served,
            };
            *slot = Some(lane);
            Ok(out)
        }
        Ok(false) => Err(SidecarRefused::LostVision),
        Err(why) => Err(SidecarRefused::CannotSee(why)),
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

    fn window(tokens: u32) -> NonZeroU32 {
        NonZeroU32::new(tokens).expect("test window is nonzero")
    }

    fn need(tokens: u32) -> Option<VisionNeed> {
        Some(VisionNeed { window: window(tokens), ubatch_floor: None })
    }

    fn hydrated(id: &str, weights: u64, mmproj: u64) -> SidecarCandidate {
        let mut row = vision_row(id);
        row.weights_bytes = Some(weights);
        row.mmproj_bytes = Some(mmproj);
        SidecarCandidate {
            model: row,
            gguf: PathBuf::from("/x.gguf"),
            mmproj: PathBuf::from("/x-mmproj.gguf"),
            weights_bytes: weights,
        }
    }

    // what this catches: the GATE and the LEDGER sizing one holder differently (the flat
    // `weights + 2 GiB` this file shed), and a sidecar sized by a constant instead of its need:
    // the spawn's bytes are `resident_bytes_for` at the RECORDED window, so a larger need costs
    // more, and a smaller model less. Sized with no filesystem: a hydrated row carries its sizes.
    #[test]
    fn the_spawn_is_sized_at_the_recorded_need_the_way_the_ledger_will() {
        let big = hydrated("vl-7b", 5 * 1024 * 1024 * 1024, 1_400_000_000);
        let SidecarVerdict::Spawn { window: at, need_bytes } = plan_sidecar(false, Ok(&big), need(1_403), u64::MAX) else {
            panic!("a hydrated row with a need and room spawns");
        };
        assert_eq!(at, window(1_403), "the window is the recorded need, nothing added or rounded");
        assert_eq!(Some(need_bytes), crate::inference::serving_footprints::resident_bytes_for(&big.model, 1_403, 1));
        assert!(need_bytes >= 5 * 1024 * 1024 * 1024 + 1_400_000_000, "the projector is resident beside the weights");
        let SidecarVerdict::Spawn { need_bytes: grown, .. } = plan_sidecar(false, Ok(&big), need(32_768), u64::MAX) else {
            panic!("a larger need still spawns with room");
        };
        assert!(grown > need_bytes, "a larger need holds more KV: the window follows the demand");
        let small = hydrated("vl-2b", 1024 * 1024 * 1024, 400_000_000);
        let SidecarVerdict::Spawn { need_bytes: small_bytes, .. } = plan_sidecar(false, Ok(&small), need(1_403), u64::MAX) else {
            panic!("the small row spawns");
        };
        assert!(small_bytes < need_bytes, "residency follows the model, not a fixed margin");
    }

    // what this catches: a sidecar spawned at a guessed window before any request measured one
    // (the deleted SIDECAR_CTX), a seeing main lane spawning a redundant sidecar, an over-budget
    // spawn admitted (the eval-lane second-24B SIGKILL class), and an unsizable row admitted on a
    // guess. Each refusal carries its real numbers.
    #[test]
    fn no_need_no_sidecar_and_every_refusal_is_named() {
        let cand = hydrated("vl", 5 * 1024 * 1024 * 1024, 1_400_000_000);
        assert_eq!(plan_sidecar(false, Ok(&cand), None, u64::MAX), SidecarVerdict::AwaitingDemand);
        assert_eq!(plan_sidecar(true, Ok(&cand), need(1_403), u64::MAX), SidecarVerdict::MainLaneSees);
        let SidecarVerdict::Spawn { need_bytes, .. } = plan_sidecar(false, Ok(&cand), need(1_403), u64::MAX) else {
            panic!("room spawns");
        };
        assert_eq!(
            plan_sidecar(false, Ok(&cand), need(1_403), need_bytes - 1),
            SidecarVerdict::NoBudget { window: window(1_403), need_bytes, free_bytes: need_bytes - 1 }
        );
        assert_eq!(plan_sidecar(false, Ok(&cand), need(1_403), need_bytes), SidecarVerdict::Spawn { window: window(1_403), need_bytes });
        let mut unsizable = cand.clone();
        unsizable.model.mmproj_bytes = None;
        assert_eq!(plan_sidecar(false, Ok(&unsizable), need(1_403), u64::MAX), SidecarVerdict::Unsized { window: window(1_403) });
        let reasons = vec!["vl: no local GGUF".to_string()];
        assert_eq!(
            plan_sidecar(false, Err(&reasons), need(1_403), u64::MAX),
            SidecarVerdict::NoCandidate { skipped: reasons }
        );
    }
}
