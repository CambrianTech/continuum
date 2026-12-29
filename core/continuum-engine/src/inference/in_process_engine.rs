//! The node's ONE engine, in this process: one model, one persona scheduler, one decoding mind at a
//! time. Serving drives it through the same [`LlamaServerControl`] seam it drove llama-server
//! through, so planning, the snapshot and grants are unchanged; what changes is that nothing is
//! launched, nothing is reached over HTTP, and the weights load once.
//!
//! Serving owns it. It is published once ([`install`]) so the residents' adapter factory and the
//! re-home reconciler bind to the SAME handle ([`InProcessEngine::adapter`]); neither may load an
//! engine of its own.
//!
//! What it does not do yet, by name, so no caller mistakes a missing capability for a working one:
//! it switches no base while residents hold minds on it (S2 suspends them first), it has no host
//! prompt cache to resize, and its native paging and learning arrive with S2/S3.

use crate::inference::backends::persona_scheduler::lane_capture::LaneCapture;
use std::num::NonZeroU32;
use std::sync::{Arc, OnceLock};

use async_trait::async_trait;

use continuum_types::ai::adapter::AIProviderAdapter;
use crate::inference::backends::persona_scheduler::{EngineGeometry, EngineState, Incarnation, Started, Work};
use crate::inference::engine_control::{LanePlacement, PromptCacheLimit, PromptCacheRefusal, ServingTarget};
use crate::inference::engine_control::{LlamaServerControl, LlamaServerError};
use crate::inference::llamacpp_adapter::{EngineKv, EngineLaunch, LlamaCppAdapter, Offload};
use crate::inference::weight_residency::ContextGeometry;

