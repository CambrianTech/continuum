//! Exact-step admission time, protected only while its blocking queue advances.
//! join_all polls faculties in this task; detached workers do not inherit it.
use crate::inference::{
    llama_server::{InFlightSlot, SlotWork},
    resource_admission::LaneWait,
};
use std::{future::Future, time::Duration};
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

#[derive(Clone, Copy)]
pub(crate) struct QueueTime {
    base: Instant,
    bound: Duration,
    completed: Duration,
    started: Option<Instant>,
    waiting: usize,
    pub(crate) stalled: bool,
    /// The step's model call was dispatched (its drop witness armed): a deadline that ends
    /// the step from here drops a generation, never a wait (card 843d5570).
    pub(crate) dispatched: bool,
    /// The generation that model call was submitted as, when it carried a request id: what the
    /// deadline reads the in-process engine's progress by (#6289).
    pub(crate) generation: Option<crate::inference::llama_server::GenerationKey>,
    /// The act this step is, when a mind is acting (a faculty test or replay has none).
    pub(crate) act: Option<ActAt>,
    /// The named await this step is inside now, and when it entered it ([`stage`]): what a
    /// deadline that ends the step names, so a park is never anonymous (card 5e79e1c1).
    pub(crate) stage: Option<(&'static str, Instant)>,
}
impl QueueTime {
    pub(crate) fn new(base: Instant, bound: Duration, act: Option<ActAt>) -> Self {
        Self {
            base,
            bound,
            completed: Duration::ZERO,
            started: None,
            waiting: 0,
            stalled: false,
            dispatched: false,
            generation: None,
            act,
            stage: None,
        }
    }
    /// Generation extensions accrue only outside a registered wait. Completed
    /// intervals include cancelled waits, but their step's state is never reused.
    pub(crate) fn deadline(self) -> Option<Instant> {
        if self.started.is_some() {
            None
        } else {
            Some(self.base + self.completed)
        }
    }
    pub(crate) fn extend(&mut self) {
        self.base += self.bound;
    }
}

tokio::task_local! { static QUEUE_TIME: watch::Sender<QueueTime>; }
pub(crate) async fn scope<T>(tx: watch::Sender<QueueTime>, work: impl Future<Output = T>) -> T {
    QUEUE_TIME.scope(tx, work).await
}
/// Mark this step's model call dispatched. Outside a step's scope there is no deadline to
/// classify, so there is nothing to mark.
pub(crate) fn note_dispatched(request: Option<&str>) {
    QUEUE_TIME
        .try_with(|tx| {
            tx.send_modify(|state| {
                state.dispatched = true;
                state.generation = request.map(crate::inference::llama_server::GenerationKey::of);
            })
        })
        .unwrap_or(()); // unwrap_or: no step scope = no step deadline to tell a drop from a wait
}

/// Run `work` as the step's named stage: the step's deadline, if it ends the step inside, names
/// `name` and how long the step had been in it. The previous stage is restored when `work`
/// finishes or is dropped (a cancelled step included), so a nested stage never leaves its name
/// behind. Outside a step's scope it only runs `work`.
pub(crate) async fn stage<T>(name: &'static str, work: impl Future<Output = T>) -> T {
    let _restore = QUEUE_TIME
        .try_with(|tx| {
            let mut previous = None;
            tx.send_modify(|state| previous = state.stage.replace((name, Instant::now())));
            StageRestore {
                tx: tx.clone(),
                previous,
            }
        })
        .ok();
    work.await
}

/// Puts the enclosing stage back when a stage ends, by completion or by drop.
struct StageRestore {
    tx: watch::Sender<QueueTime>,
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
    QUEUE_TIME.try_with(|tx| tx.borrow().act).ok().flatten()
}

struct Waiting(watch::Sender<QueueTime>);
impl Drop for Waiting {
    fn drop(&mut self) {
        self.0.send_modify(|state| {
            state.waiting -= 1;
            if state.waiting == 0 {
                if let Some(started) = state.started.take() {
                    state.completed += started.elapsed();
                }
            }
        });
    }
}

pub(crate) struct QueueProgress {
    pub(crate) grants: (u64, u64),
    pub(crate) holders: Vec<(u64, InFlightSlot, Option<SlotWork>)>,
}
impl QueueProgress {
    fn advanced_from(&self, previous: &Self) -> bool {
        self.grants != previous.grants
            || self.holders.iter().any(|(id, slot, now)| {
                previous.holders.iter().any(|(old_id, old_slot, before)| {
                    id == old_id
                        && slot == old_slot
                        && before.is_some()
                        && crate::inference::llama_server::slot_advanced(*before, *now)
                })
            })
    }
}
async fn sample(wait: &LaneWait) -> QueueProgress {
    let snapshot = wait.progress();
    let holders =
        futures::future::join_all(snapshot.holders.into_iter().filter_map(|(id, persona)| {
            crate::inference::llama_server::in_flight_slot(persona).map(|slot| async move {
                let work = crate::inference::llama_server::slot_work(
                    &slot.root,
                    slot.slot,
                    probe_client(),
                )
                .await;
                (id, slot, work)
            })
        }))
        .await;
    QueueProgress {
        grants: snapshot.grants,
        holders,
    }
}
fn probe_client() -> &'static reqwest::Client {
    static CLIENT: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();
    CLIENT.get_or_init(reqwest::Client::new)
}
/// Registered from the acquisition's first poll until completion or drop,
/// including time pending. Grant, directed yield, cancellation and shutdown all
/// release the original entry. Checkpoints use the existing act bound, not a
/// new queue timeout; only actual relevant grants or holder work extend a wait.
pub(crate) async fn waiting<T>(wait: LaneWait, acquire: impl Future<Output = T>) -> T {
    waiting_with_probe(acquire, || sample(&wait)).await
}

