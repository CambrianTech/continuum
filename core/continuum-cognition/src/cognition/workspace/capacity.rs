/// The required prompt input cannot be represented in this window.
/// This assembly was refused, not a failed inference or chosen silence.
/// Earlier receipts, if any, still describe work that actually happened.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PromptCapacityError {
    pub required_tokens: usize,
    pub budget_tokens: usize,
}

impl std::fmt::Display for PromptCapacityError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "complete prompt input requires {} tokens, but only {} are available",
            self.required_tokens, self.budget_tokens
        )
    }
}

/// An act's required floors and measured output need (think plus answer, one claim) do not fit her
/// window: the one allocation's typed [`IrreducibleShortfall`], reused here as the act's refusal. The
/// act is not sent: a cap below her need spends itself on her think and cuts her at its first
/// sentence (the M5, 2026-11-04, 302 of 414 acts). Her need is recorded with her window's floor
/// (`working_set::record_floor`), which is demand, never a grant: the governor's fit grants
/// residency or she waits, and the refusal parks on her window's readiness, so the same window is
/// never retried unchanged.
pub use continuum_context::allocation::IrreducibleShortfall;

impl From<&IrreducibleShortfall> for PromptCapacityError {
    /// As a capacity refusal: the window her turn needs against the window she has.
    fn from(short: &IrreducibleShortfall) -> Self {
        Self { required_tokens: short.needed as usize, budget_tokens: short.window as usize }
    }
}

/// Why her act was refused before it was sent: each cause names what she waits on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CapacityCause {
    /// Her complete prompt input does not fit the window she has.
    Window(PromptCapacityError),
    /// Her required floors and measured output need do not fit her window.
    OutputRoom(IrreducibleShortfall),
    /// The node's board had no room for `bytes` of her prompt's forms (a region's `NoRoom`): she waits for room,
    /// her window is not the cause.
    NoPlace { bytes: u64 },
    /// Her genes could not be read, so nobody can say what this turn may carry: she waits until they can.
    Genes(crate::genome::composer::Unread),
}
impl std::fmt::Display for CapacityCause {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Window(error) => std::fmt::Display::fmt(error, f),
            Self::OutputRoom(short) => std::fmt::Display::fmt(&PromptCapacityError::from(short), f),
            Self::NoPlace { bytes } => write!(f, "the board has no room for {bytes} bytes of her prompt's forms"),
            Self::Genes(why) => write!(f, "her genes could not be read: {why}"),
        }
    }
}

/// The refused assembly and the exact binding whose capacity was observed.
/// The readiness handle owns no task or scheduler; it is awaited by the existing
/// service loop and cancelled with that loop's other wake branches.
#[derive(Clone)]
pub struct CapacityRefusal {
    pub id: uuid::Uuid,
    receipt_state: std::sync::Arc<std::sync::atomic::AtomicU8>,
    pub cause: CapacityCause,
    pub readiness: Option<std::sync::Arc<CapacityReadiness>>,
}
impl From<CapacityCause> for CapacityRefusal {
    fn from(cause: CapacityCause) -> Self {
        Self {
            id: uuid::Uuid::new_v4(),
            receipt_state: std::sync::Arc::new(std::sync::atomic::AtomicU8::new(0)),
            cause,
            readiness: None,
        }
    }
}
impl From<PromptCapacityError> for CapacityRefusal {
    fn from(error: PromptCapacityError) -> Self {
        Self::from(CapacityCause::Window(error))
    }
}
impl From<IrreducibleShortfall> for CapacityRefusal {
    fn from(short: IrreducibleShortfall) -> Self {
        Self::from(CapacityCause::OutputRoom(short))
    }
}
/// One park and one disposition per refusal, shared across settlement projections.
/// Readiness checks emit nothing; these receipts describe actual custody transitions.
impl CapacityRefusal {
    pub fn note_transition(&self, persona: Option<uuid::Uuid>, room: uuid::Uuid,
        phase: &'static str, reason: &'static str) -> bool {
        if phase == "resumed" {
            // Resumption clears custody whatever receipt this projection emits first (the dedup below guards
            // only the probe row): a parked stall record must not outlive her loop running again — card
            // 421fa7ee, whose window was judged "no place … parked" six minutes after she resumed and began
            // prefilling. resume_input emits this transition; stop() unparks on its own for the stopped path.
            if let Some(persona) = persona {
                crate::cognition::resident_service::unpark(persona);
            }
        }
        let bit = if phase == "parked" { 1 } else { 2 };
        if self.receipt_state.fetch_or(bit, std::sync::atomic::Ordering::Relaxed) & bit != 0 {
            return false;
        }
        continuum_base::probe!(class = "persona.capacity.transition",
            persona = ?persona, room = %room, refusal = %self.id,
            phase = phase, reason = reason,
            cause = %self.cause,
            "prompt capacity custody changed");
        true
    }
}
impl std::fmt::Debug for CapacityRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Debug::fmt(&self.cause, f)
    }
}
impl std::fmt::Display for CapacityRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Display::fmt(&self.cause, f)
    }
}

