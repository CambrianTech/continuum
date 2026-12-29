//! What only a process this core launched can answer: its launch evidence, its exact restore and retirement, and what
//! its argv and `/slots` say. The in-process engine has no process and does not implement this.
use super::*;

/// Opaque identity of an owned engine, captured before requesting retirement.
/// It cannot authorize stopping an adopted process or a replacement generation.
#[derive(Clone)]
pub struct OwnedEngineIdentity {
    pub(super) owner: std::sync::Weak<StdMutex<Option<OwnedEngine>>>,
    pub(super) generation: crate::inference::slots::EngineGeneration,
}


impl PartialEq for OwnedEngineIdentity {
    fn eq(&self, other: &Self) -> bool {
        self.owner.ptr_eq(&other.owner) && self.generation.same_engine(&other.generation)
    }
}

impl Eq for OwnedEngineIdentity {}


/// Original target and observed geometry recorded only after local launch readiness.
/// This is launch provenance, not a fresh health check or resource reservation.
#[derive(Clone)]
pub struct OwnedServingTarget {
    // Original application/model input evidence stays private and optional.
    pub(super) prepared: Option<Arc<PreparedLocalLaunch>>,
    pub identity: OwnedEngineIdentity,
    pub target: ServingTarget,
    /// Selected program spelling; a PATH-only name is not an immutable binary identity.
    pub engine_program: String,
    /// Public diagnostic projection of explicit arguments and managed environment.
    /// Only the private original prepared receipt can authorize exact replay.
    pub invocation: crate::inference::lane_args::LaneInvocation,
    /// The geometry the running engine reported when it came ready.
    pub observed: ObservedGeometry,
    pub launched_host_prompt_cache_mib: u32,
}


/// What a running engine reported about its context when it came ready, read off its own `/props`:
/// each sequence's limit (`n_ctx`, capped at the trained window), its sequences (`total_slots`),
/// and its whole KV pool (`context_geometry.allocated_tokens`, our fork's report).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ObservedGeometry {
    pub context_window: u32,
    pub lanes: u32,
    pub pool_tokens: u32,
}

/// Evidence handle, not a capacity lease. Dropping it does not abandon the child.
#[derive(Clone)]
pub struct EngineRetirementReceipt {
    pub(super) identity: OwnedEngineIdentity,
}


/// Retry authority minted from one original owned launch. Only the controller's
/// shared spawn path can advance the expected generation; callers cannot relabel
/// an ordinary or foreign successor as part of this restoration.
pub struct OwnedRestoreSession {
    pub(super) original: OwnedServingTarget,
    pub(super) expected: parking_lot::Mutex<crate::inference::slots::EngineGeneration>,
    pub(super) _pages: PageDirReservation,
    pub(super) suspension: parking_lot::Mutex<Option<crate::inference::slots::EndpointSuspension>>,
}


impl OwnedRestoreSession {
    pub fn was_suspended(&self) -> bool {
        self.suspension.lock().is_some()
    }

    pub fn attempt_identity(&self) -> OwnedEngineIdentity {
        OwnedEngineIdentity {
            owner: self.original.identity.owner.clone(),
            generation: self.expected.lock().clone(),
        }
    }

    pub fn attempt_retirement(&self) -> EngineRetirementReceipt {
        EngineRetirementReceipt {
            identity: self.attempt_identity(),
        }
    }
}


#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EngineRetirementStatus {
    /// Includes failed signalling and unknown process status; ownership is retained.
    Pending,
    /// The actual owned child reported exit. Resource admission remains separate.
    Exited,
}


#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum EngineRetirementError {
    #[error("owned engine retirement is unsupported by this controller")]
    Unsupported,
    #[error("this controller does not own the requested engine")]
    NotOwned,
    #[error("the requested engine generation has been replaced")]
    StaleGeneration,
}

/// The process side of a served engine. Serving binds it, when there is one, to the same instance as its
/// [`LlamaServerControl`] at construction.
#[async_trait]
pub trait ProcessOwner: Send + Sync {
    /// Physical launch-stage receipt, advanced immediately before OS spawn.
    /// Checkpoint refusal and deferred preparation must leave this unchanged.
    fn last_launch_generation(&self) -> Option<crate::inference::slots::EngineGeneration> {
        None
    }