/// Her wait for a window grant ([`window_grant`]), registered like a lane wait: its time is the scheduler's, never her
/// act's. It ends at a checkpoint only if HER place did not move, not if grants merely changed. The
/// IntelMac, 2026-11-22: 20 acts waited the whole 25-minute floor in `deliberation.window_grant`
/// (9,547 `delib.window.waiting` re-decisions) and were dropped by the act timer, never dispatched.
/// The ONE way deliberation waits for her window: the named stage and its registration together, so
/// the call site cannot take one without the other.
pub(crate) async fn window_grant<T>(persona: uuid::Uuid, acquire: impl Future<Output = T>) -> T {
    window_grant_with(acquire, move || {
        crate::capacity::window_grant::waiting_place(persona)
    })
    .await
}

/// [`window_grant`] with her place read from `place`: the production stage and registration, with
/// only the place source a test scripts.
pub(crate) async fn window_grant_with<T>(
    acquire: impl Future<Output = T>,
    mut place: impl FnMut() -> Option<crate::capacity::window_grant::WaitingPlace>,
) -> T {
    let mut moved = GrantPlace::default();
    stage(
        "deliberation.window_grant",
        waiting_with_probe(acquire, move || std::future::ready(moved.observe(place()))),
    )
    .await
}

/// What counts as her moving toward a grant, across checkpoints: being granted where she was not,
/// or fewer owed minds ahead of her than she has ever had. Churn, minds reordering, a newcomer ahead
/// of her, or staying granted while her hold is refused, move nothing.
#[derive(Default)]
struct GrantPlace {
    granted: bool,
    fewest_ahead: Option<usize>,
    moves: u64,
}

impl GrantPlace {
    fn observe(
        &mut self,
        place: Option<crate::capacity::window_grant::WaitingPlace>,
    ) -> QueueProgress {
        use crate::capacity::window_grant::WaitingPlace;
        match place {
            Some(WaitingPlace::Granted) => {
                if !self.granted {
                    self.moves += 1;
                }
                self.granted = true;
            }
            Some(WaitingPlace::Owed { ahead }) => {
                self.granted = false;
                if self.fewest_ahead.is_none_or(|fewest| ahead < fewest) {
                    // the first sighting sets her baseline; only a later, smaller count is a move
                    if self.fewest_ahead.is_some() {
                        self.moves += 1;
                    }
                    self.fewest_ahead = Some(ahead);
                }
            }
            Some(WaitingPlace::Unqueued) | None => self.granted = false,
        }
        QueueProgress {
            grants: (self.moves, 0),
            holders: Vec::new(),
        }
    }
}

pub(crate) async fn waiting_with_probe<T, P, S>(acquire: impl Future<Output = T>, mut probe: P) -> T
where
    P: FnMut() -> S,
    S: Future<Output = QueueProgress>,
{
    let guard = QUEUE_TIME
        .try_with(|tx| {
            tx.send_modify(|state| {
                if state.waiting == 0 {
                    let now = Instant::now();
                    // Expired registration never earns time, even if it later completes.
                    if now < state.base + state.completed {
                        state.started = Some(now);
                    }
                }
                state.waiting += 1;
            });
            Waiting(tx.clone())
        })
        .ok();
    let monitor = async {
        if let Some(guard) = &guard {
            let bound = guard.0.borrow().bound;
            let mut previous = probe().await;
            loop {
                tokio::time::sleep(bound).await;
                let current = probe().await;
                if crate::inference::llama_server::engine_condemned()
                    || !current.advanced_from(&previous)
                {
                    continuum_base::probe!(
                        class = "settle.queue.stalled",
                        bound_s = bound.as_secs(),
                        "the registered queue made no relevant grant or blocking-slot progress within the act bound"
                    );
                    guard.0.send_modify(|state| state.stalled = true);
                    break;
                }
                previous = current;
            }
        }
        std::future::pending::<T>().await
    };
    tokio::select! {
        biased;
        value = acquire => value,
        value = monitor => value,
    }
}