/// Why the in-process engine refused a launch, a load or a lifecycle change.
#[derive(Debug, thiserror::Error)]
pub enum InProcessRefusal {
    #[error("the in-process engine for {model}: serving planned a zero window")]
    ZeroWindow { model: String },
    #[error("the in-process engine for {model}: serving planned no stream for any mind")]
    NoStreams { model: String },
    #[error("the in-process engine for {model}: the model's catalog ceiling allows no micro-batch")]
    NoMicroBatch { model: String },
    #[error("the in-process engine for {model}: serving's KV plan names `{cache_type}`, which this engine cannot hold")]
    KvType { model: String, cache_type: String },
    #[error("the in-process engine for {model}: {refusal}")]
    Launch { model: String, refusal: crate::inference::llamacpp_adapter::EngineLaunchRefusal },
    #[error("the engine load task failed: {0}")]
    LoadTask(#[from] tokio::task::JoinError),
    #[error("the engine did not start: {0}")]
    Start(String), // start_engine's own refusal, which is text
    #[error("the engine's driver exited while starting")]
    DriverExited,
    #[error("the in-process engine was refused: {0}")]
    Refused(Arc<str>),
    #[error("the in-process engine holds {held} and was asked for {asked}: one engine holds one base, and switching it while residents hold minds on it waits for their suspension (S2)")]
    HoldsAnotherBase { held: String, asked: String },
    #[error("the in-process engine for {model} did not become ready: {state:?}")]
    NotReady { model: String, state: EngineState },
    #[error("the in-process engine is serving residents; it goes idle only after their minds are suspended (S2), never by dropping their state")]
    ServingResidents,
}

/// One loaded engine: which model, the adapter residents share, and its live lifecycle.
struct Loaded {
    model_id: String,
    adapter: Arc<LlamaCppAdapter>,
    started: Started,
}

/// Which watchdog bound applies to this node's launch. The backends THIS build carries are a
/// compile fact (features — not OS branches in logic); the chip and GPU it actually runs on come
/// from the hardware probe, classified by the governor's own bridge (classify_silicon, whose #52
/// fix separates Intel Macs that also report Metal via the platform string's arch hint).
fn detect_device_class() -> crate::inference::micro_batch_sizing::DeviceClass {
    use crate::inference::micro_batch_sizing::DeviceClass;
    let profile = crate::inference_capability::hw_probe::probe_hardware_profile();
    if cfg!(feature = "metal") && profile.has_metal {
        return match crate::governor::types::classify_silicon(&profile) {
            crate::governor::types::TargetSilicon::MacIntelMetal => DeviceClass::MetalIntelMac,
            _ => DeviceClass::MetalAppleSilicon,
        };
    }
    if cfg!(feature = "cuda") && profile.has_cuda {
        return DeviceClass::Cuda;
    }
    // No Metal/CUDA backend this build carries on hardware that has one: nothing to bound.
    DeviceClass::Cpu
}

/// The Core's micro-batch for `model`: the engine's own batch ([`crate::inference::lane_args::micro_batch`]), lowered (never raised) by the model's own
/// catalog ceiling, and then by this node's command-buffer watchdog bound (card 42b8c483): on a device class with a MEASURED buffer timeout,
/// the ubatch is sized so one ggml-metal command buffer stays inside it. Zero allows no batch, and the launch refuses it.
pub fn micro_batch(model: &crate::model_registry::types::Model) -> u32 {
    let batch = crate::inference::lane_args::micro_batch();
    let batch = model.serving.max_ubatch.map_or(batch, |cap| cap.min(batch)); // map_or: no catalog ceiling lowers nothing
    watchdog_lowered(batch, &model.id)
}

/// The device-class watchdog bound on `batch`, inside the one owner — everything that asks for the micro-batch gets the same answer.
/// Only THIS model's own measured rate bounds it, fresh or stale (a stale point of the same model still ranks above having none);
/// another model's conservative curve is not this model's measurement. With no own rate at all, a class with a measured watchdog
/// starts from the batch MEASURED to pass there ([`crate::inference::micro_batch_sizing::safe_start_batch`]), never from the ceiling:
/// a cold start is when the 12-05 IntelMac timeout happened, and a rate that only switches on after four fresh samples cannot save it.
/// Classes without a measured bound take `batch` unchanged — and consult no rate AT ALL for them (card dcbcb741):
/// [`crate::inference::prefill_rate::measured_rate_for`] lazily loads the persisted-rate file on first call and takes its mutex,
/// work that is thrown away at once on a class whose bound is `None`.
fn watchdog_lowered(batch: u32, model_id: &str) -> u32 {
    watchdog_lowered_with(batch, detect_device_class(), || {
        let rate = crate::inference::prefill_rate::measured_rate_for(model_id);
        match rate.source {
            crate::inference::prefill_rate::RateSource::Fresh | crate::inference::prefill_rate::RateSource::Stale => rate.tps,
            _ => None, // Conservative is another model's curve; None is no evidence — both fall to the safe start
        }
    })
}

/// The same lowering with this node's device class and the model's own-rate lookup injected: the class gate runs FIRST, so a class
/// without a measured command-buffer bound never touches the rate store (card dcbcb741). Pure seam — both halves are pinned below.
fn watchdog_lowered_with<F>(batch: u32, device_class: crate::inference::micro_batch_sizing::DeviceClass, own_rate: F) -> u32
where
    F: FnOnce() -> Option<f64>,
{
    if crate::inference::micro_batch_sizing::watchdog_bound_secs(device_class).is_none() {
        return batch; // no measured command-buffer watchdog on this class: the ceiling governs, and the rate store is not touched at all
    }
    crate::inference::micro_batch_sizing::launch_batch_for(batch, own_rate(), device_class)
}

impl Loaded {
    /// Whether this engine is or will be serving. One whose context was refused, whose driver exited
    /// or whose device failed is held by nothing but this slot: serving replaces it.
    fn lives(&self) -> bool {
        self.started.state.now().lives()
    }
}

/// The ready engine and its existing per-answer publication. A refusal never closes a turn
/// window (driver::ending), so a failed request cannot wake itself by failing.
#[derive(Clone)]
pub struct ReadyEngine {
    pub incarnation: Incarnation,
    answers: tokio::sync::watch::Receiver<continuum_persona_engine::protocol::EngineSnapshot>,
}

impl ReadyEngine {
    /// Arm at refusal, before the waiter is spawned. Older answers are already accounted for.
    pub fn since_now(&self) -> Self {
        let mut armed = self.clone();
        armed.answers.borrow_and_update();
        armed
    }