    /// Validate only original launch evidence, before an exclusive operation
    /// checkpoints or retires anything. This grants no capacity or intent lease.
    async fn validate_owned_launch(
        &self,
        _original: &OwnedServingTarget,
    ) -> Result<(), LlamaServerError> {
        Err(LlamaServerError::Spawn(
            "exact local restoration is unsupported by this controller".into(),
        ))
    }

    /// Low-level replay into an empty owned endpoint after confirmed child exit.
    /// The existing serving operation must retain resource admission and intent;
    /// this method creates neither an academy window nor a new lifecycle owner.
    async fn restore_owned_launch(
        &self,
        _original: &OwnedServingTarget,
        _current: &ServingLifecycleCheck<'_>,
    ) -> Result<(), LlamaServerError> {
        Err(LlamaServerError::Spawn(
            "exact local restoration is unsupported by this controller".into(),
        ))
    }

    async fn begin_owned_restore(
        &self,
        _original: &OwnedServingTarget,
    ) -> Result<OwnedRestoreSession, LlamaServerError> {
        Err(LlamaServerError::Spawn(
            "owned restore sessions are unsupported".into(),
        ))
    }

    async fn checkpoint_owned_restore(
        &self,
        _session: &OwnedRestoreSession,
        _current: &ServingLifecycleCheck<'_>,
    ) -> Result<EngineRetirementReceipt, LlamaServerError> {
        Err(LlamaServerError::Spawn(
            "owned checkpoint retirement is unsupported".into(),
        ))
    }

    async fn resume_owned_checkpoint(
        &self,
        _session: &OwnedRestoreSession,
        _current: &ServingLifecycleCheck<'_>,
    ) -> Result<(), LlamaServerError> {
        Err(LlamaServerError::Spawn(
            "owned checkpoint resume is unsupported".into(),
        ))
    }

    async fn restore_owned_session(
        &self,
        _session: &OwnedRestoreSession,
        _reservation: Option<crate::resources::LeaseGuard>,
        _current: &ServingLifecycleCheck<'_>,
    ) -> Result<(), LlamaServerError> {
        Err(LlamaServerError::Spawn(
            "owned restore sessions are unsupported".into(),
        ))
    }

    fn owned_serving_target(&self) -> Option<OwnedServingTarget> {
        None
    }

    /// Capture local child identity; an externally adopted endpoint has none.
    fn owned_engine(&self) -> Option<OwnedEngineIdentity> {
        None
    }

    /// Drain and request retirement of exactly this child, never an adopted PID.
    /// Success returns an observation handle, not evidence of exit or freed memory.
    async fn retire_owned_engine(
        &self,
        _expected: &OwnedEngineIdentity,
    ) -> Result<EngineRetirementReceipt, EngineRetirementError> {
        Err(EngineRetirementError::Unsupported)
    }

    /// Poll the retained process owner. No timer or signal acknowledgement proves exit.
    fn observe_engine_retirement(
        &self,
        _receipt: &EngineRetirementReceipt,
    ) -> Result<EngineRetirementStatus, EngineRetirementError> {
        Err(EngineRetirementError::Unsupported)
    }

    /// The retired child's exit as an event, for a waiter that needs it rather than a status
    /// read: it resolves when the reaper observes the exit, after the child's custody is released.
    fn engine_exit(
        &self,
        _receipt: &EngineRetirementReceipt,
    ) -> Result<crate::inference::slots::EngineExit, EngineRetirementError> {
        Err(EngineRetirementError::Unsupported)
    }

    /// Did THIS control's own spawn pass a projector? A FACT about the running
    /// process, never a re-derivation of policy. `None` = unknown: adopted from an
    /// earlier core, not yet spawned by this one, or a fake/remote control that has
    /// no spawn — the default, so fakes stay honest by construction.
    fn mmproj_on_lane(&self) -> Option<bool> {
        None
    }

    /// The `--cache-ram` grant (MiB) THIS control's own spawn passed. A FACT about
    /// the running process, carried on the serving snapshot so the footprint
    /// measurement and the board charge what the engine holds. `None` = unknown:
    /// adopted from an earlier core, not yet spawned by this one, or a fake/remote
    /// control — the default, so fakes stay honest by construction.
    fn launched_prompt_cache_mib(&self) -> Option<u32> {
        None
    }

