//! What a component's handler is given: provenance for what it publishes, and its timers.

use std::collections::HashMap;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use super::{Delivered, Key, Component};
use continuum_flow::dataflow::{Emitter, InputRevision, Provenance, Publisher, RunId, TopicName};
use continuum_flow::StageInput;

/// The component's own input, filled once its worker exists (before any input is handled).
pub(super) struct InputSlot<I>(Arc<OnceLock<StageInput<Delivered<I>>>>);

impl<I> Default for InputSlot<I> {
    fn default() -> Self {
        Self(Arc::new(OnceLock::new()))
    }
}

impl<I> Clone for InputSlot<I> {
    fn clone(&self) -> Self {
        Self(Arc::clone(&self.0))
    }
}

/// Work run with [`Ctx::run`] panicked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Panicked;

/// A component's own input, held by work it started so that work can say what it has as it goes.
pub struct Inbox<I> {
    input: StageInput<Delivered<I>>,
}

impl<I> Clone for Inbox<I> {
    fn clone(&self) -> Self {
        Self { input: self.input.clone() }
    }
}

impl<I> Inbox<I> {
    /// Hand `input` to the component; false once it has stopped.
    pub async fn send(&self, input: I) -> bool {
        self.input.send(Delivered::act(input)).await.is_ok()
    }
}

impl<I> InputSlot<I> {
    pub(super) fn fill(&self, input: &StageInput<Delivered<I>>) {
        // Filled exactly once, by `start`, before the component handles anything.
        let input = input.clone(); // the context keeps its own handle
        self.0.get_or_init(move || input);
    }
}

/// A component's context: its run, the input it is handling, and its timers.
pub struct Ctx<P: Component> {
    run: RunId,
    from: Option<InputRevision>,
    myself: InputSlot<P::Input>,
    /// Its pending deadlines on the node's clock; dropping one cancels it.
    timers: HashMap<Key, continuum_flow::clock::Alarm>,
    /// How much it wants to act, in its own judgment; published by the engine after each input.
    urgency: super::Urgency,
    /// Its subscription windows by topic, to resize live.
    windows: super::wiring::Windows,
}

impl<P: Component> Ctx<P> {
    pub(super) fn new(run: RunId, myself: &InputSlot<P::Input>, windows: super::wiring::Windows) -> Self {
        Self { run, from: None, myself: myself.clone(), timers: HashMap::new(), urgency: super::Urgency::Content, windows }
    }

    /// Resize its window on `topic` (one it hears): from a measurement it just took, never a constant.
    /// Shrinking drops the oldest it holds now. False when it hears no such topic.
    pub fn resize(&self, topic: TopicName, holds: std::num::NonZeroUsize) -> bool {
        // held through the resize: once `Running::take_window` has the window, no resize of this
        // component's can still land on it (Codex on #6236)
        let windows = self.windows.lock();
        let Some(window) = windows.get(&topic) else { return false };
        window.resize(holds);
        true
    }

    pub(super) fn begin(&mut self, from: Option<InputRevision>) {
        self.run.seq += 1;
        self.from = from;
    }

    /// Who produced what is published now, from which input.
    pub fn provenance(&self) -> Provenance {
        Provenance { by: self.run, from: self.from.into_iter().collect() }
    }

    /// Say how much it wants to act. The engine publishes it, with its intake depth beside it,
    /// once this input is handled; it stands until the component says otherwise.
    pub fn need(&mut self, urgency: super::Urgency) {
        self.urgency = urgency;
    }

    /// Its need as the engine publishes it: its urgency and the inputs waiting in its intake;
    /// `None` before its intake exists.
    pub(super) fn current_need(&self) -> Option<super::Need> {
        let waiting = self.myself.0.get()?.waiting();
        Some(super::Need { urgency: self.urgency, waiting })
    }

    /// Publish a state this component writes, stamped with its provenance.
    pub fn publish<T: Send + Sync + 'static>(&self, publisher: &mut Publisher<T>, value: T) -> InputRevision {
        publisher.publish(value, self.provenance())
    }

    /// Emit an event this component writes. Never waits: each subscriber has its own window.
    pub fn emit<T: Send + Sync + 'static>(&self, emitter: &mut Emitter<T>, value: T) -> InputRevision {
        emitter.emit(value)
    }

    /// Deliver `input` to this component `after` from now, replacing any timer under `key`: a
    /// deadline it chose, kept on the node's one clock, never a poll.
    pub fn after(&mut self, key: Key, after: Duration, input: P::Input) {
        self.cancel(key);
        let Some(myself) = self.myself.0.get().cloned() else { return };
        let alarm = continuum_flow::clock::at(tokio::time::Instant::now() + after, move || {
            tokio::spawn(async move {
                if myself.send(Delivered::act(input)).await.is_err() {
                    continuum_base::probe!(class = "sage.component.timer_after_stop", component = P::NAME, "a component stopped before its timer fell due");
                }
            });
        });
        self.timers.insert(key, alarm);
    }

    /// Run blocking `work` (a disk walk, a file write, a hash) off every worker, and hand its result to
    /// this component as an input through `into`. Its handler returns at once: the component keeps
    /// hearing everything else while the work runs, and takes the result like any other input, never
    /// awaiting it inside `handle` (where its worker would be held for the work's whole length).
    pub fn off<R: Send + 'static>(&self, work: impl FnOnce() -> R + Send + 'static, into: impl FnOnce(R) -> P::Input + Send + 'static) {
        let Some(myself) = self.myself.0.get().cloned() else { return };
        tokio::spawn(async move {
            match tokio::task::spawn_blocking(work).await {
                Ok(result) => {
                    if myself.send(Delivered::act(into(result))).await.is_err() {
                        continuum_base::probe!(class = "sage.component.off_after_stop", component = P::NAME, "a component stopped before its off-worker result came back");
                    }
                }
                Err(join) => continuum_base::probe!(class = "sage.component.off_failed", component = P::NAME, why = %join, "a component's off-worker work did not finish"),
            }
        });
    }

    /// Run `work`, a future (a command, a network read), off this component's worker, and hand what it ends with to
    /// this component as an input through `into`: [`Ctx::off`] for async work. A panic inside it reads as
    /// [`Panicked`], never a silence, so whatever waits on it hears that it ended (MIND-PARTS §8b, Hands).
    pub fn run<R: Send + 'static>(&self, work: impl std::future::Future<Output = R> + Send + 'static, into: impl FnOnce(Result<R, Panicked>) -> P::Input + Send + 'static) {
        let Some(myself) = self.myself.0.get().cloned() else { return };
        tokio::spawn(async move {
            let ended = tokio::spawn(work).await.map_err(|_| Panicked);
            if myself.send(Delivered::act(into(ended))).await.is_err() {
                continuum_base::probe!(class = "sage.component.run_after_stop", component = P::NAME, "a component stopped before the work it ran ended");
            }
        });
    }

    /// Where work this component started (with [`Ctx::run`]) says what it has so far, as this component's own input.
    pub fn inbox(&self) -> Option<Inbox<P::Input>> {
        self.myself.0.get().cloned().map(|input| Inbox { input })
    }

    /// Drop the timer under `key`, if any.
    pub fn cancel(&mut self, key: Key) {
        self.timers.remove(&key);
    }
}