    /// An engine that went away cannot answer. Its replacement is announced by the ready owner.
    pub async fn answered(mut self) {
        if self.answers.changed().await.is_err() {
            std::future::pending::<()>().await;
        }
    }

    #[cfg(any(test, feature = "test-fixtures"))]
    pub fn fixture(n: u64) -> (Self, impl Fn()) {
        let (tx, answers) = tokio::sync::watch::channel(continuum_persona_engine::protocol::EngineSnapshot {
            incarnation: n, frame: 0, observed_at_ms: 0, gpu_busy_permille: 0, longest_idle_ms: 0, minds: Vec::new(),
        });
        (Self { incarnation: Incarnation::fixture(n), answers }, move || tx.send_modify(|snapshot| snapshot.frame += 1))
    }
}

/// The in-process engine serving controls. `None` inside = nothing loaded (idle).
#[derive(Default)]
pub struct InProcessEngine {
    loaded: tokio::sync::Mutex<Option<Loaded>>,
    /// The adapter residents bind to, readable without awaiting the load lock.
    published: parking_lot::RwLock<Option<Arc<LlamaCppAdapter>>>,
    /// The trainer's port into the engine serving now (IN-PROCESS-LEARNING.md, L2), published with
    /// the adapter.
    learning: parking_lot::RwLock<Option<Arc<dyn crate::inference::learning::LearnPort>>>,
    /// Where the lane's decisions are captured, carried into every launch.
    lane_capture: LaneCapture,
    /// What every mind's shadow grows with, carried into every launch (MIND-PARTS §8c).
    in_work: Option<crate::inference::learning::InWorkPolicy>,
    /// Raised when the engine serving now faults, so serving's next tick publishes it not-ready and recreates it:
    /// the one lane-health seam serving already reads (`take_reported_wedge`), never a second watcher of its own.
    wedge: crate::inference::wedge::WedgeFlag,
    /// The engine serving now (its `engine/state` and `engine/work` topics), readable without awaiting the load lock:
    /// serving's tick reads it through [`LlamaServerControl::wedge_flag`], so a fault needs no task watching it.
    serving: parking_lot::RwLock<Option<(Started, Arc<str>)>>,
    /// The newest engine that became ready here. Each publication identifies a replacement
    /// ([`Self::became_ready`]) without reading geometry (a replacement can have the same) or an ended engine's state.
    ready: tokio::sync::watch::Sender<Option<ReadyEngine>>,
}

static NODE_ENGINE: OnceLock<Arc<InProcessEngine>> = OnceLock::new();

/// Publish the node's engine once, at boot, from serving. A second install is refused: one node,
/// one engine.
pub fn install(engine: Arc<InProcessEngine>) -> Result<(), Arc<InProcessEngine>> {
    NODE_ENGINE.set(engine)
}

/// The node's engine, if serving installed one.
pub fn node_engine() -> Option<Arc<InProcessEngine>> {
    NODE_ENGINE.get().cloned()
}

impl InProcessEngine {
    /// What the engine serving now measured a read and a write to cost, asked by the catalog id it serves: `None`
    /// when none serves, none was measured, or it serves another model.
    pub fn read_cost(&self, model: &str) -> Option<Arc<crate::inference::read_cost::ReadCost>> {
        let serving = self.serving.read();
        let (started, served) = serving.as_ref()?;
        crate::inference::read_cost::Served { model: served, said: &started.read_cost }.cost_for(model)
    }

    /// Whether the engine serving now serves `model`, by its catalog id.
    pub fn serves(&self, model: &str) -> bool {
        let serving = self.serving.read();
        serving.as_ref().is_some_and(|(started, served)| crate::inference::read_cost::Served { model: served, said: &started.read_cost }.is(model))
    }

    /// What the engine serving now is doing, and since when: answered while its thread is stuck.
    pub fn work(&self) -> Option<Work> {
        self.serving.read().as_ref().map(|(started, _)| *started.work.now())
    }

    /// The engine, its lanes capturing their decisions through `lane_capture`, every mind's prefill learning into a
    /// shadow grown with `in_work` (`None`: minds serve without learning).
    pub fn new(lane_capture: LaneCapture, in_work: Option<crate::inference::learning::InWorkPolicy>) -> Self {
        Self { lane_capture, in_work, ..Self::default() }
    }