    /// The KV decision the RUNNING engine was launched with — read off its own argv
    /// (card 977842fd), so the adopt rail can compare it against the decision a spawn
    /// would make NOW. `None` = unknown (no live lane, argv unreadable, a fake): an
    /// absence is not a mismatch; adoption proceeds on the other axes.
    fn launch_kv(&self) -> Option<crate::inference::lane_process::LaunchKv> {
        None
    }

    /// How the RUNNING engine was launched, read off its own argv ([`super::PoolLaunch`]): whether
    /// its KV is one shared pool, and whether that launch is the one a launch would make now. An
    /// engine on fixed slots, or on the pool still clearing idle slots, is moved by one relaunch.
    /// `None` = unknown (no live lane, argv unreadable, a fake): an absence is not a mismatch.
    fn pool_launch(&self) -> Option<super::PoolLaunch> {
        None
    }

    /// Fingerprint of the server's `/slots` activity state (see
    /// [`slots_activity_fingerprint_of`]). The health heartbeat compares the value
    /// across two consecutive smoke-probe MISSES: changed → the serve loop is
    /// advancing (ghost work, other clients' turns — work the adapter stamps can't
    /// see) and the miss is queue contention; frozen → the miss counts as wedge
    /// evidence exactly as before. `None` = "cannot say" (no endpoint, fake/remote
    /// control) — never exoneration. Default `None` keeps fakes honest.
    async fn slots_activity_fingerprint(&self) -> Option<u64> {
        None
    }

    /// Largest in-flight prompt investment on the lane (tokens) — see
    /// [`slots_max_inflight_prompt_tokens_of`]. Default `None` = unknown/none;
    /// the health tick then applies base patience.
    async fn slots_max_inflight_prompt_tokens(&self) -> Option<u64> {
        None
    }

    /// The `/slots` body itself, for a reader that needs more than one derived number (the
    /// prefill knee's server-total rate, card e370a673). Default `None` = no endpoint to
    /// read, so a fake or remote control publishes nothing.
    async fn slots_body(&self) -> Option<serde_json::Value> {
        None
    }

    /// Record the adopted lane's placement from the engine's own account when its lane record
    /// has none (a lane kept across a deploy from before records carried one; card 22aa3379).
    /// The reconcile calls it on every `AlreadyServing`. Default: nothing, for a control with
    /// no lane record to write (a fake or a remote control).
    async fn record_observed_placement(&self) {}

    /// Follow the served engine's log relay, so an engine this core adopted has its lines watched
    /// as a spawned one's are (card 1d7d6d4c). Default: a fake or remote control has no local
    /// engine to follow.
    fn follow_engine_log(&self) {}

    /// Bring this process's verified live-lane watch to the adopted engine (`lane_registry::sync_live`), so a
    /// waiter on an adopted engine's identity wakes. The reconcile calls it on every `AlreadyServing`; it costs
    /// two small file reads when nothing changed. Default: a fake or remote control has no local registry.
    fn publish_served_lane(&self) {}
}

/// A served engine as serving holds it: its control, and the process side of the SAME instance when a process this core
/// launched serves it. Built once, at construction, so the two can never name different engines.
#[derive(Clone)]
pub struct Served {
    pub control: Arc<dyn LlamaServerControl>,
    pub process: Option<Arc<dyn ProcessOwner>>,
}

/// A served engine for the length of one call: its control, and the process side of the same instance when it has one.
pub struct Serving<'a, C: LlamaServerControl + ?Sized> {
    pub control: &'a C,
    pub process: Option<&'a dyn ProcessOwner>,
}

impl<'a, C: LlamaServerControl + ProcessOwner> Serving<'a, C> {
    /// An engine a process serves: one instance answers as both.
    pub fn by_process(engine: &'a C) -> Self {
        Self { control: engine, process: Some(engine) }
    }
}

impl Served {
    pub fn serving(&self) -> Serving<'_, dyn LlamaServerControl> {
        Serving { control: self.control.as_ref(), process: self.process.as_deref() }
    }

    /// The in-process engine: there is no process to own.
    pub fn in_process(control: Arc<dyn LlamaServerControl>) -> Self {
        Self { control, process: None }
    }

    /// An engine a process serves: one instance answers as both.
    pub fn by_process<T: LlamaServerControl + ProcessOwner + 'static>(engine: Arc<T>) -> Self {
        Self { control: engine.clone(), process: Some(engine) }
    }
}