#[derive(Clone)]
pub struct CapacityReadiness {
    persona: uuid::Uuid,
    handle: crate::cognition::model_binding::ModelBindingHandle,
    observed: std::sync::Arc<crate::cognition::model_binding::ModelBinding>,
    target: std::sync::Arc<dyn crate::ai::adapter::AIProviderAdapter>,
    window: u32,
    dynamic_window: bool,
    fitted_window: Option<u32>,
    waits: WaitsFor,
}

/// What sends her refused turn again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WaitsFor {
    /// Her window, her binding or where she is served changing.
    Window,
    /// That, or the board having the room it refused her turn (`InferenceError::NoPlace`).
    Room(Room),
    /// Her genes being readable (`CapacityCause::Genes`), and nothing else: woken by another change she would be refused
    /// again, over and over.
    Genes,
}

/// Room a refused turn waits for: `bytes` for `consumer` on `tier`, read where the refusal was (Codex on #6420 at
/// c21e8e3aae: a gene refused device memory read the flash tier, so free disk woke it into the same refusal).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Room {
    pub bytes: u64,
    pub tier: crate::ai::inference_error::TierKind,
    pub consumer: &'static str,
}
impl CapacityReadiness {
    /// The readiness of `persona`'s turn at `window`, the window [`mind_window`] decided for her
    /// (the caller waits out an ungranted window before building a turn, so there is always one).
    ///
    /// [`mind_window`]: crate::capacity::mind_window::mind_window
    pub fn new(
        persona: uuid::Uuid,
        handle: crate::cognition::model_binding::ModelBindingHandle,
        observed: std::sync::Arc<crate::cognition::model_binding::ModelBinding>,
        window: u32,
    ) -> Self {
        let target = observed
            .adapter
            .generation_target()
            .unwrap_or_else(|| observed.adapter.clone()); // No forwarding target means the bound adapter itself serves.
        // A granted or lane-reported window moves on its own; a bound one moves only with the binding.
        let dynamic_window = !matches!(
            crate::capacity::mind_window::mind_window(persona, observed.adapter.as_ref(), observed.context_window),
            crate::capacity::mind_window::MindWindow::Decided(crate::capacity::mind_window::Decided::Bound(_))
        );
        Self {
            persona,
            handle,
            observed,
            target,
            window,
            dynamic_window,
            fitted_window: None,
            waits: WaitsFor::Window,
        }
    }

    /// Also ready when the board has the room it refused (`NoPlace`).
    pub fn with_room(mut self, room: Room) -> Self {
        self.waits = WaitsFor::Room(room);
        self
    }

    /// Ready when her genes can be read, and at no other change.
    pub fn with_genes(mut self) -> Self {
        self.waits = WaitsFor::Genes;
        self
    }