    /// The adapter every resident shares, once the engine is ready. `None` before serving served.
    pub fn adapter(&self) -> Option<Arc<dyn AIProviderAdapter>> {
        self.published.read().clone().map(|own| own as Arc<dyn AIProviderAdapter>)
    }

    /// The door camera views go through, when `lane` is this engine's own adapter: the very allocation residents
    /// share, compared by address. A lane that is anything else (a peer's, a cloud's, an engine since replaced) has
    /// no door, and its caller acquires no frame. Nor has this engine one while it is not serving, or when its
    /// projector cannot fit a camera frame on this device (it said so as it started): a caller asks here before it
    /// binds a view, so a lane that cannot show her a picture never ends her turn over one.
    pub fn seeing(&self, lane: &Arc<dyn AIProviderAdapter>) -> Option<Arc<dyn crate::inference::llamacpp_adapter::frames::seeing::SeesFrames>> {
        let own = self.published.read().clone()?;
        let takes = std::ptr::addr_eq(Arc::as_ptr(&own), Arc::as_ptr(lane)) && self.serving.read().as_ref()?.0.state.now().takes_frames();
        takes.then(|| own as Arc<dyn crate::inference::llamacpp_adapter::frames::seeing::SeesFrames>)
    }

    /// The newest engine that became ready (`None` before the first): a later value is an engine that replaced it.
    pub fn became_ready(&self) -> tokio::sync::watch::Receiver<Option<ReadyEngine>> {
        self.ready.subscribe()
    }

    /// The geometry the engine's context measured, while it serves.
    pub async fn geometry(&self) -> Result<EngineGeometry, LlamaServerError> {
        let guard = self.loaded.lock().await;
        let loaded = guard
            .as_ref()
            .ok_or_else(|| LlamaServerError::Unreachable("the in-process engine is not loaded".into()))?;
        let state = loaded.started.state.now();
        match &*state {
            EngineState::Ready(geometry) => Ok(geometry.clone()),
            EngineState::Starting(_) => Err(LlamaServerError::Unreachable("the in-process engine is still starting".into())),
            EngineState::Refused { reason, .. } => Err(InProcessRefusal::Refused(Arc::clone(reason)).into()),
            EngineState::Stopped(_) => Err(LlamaServerError::Unreachable("the in-process engine stopped".into())),
            EngineState::Faulted { reason, .. } => Err(LlamaServerError::Unreachable(format!("the in-process engine's device failed: {reason}"))),
        }
    }

    /// The launch serving's own owners decide: the window and placement from the target, the
    /// micro-batch from the measured prefill batch and the model's ceiling, the KV types from the KV
    /// plan. Anything serving cannot name is refused here, never filled with a default.
    fn launch_for(target: &ServingTarget, lane_capture: &LaneCapture, in_work: Option<&crate::inference::learning::InWorkPolicy>) -> Result<EngineLaunch, LlamaServerError> {
        let model = || target.model.id.clone();
        let gguf_path = target
            .model
            .gguf_local_path
            .clone()
            .ok_or_else(|| LlamaServerError::ModelNotFound(model()))?;
        // ServingTarget owns the per-stream fit. A mapped window may span the
        // model, but a physically backed one must not grow past the fitted pool.
        let context = NonZeroU32::new(target.context_window).ok_or_else(|| InProcessRefusal::ZeroWindow { model: model() })?;
        let n_ubatch = NonZeroU32::new(micro_batch(&target.model)).ok_or_else(|| InProcessRefusal::NoMicroBatch { model: model() })?;
        let streams = NonZeroU32::new(target.lanes).ok_or_else(|| InProcessRefusal::NoStreams { model: model() })?;
        let kv_plan = crate::inference::kv_cache_plan::resolve();
        let kv = kv_plan
            .engine_cache_type()
            .ok_or_else(|| InProcessRefusal::KvType { model: model(), cache_type: kv_plan.cache_type.to_string() })?;
        let offload = match target.placement {
            LanePlacement::Gpu => Offload::AllLayers,
            LanePlacement::Cpu => Offload::CpuOnly,
        };
        EngineLaunch {
            model_id: target.model.id.clone(),
            gguf_path,
            context,
            // How many minds bind at once is serving's fit (`WholeWindows::that_fit`): a whole window each,
            // weights once, against every room read.
            streams,
            // One decode call per micro-batch: always a whole number of them, as the learner needs.
            n_batch: n_ubatch,
            n_ubatch,
            offload,
            kv: EngineKv { k: kv, v: kv },
            lane_capture: lane_capture.clone(),
            in_work: in_work.cloned(),
        }
        .validated()
        .map_err(|refusal| InProcessRefusal::Launch { model: model(), refusal }.into())
    }

