//! What whoever serves an engine asks of it, and what it answers: the in-process engine and a server process are its two
//! implementations. What only a process this core launched can answer is serving's (`llama_server::ProcessOwner`).
use std::time::Duration;

use async_trait::async_trait;

use super::{ServingTarget, StreamLayout};
// Named above the engine, to come down or turn into the engine's own values as serving is cut (card 1c5ee1a2).
use crate::inference::llama_server::{GenomeInPlace, RetirementRefusal, TemplateSample};
use crate::inference::serving_state::MultimodalSupport;
/// Typed serving-control failures. The only string is a display-only leaf
/// detail — never parsed back into control flow ([[protocols-prevent-pain]]).
#[derive(Debug, thiserror::Error)]
pub enum LlamaServerError {
    #[error("serving lifecycle request was superseded before admission")]
    Superseded,
    /// The node's in-process engine refused, by its typed cause.
    #[error(transparent)]
    InProcess(#[from] crate::inference::in_process_engine::InProcessRefusal),
    /// The server isn't answering — not yet spawned, or down. The reconcile
    /// loop treats this as "no active model" and (re)spawns, rather than failing.
    #[error("llama-server unreachable: {0}")]
    Unreachable(String),
    /// Spawn itself failed (binary missing, bad args, OS refused). Loud.
    #[error("llama-server spawn failed: {0}")]
    Spawn(String),
    /// The live engine answered, but its observed build or placement cannot serve this target.
    #[error(transparent)]
    ReadinessRefused(#[from] ReadinessRefusal),
    /// The model GGUF could not be resolved on disk for the requested id.
    #[error("no local GGUF for model '{0}'")]
    ModelNotFound(String),
    /// The server spawned but never became ready within the timeout.
    #[error("llama-server not ready after {0:?}: {1}")]
    NotReady(Duration, String),
    /// A target named a LoRA genome whose GGUF is not on disk. Loud — we never
    /// silently skip a missing `--lora` (that would serve a different genome than
    /// the plan asked for, the wrong kind of degrade)
    /// ([[fallbacks-are-illegal-fail-loud]]).
    #[error("LoRA adapter file not found: {0}")]
    AdapterNotFound(String),
    /// The incumbent engine could not be retired safely, so it was not signalled and still
    /// runs: its residents' checkpoint custody refused, or its identity could not be verified
    /// (card 931cfd22). Never a spawn failure: it neither condemns the incumbent nor rolls the
    /// engine binary back.
    #[error("retiring the incumbent engine was refused, nothing was signalled: {0}")]
    RetirementRefused(RetirementRefusal),
    /// Retirement has been signalled but exact-process exit is not yet proven.
    /// Keep admission suspended and resume observation; never blame the candidate binary.
    #[error("incumbent retirement remains unverified; endpoint suspended: {0}")]
    RetirementPending(String),
    /// The engine did not apply a host prompt-cache limit (card 494c99f1): it has no host
    /// cache, it predates the route, or it named its own refusal. Nothing was evicted.
    #[error("prompt-cache limit refused: {0}")]
    PromptCacheRefused(super::PromptCacheRefusal),

    /// The engine refused an adapter change (`/lora-adapters/{fresh,load,unload}`), by its answer.
    #[error("adapter change refused: {0}")]
    AdapterChange(AdapterChangeRefusal),
}

#[derive(Debug, Clone, thiserror::Error)]
pub enum ReadinessRefusal {
    #[error("{program} reported a debug build. Rebuild in release from the canary pin for the next system startup.")]
    DebugBuild { program: String },
    #[error("{program} admitted no GPU placement ({evidence}; residency {residency}). Check backend loading under the core. Last stderr: {stderr}")]
    CpuPlacement { program: String, evidence: &'static str, residency: String, stderr: String },
}

/// Why the engine refused an adapter change.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AdapterChangeRefusal {
    /// The adapter is active in a turn in flight (503): the change waits, nothing changed.
    Busy,
    /// Any other refusal, with the engine's status and its own words.
    Refused { status: u16, detail: String },
}

impl std::fmt::Display for AdapterChangeRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            AdapterChangeRefusal::Busy => write!(f, "the adapter is active in a turn in flight"),
            AdapterChangeRefusal::Refused { status, detail } => write!(f, "status {status}: {detail}"),
        }
    }
}


