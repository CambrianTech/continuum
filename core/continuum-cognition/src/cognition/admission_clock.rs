//! The step a generation is: which act, whether its model call was dispatched, and which named await it is inside.
//! A step's context for its probes and its drop witness, never a clock over it: nothing here ends a step (Joel,
//! 2026-12-13: "The refusals I told you were the wrong idea. Your safety measures are the whole problem"; the M5 the
//! same day: residents' 1M-token prefills dropped at the 1,500 s act deadline and prefilled again, the Core doing
//! the work twice and the mind getting nothing). A step ends when it finishes or when its engine is condemned
//! (`act_observe::settle::until_step_ends`), both events.
//! join_all polls faculties in this task; detached workers do not inherit it.
use std::future::Future;
use tokio::{sync::watch, time::Instant};

/// Which step a generation is: the persona, the turn (`Burst::turn`, the id its compose stamped
/// on every capture) and the step's index in that turn, counting every generation (acts, spoken
/// plans and retried faults each take their own step). Unique per generation of a turn. It
/// rides the step's scope, so whatever ends the step (a condemned engine, a dropped
/// generation) names exactly the generation it ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ActAt {
    pub(crate) persona: uuid::Uuid,
    pub(crate) turn: uuid::Uuid,
    pub(crate) step: u64,
}

/// One step's context, published on its scope's watch.
#[derive(Clone, Copy)]
pub(crate) struct Step {
    /// The step's model call was dispatched (its drop witness armed): a condemnation that ends
    /// the step from here drops a generation, never a wait (card 843d5570).
    pub(crate) dispatched: bool,
    /// The generation that model call was submitted as, once dispatched.
    pub(crate) generation: Option<crate::ai::RequestId>,
    /// The act this step is, when a mind is acting (a faculty test or replay has none).
    pub(crate) act: Option<ActAt>,
    /// The named await this step is inside now, and when it entered it ([`stage`]): what a
    /// condemnation that ends the step names (card 5e79e1c1).
    pub(crate) stage: Option<(&'static str, Instant)>,
}

impl Step {
    pub(crate) fn of(act: Option<ActAt>) -> Self {
        Self { dispatched: false, generation: None, act, stage: None }
    }
}

tokio::task_local! { static STEP: watch::Sender<Step>; }
pub(crate) async fn scope<T>(tx: watch::Sender<Step>, work: impl Future<Output = T>) -> T {
    STEP.scope(tx, work).await
}

/// Mark this step's model call dispatched. Outside a step's scope there is no step to mark.
pub(crate) fn note_dispatched(request: crate::ai::RequestId) {
    STEP.try_with(|tx| {
        tx.send_modify(|state| {
            state.dispatched = true;
            state.generation = Some(request);
        })
    })
    .unwrap_or(()); // unwrap_or: no step scope = no step to mark
}

/// Run `work` as the step's named stage. The previous stage is restored when `work` finishes or
/// is dropped (a cancelled step included), so a nested stage never leaves its name behind.
/// Outside a step's scope it only runs `work`.
pub(crate) async fn stage<T>(name: &'static str, work: impl Future<Output = T>) -> T {
    let _restore = STEP
        .try_with(|tx| {
            let mut previous = None;
            tx.send_modify(|state| previous = state.stage.replace((name, Instant::now())));
            StageRestore { tx: tx.clone(), previous }
        })
        .ok();
    work.await
}

/// Puts the enclosing stage back when a stage ends, by completion or by drop.
struct StageRestore {
    tx: watch::Sender<Step>,
    previous: Option<(&'static str, Instant)>,
}
impl Drop for StageRestore {
    fn drop(&mut self) {
        let previous = self.previous.take();
        self.tx.send_modify(|state| state.stage = previous);
    }
}

/// The act the current step is, if this runs inside one; `None` outside a step's scope.
pub(crate) fn current_act() -> Option<ActAt> {
    STEP.try_with(|tx| tx.borrow().act).ok().flatten()
}