    async fn load(target: &ServingTarget, lane_capture: &LaneCapture, in_work: Option<&crate::inference::learning::InWorkPolicy>) -> Result<Loaded, LlamaServerError> {
        let launch = Self::launch_for(target, lane_capture, in_work)?;
        let model_id = launch.model_id.clone();
        let gguf = launch.gguf_path.clone();
        // Only a validated launch should ask the hot tier to stage weights.
        crate::model_registry::artifacts::hot_tier::serve(&gguf);
        let adapter = Arc::new(LlamaCppAdapter::for_engine(launch));
        let starting = adapter.clone();
        // Loading the weights and making the context is blocking native work: never on the runtime.
        let mut started = tokio::task::spawn_blocking(move || starting.start_engine())
            .await
            .map_err(InProcessRefusal::LoadTask)?
            .map_err(InProcessRefusal::Start)?;
        if started.state.wait_for(|s| !matches!(s, EngineState::Starting(_))).await.is_err() {
            return Err(InProcessRefusal::DriverExited.into());
        }
        continuum_base::probe!(
            class = "serving.engine.in_process.loaded",
            model = %model_id,
            gguf = %gguf.display(),
            state = ?*started.state.now(),
            "the node's one engine loaded in process"
        );
        Ok(Loaded { model_id, adapter, started })
    }
}

#[async_trait]
impl LlamaServerControl for InProcessEngine {
    fn native_projection(&self) -> Option<Incarnation> {
        self.serving.read().as_ref()?.0.state.now().native_projection()
    }

    /// Whether the serving engine holds its projector: the engine's own state, the one fact serving's vision
    /// readiness reads. Left at the trait's "unknown", readiness fell through to `/props`, which this engine has
    /// not, and published a blind node beside a loaded projector (the M5, 2026-12-29: `engine.projector.done`
    /// ok and `serving.vision.not_ready` in the same boot), so the footprint charged nothing for sight and the
    /// image bridge refused. `None` only while no engine serves.
    fn mmproj_on_lane(&self) -> Option<bool> {
        Some(self.serving.read().as_ref()?.0.state.now().native_projection().is_some())
    }

    /// What this engine takes, from the same state: pictures when its projector is held. It has no hearing yet.
    async fn multimodal_support(&self) -> Result<Option<crate::inference::llama_server::MultimodalSupport>, LlamaServerError> {
        Ok(self.mmproj_on_lane().map(|vision| crate::inference::llama_server::MultimodalSupport { vision, audio: false }))
    }

    fn heartbeat(&self) -> crate::inference::engine_control::Heartbeat {
        use crate::inference::engine_control::Heartbeat;
        let serving = self.serving.read();
        let Some((engine, _)) = serving.as_ref() else { return Heartbeat::Unpublished };
        let state = engine.state.now();
        if state.ready().is_none() {
            return Heartbeat::Unpublished;
        }
        let progress = *engine.progress.borrow();
        Heartbeat::Published { incarnation: state.incarnation(), work: *engine.work.now(), progress }
    }

    fn stream_layout(&self) -> crate::inference::engine_control::StreamLayout {
        crate::inference::engine_control::StreamLayout::PersonaScheduler
    }

    async fn active_model(&self) -> Result<Option<String>, LlamaServerError> {
        // An engine that no longer lives serves nothing: reconcile sees no model and serves the target.
        Ok(self.loaded.lock().await.as_ref().filter(|loaded| loaded.lives()).map(|loaded| &loaded.model_id).cloned())
    }