/// Checked at the endpoint's drained lifecycle-admission boundary. Once admitted,
/// the operation may settle even if newer intent arrives; its result keeps its epoch.
pub type ServingLifecycleCheck<'a> = dyn Fn() -> bool + Send + Sync + 'a;

/// Evidence for periodic observation. Startup still exercises the real decode path.
#[derive(Debug, Clone, Copy)]
pub enum Heartbeat {
    /// Only a process outside this runtime needs a synthetic request on a quiet lane.
    External,
    /// No running engine has published a ready state. This is not evidence of progress.
    Unpublished,
    /// Same incarnation, two existing observations. Waiting is distinct from a long step.
    Published {
        incarnation: crate::inference::backends::persona_scheduler::Incarnation,
        work: crate::inference::backends::persona_scheduler::Work,
        progress: Option<crate::inference::backends::persona_scheduler::Progress>,
    },
}

/// The serving-control seam. `LlamaServerProcess` is the real impl; tests use a
/// fake to exercise the pure reconcile decision without a live process.
#[async_trait]
pub trait LlamaServerControl: Send + Sync {
    /// Read existing scheduler evidence without starting an engine operation.
    fn heartbeat(&self) -> Heartbeat;
    fn stream_layout(&self) -> StreamLayout;

    /// Resident input is a native worker on one incarnation, independent of HTTP modalities.
    fn native_projection(&self) -> Option<crate::inference::backends::persona_scheduler::Incarnation> {
        None
    }

    /// Scoped physical paging uncertainty requires the normal owned-engine
    /// replacement path even when model identity and HTTP health are unchanged.
    fn paging_recovery_required(&self) -> bool {
        false
    }

    /// Finish the retained engine's readiness before comparing it with current demand.
    async fn finish_pending_readiness(&self, _current: &ServingLifecycleCheck<'_>) -> Result<(), LlamaServerError> {
        Ok(())
    }

    /// The model id the running server reports serving, or `None` if nothing is
    /// up. `Unreachable` = no server answering (a normal pre-spawn state).
    async fn active_model(&self) -> Result<Option<String>, LlamaServerError>;

    /// The LoRA genome layers the running server has loaded (sorted paths — the
    /// load identity, matching [`ServingTarget::adapter_paths`]). Empty when
    /// nothing is up or no genes are loaded. [`ensure_model_serving`] compares
    /// this against the desired set to detect a genome change (a new gene
    /// trained, or one retired) that requires a relaunch — page-in/out *within* a
    /// loaded set is per-request scale and never reaches here.
    /// `target` names the genes an adopted engine's staged adapters are matched back to.
    async fn active_adapters(&self, target: &ServingTarget) -> Result<Vec<String>, LlamaServerError>;

    /// Converge the running engine's adapter set onto `target`'s WITHOUT a relaunch:
    /// load each new gene (dormant until a request gives it a scale) and retire each one
    /// the target dropped (charter S1, card 49b5e806). The default cannot, so the genome
    /// change rides a relaunch exactly as before.
    async fn adopt_genome_in_place(
        &self,
        _target: &ServingTarget,
        _operation: &crate::inference::serving_lifecycle::ServingOperation,
    ) -> Result<GenomeInPlace, LlamaServerError> {
        Ok(GenomeInPlace::Unsupported)
    }

    /// (Re)spawn llama-server to serve `target` and block until it is ready.
    /// Switching models is a relaunch — there is no load-by-name API. The
    /// target carries the resolved model AND the host-fit served window, so the
    /// launcher never re-resolves or re-clamps anything.
    async fn serve(&self, target: &ServingTarget) -> Result<(), LlamaServerError>;

    /// Take the lane DOWN: the plan has no servable model (an unload suppressed the
    /// last candidate, or nothing on disk can speak). Kills the child we own and
    /// reclaims the canonical port from an adopted holder, so "node is idle" means
    /// the VRAM is actually free — measured 2026-09-06 on the 5090 (BigMama):
    /// `serving/unload` answered "freed model from VRAM; node is idle" while the
    /// llama-server stayed alive, and the next pin spawned a SECOND server beside
    /// it. Default is a no-op so test fakes that never model a process still compile.
    async fn idle(&self) -> Result<(), LlamaServerError> {
        Ok(())
    }