    fn room(&self) -> Option<Room> {
        match self.waits {
            WaitsFor::Room(room) => Some(room),
            WaitsFor::Window | WaitsFor::Genes => None,
        }
    }

    fn room_freed(&self) -> bool {
        match (self.room(), continuum_kernel::resources::ResourceDaemon::global()) {
            (Some(room), Some(daemon)) => continuum_kernel::resources::topology::room_for(&daemon, room.consumer, room.tier, room.bytes),
            (Some(_), None) | (None, _) => false, // nothing waited on, or no board to free room on
        }
    }
    pub fn observed_window(&self) -> u32 {
        self.window
    }
    /// Keep the dispatch observation immutable when provider feedback narrows
    /// the fitted view. Its unchanged, stale advertisement is not new capacity.
    pub fn with_fit_window(mut self, window: u32) -> Self {
        self.fitted_window = (window < self.window).then_some(window);
        self
    }
    fn window_changed(&self, current: u32) -> bool {
        self.fitted_window.map_or(current > self.window, |available| {
            current != self.window && current > available
        })
    }
    pub fn changed(&self) -> bool {
        self.change_reason().is_some()
    }
    pub fn change_reason(&self) -> Option<&'static str> {
        if self.waits == WaitsFor::Genes {
            if !self.handle.load().adapter.serves_on_shared_pool() {
                return Some("placement"); // served elsewhere, she has no genes to wait for
            }
            return crate::genome::composer::readable().then_some("genes");
        }
        if self.room_freed() {
            return Some("room");
        }
        let current = self.handle.load();
        if !std::sync::Arc::ptr_eq(&self.observed.adapter, &current.adapter)
            || self.observed.requested_model() != current.requested_model() {
            return Some("binding");
        }
        let target = current.adapter.generation_target()
            .unwrap_or_else(|| current.adapter.clone()); // Direct adapters serve their own generations.
        if !std::sync::Arc::ptr_eq(&self.target, &target) {
            return Some("placement");
        }
        // Her window as the one determiner decides it now: ungranted is a change (her turn waits),
        // a bound window counts only when this observation was bound too.
        let now = crate::capacity::mind_window::mind_window(self.persona, current.adapter.as_ref(), current.context_window);
        match now {
            crate::capacity::mind_window::MindWindow::Ungranted => true,
            crate::capacity::mind_window::MindWindow::Decided(crate::capacity::mind_window::Decided::Bound(window)) => {
                !self.dynamic_window && self.window_changed(window)
            }
            crate::capacity::mind_window::MindWindow::Decided(decided) => self.window_changed(decided.tokens()),
        }
        .then_some("window")
    }
    /// Until her genes can be read, or she is served where they do not run.
    async fn wait_for_genes(&self) {
        let told = GenesToldBy {
            binding: self.handle.subscribe(),
            serving: crate::inference::llama_server::serving_state_receiver(),
            trials: crate::genome::gene_trial::GeneTrials::default_store().map(|store| crate::genome::known_trials::Known::of(&store).reader()),
        };
        told.until(|| self.changed()).await;
    }

    pub async fn wait(&self) {
        if self.waits == WaitsFor::Genes {
            return self.wait_for_genes().await;
        }
        let mut binding_changes = self.handle.subscribe();
        loop {
            let current = self.handle.load_full();
            let window = current.adapter.live_served_window();
            let adapter_change = current.adapter.capacity_changed(window);
            // A mind on the shared pool's window is her grant: a new grant is a capacity change. With no
            // grants watch in this process there is no such change to wait for, so that arm never
            // fires (a refused watch resolving at once would spin this loop; the turn's own
            // decide_window is where a missing watch is refused).
            // A mind on the shared pool's window is her grant: a NEWER grant is a capacity change.
            // The waiter is taken before the check below and marks the current grants seen, so it
            // parks on unchanged grants (a clone that did not spun this loop: 339% CPU on the M5).
            // With no grants watch there is no such change, and the arm never fires.
            let waiter = crate::capacity::mind_window::grants_waiter();
            let grants_change = async move {
                if let Ok(waiter) = waiter {
                    if waiter.await.is_ok() {
                        return;
                    }
                }
                std::future::pending::<()>().await
            };
            // The board is subscribed and marked seen before the check below, so a release between the
            // check and the wait still wakes it; with no room waited on, or no board, the arm never fires.
            let board = self.room().and(continuum_kernel::resources::ResourceDaemon::global()).map(|daemon| {
                let mut board = daemon.subscribe();
                board.borrow_and_update();
                board
            });
            let board_change = async move {
                if let Some(mut board) = board {
                    if board.changed().await.is_ok() {
                        return;
                    }
                }
                std::future::pending::<()>().await
            };
            if self.changed() {
                return;
            }
            // Adapter implementations subscribe then recheck this observation.
            // Binding changes were subscribed before the semantic read above.
            tokio::select! {
                result = binding_changes.changed() => {
                    if result.is_err() { return std::future::pending::<()>().await; }
                }
                _ = adapter_change => {}
                _ = grants_change => {}
                _ = board_change => {}
            }
        }
    }
}