    /// Genes are paged per turn by the scheduler (a request names its genes and their scales), never
    /// a load-time set: the engine serves whatever set the target names without a relaunch.
    async fn active_adapters(&self, target: &ServingTarget) -> Result<Vec<String>, LlamaServerError> {
        Ok(target.adapter_paths())
    }

    async fn serve(&self, target: &ServingTarget) -> Result<(), LlamaServerError> {
        let mut guard = self.loaded.lock().await;
        match guard.as_ref() {
            Some(loaded) if loaded.lives() && loaded.model_id == target.model.id => return Ok(()),
            Some(loaded) if loaded.lives() => {
                return Err(InProcessRefusal::HoldsAnotherBase { held: loaded.model_id.clone(), asked: target.model.id.clone() }.into());
            }
            Some(dead) => {
                // Its driver ended (a device failure, a refused context, an exit): its context is gone with
                // it. Unpublish it before loading, so its weights are freed before the new engine claims memory,
                // then serve a new incarnation; every mind resumes from what her checkpoints kept.
                let ended = dead.started.state.now();
                continuum_base::probe!(class = "serving.in_process.relaunch", model = %dead.model_id, ended = ?ended,
                    "the in-process engine ended: serving recreates it");
                *self.published.write() = None;
                *self.learning.write() = None;
                *guard = None;
            }
            None => {}
        }
        let loaded = Self::load(target, &self.lane_capture, self.in_work.as_ref()).await?;
        let state = loaded.started.state.now();
        if state.ready().is_none() {
            return Err(InProcessRefusal::NotReady { model: loaded.model_id, state: EngineState::clone(&state) }.into());
        }
        *self.published.write() = Some(loaded.adapter.clone());
        *self.learning.write() = Some(loaded.adapter.clone() as Arc<dyn crate::inference::learning::LearnPort>);
        // The engine says when its device failed (its state, `Faulted`); serving hears it on its next tick
        // (`wedge_flag`) instead of trusting a ready it published before. 2026-12-12 16:41Z, the M5: the engine
        // faulted, serving still read ready, and every act for two minutes was refused "the persona scheduler has
        // stopped" until an operator restart.
        *self.serving.write() = Some((loaded.started.clone(), Arc::from(loaded.model_id.as_str()))); // cold: once, when an engine becomes the served one
        self.ready.send_if_modified(|newest| {
            let later = Some(state.incarnation()) > newest.as_ref().map(|engine| engine.incarnation);
            if later {
                *newest = Some(ReadyEngine { incarnation: state.incarnation(), answers: loaded.started.answers.clone() });
            }
            later
        });
        *guard = Some(loaded);
        Ok(())
    }

    /// Dropping the context would drop every resident's live KV. Until residents can be suspended
    /// through the lifecycle tree (S2), going idle is refused while the engine holds them.
    async fn idle(&self) -> Result<(), LlamaServerError> {
        if self.loaded.lock().await.is_none() {
            return Ok(());
        }
        Err(InProcessRefusal::ServingResidents.into())
    }

    async fn served_context_window(&self) -> Result<u32, LlamaServerError> {
        Ok(self.geometry().await?.n_ctx_seq)
    }

    async fn served_geometry(&self) -> Result<ContextGeometry, LlamaServerError> {
        let geometry = self.geometry().await?;
        Ok(ContextGeometry {
            allocated_tokens: u64::from(geometry.n_ctx),
            max_tokens_per_sequence: u64::from(geometry.n_ctx_seq),
            sequence_capacity: u64::from(geometry.n_seq_max),
            holding: geometry.holding(),
        })
    }

    /// One mind decodes at a time.
    async fn served_lanes(&self) -> Result<u32, LlamaServerError> {
        Ok(self.geometry().await?.decoding)
    }

    async fn set_prompt_cache_limit(&self, _limit_mib: std::num::NonZeroU64) -> Result<PromptCacheLimit, LlamaServerError> {
        Err(LlamaServerError::PromptCacheRefused(PromptCacheRefusal::Disabled))
    }

    /// The decode path proven by a one-token warm-up on the shared engine.
    async fn decode_smoke_ok(&self) -> bool {
        let adapter = self.loaded.lock().await.as_ref().map(|loaded| Arc::clone(&loaded.adapter));
        match adapter {
            Some(adapter) => adapter.probe_decode().await.is_ok(),
            None => false,
        }
    }