    async fn serve_if_current(
        &self,
        target: &ServingTarget,
        current: &ServingLifecycleCheck<'_>,
    ) -> Result<(), LlamaServerError> {
        if !current() {
            return Err(LlamaServerError::Superseded);
        }
        self.serve(target).await
    }

    async fn idle_if_current(
        &self,
        current: &ServingLifecycleCheck<'_>,
    ) -> Result<(), LlamaServerError> {
        if !current() {
            return Err(LlamaServerError::Superseded);
        }
        self.idle().await
    }

    /// The REAL per-slot context window the running server serves, read from
    /// `/props` (`default_generation_settings.n_ctx`). This is the AUTHORITATIVE
    /// model metadata: llama.cpp pads the launch per-slot window (`-c / --parallel`)
    /// UP to a 256-multiple internally, so only the process can report what each
    /// slot will actually accept. The daemon reads this after a ready reconcile and
    /// stamps it onto [`ServingSnapshot::served_context_window`], so every persona
    /// budgets its prompt to the truth instead of the planner's drifting window
    /// (which overflows the slot → 500 "Compute error"). `Unreachable` = no server
    /// answering (pre-spawn), or a ready server whose `/props` shape is missing
    /// `n_ctx` (a loud invariant violation — never a guessed window).
    async fn served_context_window(&self) -> Result<u32, LlamaServerError>;

    /// The tokens the engine's KV holds in all, from `/props` `context_geometry.allocated_tokens`
    /// (`llama_n_ctx`): the ONE shared pool under `--kv-unified`, the sum of the slots without
    /// it. Never `n_ctx` x slots: under a unified cache the fork caps each slot's `n_ctx` at the
    /// model's trained window (server-context.cpp, "the slot context exceeds the training
    /// context"), so `n_ctx` reads 32,768 on a 65,536 pool (IntelMac, 2026-11-03 07:32Z).
    /// The whole geometry in one read: the pool and the most one sequence may hold
    /// (`context_geometry.max_tokens_per_sequence`), so no reader derives a sequence's limit from
    /// how the engine was launched.
    async fn served_geometry(&self) -> Result<crate::inference::weight_residency::ContextGeometry, LlamaServerError>;

    /// The REAL number of continuous-batching slots the running server serves,
    /// read from its own `/props` (`total_slots`) — the LANE sibling of
    /// [`Self::served_context_window`], and for the same reason.
    ///
    /// # Why this must be probed and not remembered (measured 2026-08-19)
    ///
    /// The adopt-or-relaunch decision has two operands. The window one always
    /// asked the process. The lane one asked `current_serving().lanes` — our own
    /// process-local snapshot. For a lane THIS core spawned those agree, so the
    /// asymmetry was invisible. For a lane it did NOT spawn — a **past form of
    /// ourself**, surviving a crash on the canonical port and named in our own
    /// custody record — the snapshot describes nothing, and a healthy 4-lane
    /// 27B was declined, reaped, and rebuilt over ~110s only to come back at 3
    /// lanes and a smaller window than the lane that was already there.
    ///
    /// One operand asking the lane and the other asking our memory of it is the
    /// whole defect. Both now ask the lane.
    ///
    /// Error policy is deliberately identical to the window's: a probe failure
    /// returns `Err` and the CALLER treats it as "lanes OK" so a transient
    /// `/props` hiccup can never spuriously relaunch a healthy lane. `Ok(0)`
    /// means the server named no slot count — nothing to compare, not zero
    /// capacity ([[an-absence-is-an-unfinished-measurement]]).
    async fn served_lanes(&self) -> Result<u32, LlamaServerError>;

    /// The engine build the running server reports (`/props` `build_info`, e.g.
    /// `b10765-965d38a90`): the fourth adopt-or-relaunch operand, asked of the lane like the
    /// window and the lanes (card 7c5f139d). `Ok(None)` = the server names none (a fake or
    /// remote control, or an engine without the field): nothing to compare.
    async fn served_engine_build(&self) -> Result<Option<String>, LlamaServerError> {
        Ok(None)
    }