/// Everything that can make her genes readable, or make them matter no more. Nothing else sends a turn that waits for them.
struct GenesToldBy<B> {
    binding: tokio::sync::watch::Receiver<B>,
    /// Which model is served here: with none, whose genes they are cannot be said. `None` where nothing serves.
    serving: Option<tokio::sync::watch::Receiver<crate::inference::llama_server::ServingSnapshot>>,
    /// What the trial file says. `None` without a home to keep one in.
    trials: Option<continuum_flow::dataflow::Reader<crate::genome::known_trials::Reading>>,
}

impl<B> GenesToldBy<B> {
    /// Return once `ready`. Each was subscribed before `ready` is first asked and keeps its own place from then on, so
    /// whatever changes after that, during the asking too, asks again.
    async fn until(mut self, ready: impl Fn() -> bool) {
        while !ready() {
            let serving = &mut self.serving;
            let served = async {
                match serving {
                    Some(serving) => serving.changed().await.is_ok(),
                    None => false,
                }
            };
            let trials = &mut self.trials;
            let read = async {
                match trials {
                    Some(trials) => trials.changed().await.is_ok(),
                    None => false,
                }
            };
            // a branch that ends without a word has nothing left to tell, and the others go on
            tokio::select! {
                Ok(()) = self.binding.changed() => {}
                true = served => {}
                true = read => {}
                else => return std::future::pending().await,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // what this catches (Codex, card 10503fbf): a turn parked for its genes that nothing wakes when a model comes to be served
    // on the binding it already has, or when the damaged file is put right in a node where nothing else happens; and one woken
    // by a change that leaves them as unreadable as before.
    #[test]
    fn a_turn_waiting_for_her_genes_is_woken_by_what_makes_them_readable() {
        use crate::inference::llama_server::ServingSnapshot;
        use std::sync::atomic::{AtomicU32, Ordering};
        let served = |model: Option<&str>| ServingSnapshot { active_model: model.map(str::to_owned), ..ServingSnapshot::empty() };
        let (binding, bound) = tokio::sync::watch::channel(());
        let (serving, serves) = tokio::sync::watch::channel(served(None));
        let mut file = continuum_sage::component::Source::<crate::genome::known_trials::Reading>::of_its_owner(continuum_flow::dataflow::TopicName("test/trials"), "test");
        file.say(Err(crate::genome::known_trials::damaged("half a file")));
        let (says, asked) = (file.reader(), AtomicU32::new(0));
        let ready = || {
            asked.fetch_add(1, Ordering::Relaxed);
            serves.borrow().active_model.is_some() && says.latest().is_some_and(|said| said.value.is_ok())
        };
        let told = GenesToldBy { binding: bound, serving: Some(serves.clone()), trials: Some(says.clone()) };
        let mut wait = std::pin::pin!(told.until(ready));
        let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
        let mut parked = || std::future::Future::poll(wait.as_mut(), &mut cx).is_pending();
        assert!(parked() && parked());
        assert_eq!(asked.load(Ordering::Relaxed), 1, "nothing moved: it was asked once");
        serving.send_replace(served(Some("qwen")));
        assert!(parked(), "a model is served, and the file is still damaged");
        file.say(Ok(Vec::new().into()));
        assert!(!parked(), "the file put right wakes it, with nothing else going on");

        // put right while it was being asked, and answered for the file as it was before
        file.say(Err(crate::genome::known_trials::damaged("half a file")));
        let (reader, file) = (file.reader(), std::cell::RefCell::new(Some(file)));
        let ready = || match file.borrow_mut().take() {
            Some(mut file) => {
                file.say(Ok(Vec::new().into()));
                false
            }
            None => true,
        };
        let told = GenesToldBy { binding: binding.subscribe(), serving: None, trials: Some(reader) };
        let mut wait = std::pin::pin!(told.until(ready));
        assert!(std::future::Future::poll(wait.as_mut(), &mut cx).is_ready(), "a repair made during the asking is not lost");

        // a file that cannot be read where the OS tells of no changes: its directory is a file
        let dir = tempfile::tempdir().expect("test: dir");
        std::fs::write(dir.path().join("genome"), "a file").expect("test: written");
        let known = crate::genome::known_trials::Known::of(&crate::genome::gene_trial::GeneTrials::at(dir.path().join("genome/trials.json")));
        assert!(known.read().is_err());
        let (reader, asked) = (known.reader(), AtomicU32::new(0));
        let said = reader.latest().expect("test: said").revision;
        let ready = || {
            asked.fetch_add(1, Ordering::Relaxed);
            known.said().is_ok()
        };
        let told = GenesToldBy { binding: binding.subscribe(), serving: None, trials: Some(reader.clone()) };
        let mut wait = std::pin::pin!(told.until(ready));
        let mut parked = || std::future::Future::poll(wait.as_mut(), &mut cx).is_pending();
        assert!(parked() && parked() && parked());
        assert!(asked.load(Ordering::Relaxed) <= 2, "asked once, and once more for what was said before it subscribed");
        assert_eq!(reader.latest().expect("test: said").revision, said, "its asking says nothing");
    }

    /// A readiness at the window the one determiner decides for this binding (a test adapter is
    /// never on the shared pool, so it is always decided).
    fn readiness(handle: &crate::cognition::model_binding::ModelBindingHandle) -> CapacityReadiness {
        let persona = uuid::Uuid::from_u128(1);
        let observed = handle.load_full();
        let crate::capacity::mind_window::MindWindow::Decided(decided) =
            crate::capacity::mind_window::mind_window(persona, observed.adapter.as_ref(), observed.context_window)
        else {
            panic!("a test adapter is never on the shared pool")
        };
        let window = decided.tokens();
        CapacityReadiness::new(persona, handle.clone(), observed, window)
    }
    use crate::cognition::model_binding::{ModelBinding, ModelBindingState};
    use std::sync::Arc;

    #[test]
    fn capacity_receipts_are_once_per_refusal_across_cloned_projections() {
        let refusal = CapacityRefusal::from(PromptCapacityError { required_tokens: 40, budget_tokens: 20 });
        let projection = refusal.clone();
        let room = uuid::Uuid::new_v4();
        assert!(refusal.note_transition(None, room, "parked", "capacity"));
        assert!(!projection.note_transition(None, room, "parked", "capacity"));
        assert!(projection.note_transition(None, room, "resumed", "placement"));
        assert!(!refusal.note_transition(None, room, "resumed", "input"));
        assert!(!refusal.note_transition(None, room, "stopped", "stop"));
        let next = CapacityRefusal::from(refusal.cause);
        assert_ne!(next.id, refusal.id);
        assert!(next.note_transition(None, room, "parked", "capacity"));
        assert!(next.note_transition(None, room, "stopped", "stop"));
    }

    // Independent parked consumers see publication even before their future is
    // first polled; rebinding equal facts never admits another generation.
    #[tokio::test(start_paused = true)]
    async fn semantic_binding_growth_wakes_all_parked_consumers() {
        let adapter = Arc::new(crate::ai::HeuristicInferenceAdapter::new());
        let handle = Arc::new(ModelBindingState::new(ModelBinding {
            adapter: adapter.clone(),
            model: Some("bound".into()),
            context_window: 4096,
        }));
        let one = readiness(&handle);
        let two = readiness(&handle);
        handle.store(Arc::new(ModelBinding {
            adapter: adapter.clone(),
            model: Some("bound".into()),
            context_window: 4096,
        }));
        assert!(
            tokio::time::timeout(std::time::Duration::from_secs(1), one.wait())
                .await
                .is_err()
        );
        let first = one.wait();
        let second = two.wait();
        handle.store(Arc::new(ModelBinding {
            adapter,
            model: Some("bound".into()),
            context_window: 8192,
        }));
        tokio::time::timeout(std::time::Duration::from_secs(1), async {
            tokio::join!(first, second);
        })
        .await
        .expect("both subscribers observe growth, including pre-poll publication");
    }
    // what this catches (#5752's first window: 199% CPU for 37 minutes): a readiness wait that
    // wakes without a change and spins inside one poll. An unchanged wait parks: its first poll
    // returns Pending. Run on its own thread so a spin fails this test in seconds, never hangs CI.
    #[test]
    fn an_unchanged_capacity_wait_parks_and_never_spins() {
        let (sent, received) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("test runtime"); // a test runtime always builds
            runtime.block_on(async {
                let adapter = Arc::new(crate::ai::HeuristicInferenceAdapter::new());
                let handle = Arc::new(ModelBindingState::new(ModelBinding {
                    adapter, model: Some("bound".into()), context_window: 32768,
                }));
                let unchanged = readiness(&handle);
                let mut wait = Box::pin(unchanged.wait());
                let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
                let parked = std::future::Future::poll(wait.as_mut(), &mut cx).is_pending();
                let _ = sent.send(parked); // the receiver may have timed out already; nothing to report then
            });
        });
        assert_eq!(
            received.recv_timeout(std::time::Duration::from_secs(5)),
            Ok(true),
            "an unchanged wait parks on its first poll; no answer in 5 s means it spins"
        );
    }
    #[tokio::test(start_paused = true)]
    async fn refit_waits_for_changed_capacity_above_provider_bound() {
        let adapter = Arc::new(crate::ai::HeuristicInferenceAdapter::new());
        let handle = Arc::new(ModelBindingState::new(ModelBinding {
            adapter: adapter.clone(), model: Some("bound".into()), context_window: 32768,
        }));
        let refused = readiness(&handle)
            .with_fit_window(16384);
        assert!(tokio::time::timeout(std::time::Duration::from_secs(1), refused.wait()).await.is_err(),
            "unchanged stale nominal capacity is not growth");
        handle.store(Arc::new(ModelBinding {
            adapter, model: Some("bound".into()), context_window: 24576,
        }));
        tokio::time::timeout(std::time::Duration::from_secs(1), refused.wait()).await.unwrap();
        let refused_again = readiness(&handle)
            .with_fit_window(16384);
        assert!(tokio::time::timeout(std::time::Duration::from_secs(1), refused_again.wait()).await.is_err(),
            "a fresh refusal does not retry the same changed advertisement again");
    }

}
