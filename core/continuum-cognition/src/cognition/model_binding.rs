//! The live model binding a mind deliberates through: the adapter, the requested model and
//! the served window, which must move as one unit. Its own owner, out of the deliberation
//! faculty (12,000+ lines), so binding facts are read in one place.

use std::sync::Arc;

use crate::ai::adapter::AIProviderAdapter;
use continuum_engine::inference::llamacpp_adapter::frames::seeing::SeesFrames;

/// The live model binding for the deliberation faculty: the inference adapter,
/// the model to request, and the served context window — the three facts that
/// MUST move together when the served model re-homes. A `serving/pin` swap (or a
/// grid failover onto another node) means a new adapter (new `base_url` /
/// `default_model`), a new requested model (the single-resident guard checks it),
/// AND a new context window (the new GGUF's `n_ctx`) — as ONE atomic unit. A torn
/// read (new model + stale window, or new adapter + stale model) is exactly the
/// silent wrong-brain that [[fallbacks-are-illegal-fail-loud]] forbids, so all
/// three ride ONE `ArcSwap`, loaded once per turn.
pub struct ModelBinding {
    /// The inference adapter, leased per call. `Arc` so the whole cycle shares the
    /// one served-model backend (one base model, N persona lanes — the
    /// INFERENCE-LANES-REALISTIC shape).
    pub adapter: Arc<dyn AIProviderAdapter>,
    /// Which model to ask for (`None` → the adapter's own default). The gateway's
    /// single-resident guard checks this against the resident model and refuses a
    /// mismatch LOUD, so it must move in lockstep with `adapter`.
    pub model: Option<String>,
    /// The effective served context window in tokens (task #50). The deliberation
    /// prompt + completion reserve MUST fit this or the gateway 500s; it is sized
    /// from the SAME binding so a re-home to a smaller window can never leave the
    /// prompt sized for the old one.
    pub context_window: u32,
}

/// What her lane takes of an open camera now. Asked each time a view would be bound, never remembered: a mind moves
/// between lanes, and an engine comes back with a projector or without one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Carries {
    /// The engine in this process, able to take a view.
    Views,
    /// A lane no view can go through: a peer's, a cloud's, or an engine that takes none.
    WordsOnly,
}

/// The door camera views go through on `lane`; `None` when it has none.
pub fn door(lane: &Arc<dyn AIProviderAdapter>) -> Option<Arc<dyn SeesFrames>> {
    crate::inference::in_process_engine::node_engine().and_then(|engine| engine.seeing(lane))
}

impl ModelBinding {
    /// The concrete lane a call runs on now: a switch is resolved to the handle it stands at.
    pub fn lane(&self) -> Arc<dyn AIProviderAdapter> {
        match self.adapter.generation_target() {
            Some(target) => target,
            None => Arc::clone(&self.adapter),
        }
    }

    pub fn carries(&self) -> Carries {
        match door(&self.lane()) {
            Some(_) => Carries::Views,
            None => Carries::WordsOnly,
        }
    }

    /// The model this binding's requests are actually served by: the bound one, or the
    /// adapter's own default when none is bound. This is the one resolution request
    /// construction uses, so measurements keyed by model (the decode rate) read the same
    /// key the request carries. A spawn binding starts with `model: None`, and the receipt
    /// said "no decode rate" for a lane with a fresh curve (card b406e901).
    pub fn requested_model(&self) -> &str {
        self.model.as_deref().unwrap_or_else(|| self.adapter.default_model()) // unwrap_or_else: an omitted model selects the adapter default, the same one request construction sends
    }

    /// The trained context of the model this binding is served by, as its model row reports it
    /// (hydrated from the artifact's header, or the catalog's deliberate correction): the most her
    /// need can be. Unreported when the registry is not up or holds no row for the model.
    pub fn trained_context(&self) -> continuum_context::allocation::TrainedContext {
        use continuum_context::allocation::TrainedContext;
        crate::model_registry::try_global()
            .and_then(|registry| registry.model(self.requested_model()))
            .and_then(|model| std::num::NonZeroU32::new(model.context_window))
            .map_or(TrainedContext::Unreported, TrainedContext::Reported) // map_or: no row (or a zero sentinel) is unreported, a state
    }
}

/// Atomic binding plus a wake edge. Notifications carry no policy: consumers
/// subscribe before rechecking the binding and compare the semantic facts.
pub struct ModelBindingState {
    value: arc_swap::ArcSwap<ModelBinding>,
    changed: tokio::sync::watch::Sender<()>,
}

pub type ModelBindingHandle = Arc<ModelBindingState>;

impl ModelBindingState {
    pub fn new(binding: ModelBinding) -> Self {
        Self {
            value: arc_swap::ArcSwap::from_pointee(binding),
            changed: tokio::sync::watch::channel(()).0,
        }
    }
    pub fn load(&self) -> arc_swap::Guard<Arc<ModelBinding>> {
        self.value.load()
    }
    pub fn load_full(&self) -> Arc<ModelBinding> {
        self.value.load_full()
    }
    pub fn store(&self, binding: Arc<ModelBinding>) {
        self.value.store(binding);
        self.changed.send_replace(());
    }
    pub fn compare_and_swap(
        &self,
        current: &Arc<ModelBinding>,
        next: Arc<ModelBinding>,
    ) -> arc_swap::Guard<Arc<ModelBinding>> {
        let previous = self.value.compare_and_swap(current, next);
        if Arc::ptr_eq(&previous, current) {
            self.changed.send_replace(());
        }
        previous
    }
    pub fn rcu<F>(&self, update: F) -> Arc<ModelBinding>
    where
        F: FnMut(&Arc<ModelBinding>) -> ModelBinding,
    {
        let previous = self.value.rcu(update);
        self.changed.send_replace(());
        previous
    }
    pub fn subscribe(&self) -> tokio::sync::watch::Receiver<()> {
        self.changed.subscribe()
    }
}