    /// The engine process serving this endpoint now ([`EngineIncarnation`]: pid + OS start
    /// time + port), owned or adopted, read from the lane pidfile and its registry record:
    /// what a `/props` reading is evidence about. `None` = unknown (a fake or remote control,
    /// no pidfile, a record without a start time): no reading outlives a probe error then.
    ///
    /// [`EngineIncarnation`]: crate::inference::engine_residency::EngineIncarnation
    fn served_incarnation(&self) -> Option<crate::inference::engine_residency::EngineIncarnation> {
        None
    }

    /// The chat template observed through this endpoint's own
    /// `/apply-template` and `/tokenize`: each probe message and the tokens it added
    /// (`llama_server::template_overhead`). `None` = not measured (a
    /// fake or remote control, or an engine whose endpoints did not answer).
    async fn served_template_overhead(&self) -> Option<Vec<TemplateSample>> {
        None
    }

    /// The multimodal capabilities the running server ITSELF reports in `/props`
    /// (`modalities.vision` / `modalities.audio`) — the endpoint-side truth of
    /// whether the `--mmproj` projector actually loaded (#106). `Ok(None)` means
    /// the server answered but its `/props` carries no `modalities` block (an
    /// older llama-server build, or a fake control that doesn't probe) — the
    /// caller must treat that as UNVERIFIED, never as "vision works". Default
    /// impl returns `Ok(None)` so fakes/remote controls stay honest by
    /// construction.
    async fn multimodal_support(&self) -> Result<Option<MultimodalSupport>, LlamaServerError> {
        Ok(None)
    }

    /// Move the running engine's host prompt-cache limit to `limit_mib` (fork route
    /// `POST /prompt-cache/limit`, 9269444f6): the cache evicts its oldest states to fit and the
    /// receipt says what it holds and what it freed. Serving's reclaim lowers it before its heavy
    /// levers (tier-down, unload), card 494c99f1. A refusal is typed
    /// ([`LlamaServerError::PromptCacheRefused`]); nothing was evicted then.
    async fn set_prompt_cache_limit(&self, limit_mib: std::num::NonZeroU64) -> Result<super::PromptCacheLimit, LlamaServerError>;

    /// Prove the GPU DECODE path works, not just that the HTTP server is up. A
    /// llama-server can answer `/health`, `/v1/models` and `/props` with 200
    /// while EVERY `llama_decode` returns 500 "Compute error" — observed live in
    /// a 47-min-old orphan reclaimed from a SIGKILLed core, whose Metal compute
    /// context had gone bad. `/models` proves the listener thread is alive; only
    /// an actual generation proves the model can think. This runs a trivial
    /// 1-token completion and returns `true` iff it succeeds — the readiness
    /// signal `/health` alone cannot give. Any error (unreachable, non-200,
    /// compute error) → `false`: "this lane cannot decode", which the caller
    /// turns into reap + respawn rather than adopting a wedged server.
    async fn decode_smoke_ok(&self) -> bool;

    /// Does THIS control own the running child (we spawned it), versus pointing
    /// at a server some other process launched (an adopted orphan)? The adopt
    /// decision trusts a child we spawned and verified at [`wait_ready`], but
    /// must decode-smoke-probe an orphan we did not — that orphan is exactly the
    /// one that can be compute-wedged. Default `false` (a fake/remote control
    /// owns no local child) so the conservative path (probe before adopt) is the
    /// default.
    fn owns_child(&self) -> bool {
        false
    }

    /// The flag this control's stderr watcher raises when the running lane proves itself
    /// WEDGED — a slot reporting arithmetically impossible progress (see
    /// [`crate::inference::wedge`]). The serving daemon polls it on its tick and owns the
    /// response; the watcher only reports, so lane lifecycle stays with exactly one owner.
    ///
    /// `None` for a control with nobody to report to: a fake, a remote control, or an
    /// ephemeral eval lane that tears down its own process. Default `None` keeps that the
    /// honest answer rather than a silently-never-raised flag.
    fn wedge_flag(&self) -> Option<crate::inference::wedge::WedgeFlag> {
        None
    }
}