    /// This process owns the engine outright: there is no orphan to probe before adopting.
    fn owns_child(&self) -> bool {
        true
    }

    /// Serving's tick reads the engine's state here: a device failure it says raises the wedge, so serving publishes
    /// it not-ready and recreates it. Raised once per incarnation: the slot is cleared with it.
    fn wedge_flag(&self) -> Option<crate::inference::wedge::WedgeFlag> {
        let faulted = self.serving.read().as_ref().map(|(started, _)| started.state.now()).filter(|state| matches!(**state, EngineState::Faulted { .. }));
        if let Some(state) = faulted {
            continuum_base::probe!(class = "serving.in_process.faulted", state = ?*state, "the engine's device failed: serving recreates it");
            *self.serving.write() = None;
            self.wedge.raise();
        }
        Some(self.wedge.clone())
    }
}

/// The trainer reaches the node's engine here: no engine serving is [`Unavailable`], never another
/// path.
impl crate::inference::learning::LearnPort for InProcessEngine {
    fn tell(&self, learning: crate::inference::learning::Learning) -> Result<(), crate::inference::learning::Unavailable> {
        let port = self.learning.read().clone();
        match port {
            Some(port) => port.tell(learning),
            None => Err(crate::inference::learning::Unavailable { returned: learning }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::watchdog_lowered_with;

    // A copied KV pool must not silently grow back to the trained window.
    #[tokio::test]
    async fn the_native_launch_keeps_the_served_window_and_stream_count() -> Result<(), super::LlamaServerError> {
        let mut target = crate::inference::llama_server::test_fixtures::target("fit");
        target.model.gguf_local_path = Some("fit.gguf".into());
        target.model.context_window = 262_144;
        for (window, streams) in [(149_760, 1), (262_144, 2)] {
            target.context_window = window;
            target.lanes = streams;
            let launch = super::InProcessEngine::launch_for(&target, &super::LaneCapture::none(), None)?;
            assert_eq!(launch.context.get(), window);
            assert_eq!(launch.streams.get(), streams);
        }
        target.context_window = 0;
        assert!(super::InProcessEngine::launch_for(&target, &super::LaneCapture::none(), None).is_err());
        Ok(())
    }
    use crate::inference::micro_batch_sizing::DeviceClass;

    // what this catches: the rate store being consulted for a class that has no bound to impose (card dcbcb741) —
    // measured_rate_for lazily loads the persisted-rate file on first call and takes its mutex, work launch_batch_for
    // would discard at once. If the gate is ever reordered back behind the lookup, the flag fires here.
    #[test]
    fn a_class_without_a_bound_never_consults_the_rate() {
        for class in [DeviceClass::MetalAppleSilicon, DeviceClass::Cuda, DeviceClass::Cpu] {
            let consulted = std::cell::Cell::new(false);
            let batch = watchdog_lowered_with(2048, class, || {
                consulted.set(true);
                Some(20.0) // a rate that WOULD bound the batch if the gate ever ran
            });
            assert_eq!(batch, 2048, "the ceiling governs unchanged on {class:?}");
            assert!(!consulted.get(), "the rate store was touched for a class with no measured bound ({class:?})");
        }
    }

    // what this catches: the early return swallowing a BOUNDED class — IntelMac's own-rate formula must still lower.
    #[test]
    fn a_class_with_a_bound_still_lowers_by_its_own_rate() {
        let batch = watchdog_lowered_with(2048, DeviceClass::MetalIntelMac, || Some(20.0));
        assert_eq!(batch, 977, "floor(44 / (0.9 * 0.05)) — the number micro_batch_sizing's own tests pin");
    }

    // what this catches: a cold bounded start reading absence as "ceiling governs" — the 12-05 IntelMac timeout's shape.
    #[test]
    fn a_class_with_a_bound_and_no_rate_starts_at_the_safe_start() {
        let batch = watchdog_lowered_with(2048, DeviceClass::MetalIntelMac, || None);
        assert_eq!(batch, 512, "the batch measured to pass governs first launches");
    }
}
