//! Record: what the engine did, measured and published off the engine thread (CONTINUUM-ENGINE
//! 4.16). The engine hands one [`Fact`] per step and per finished turn to its outbox and goes on.
//! This stage merges the steps into busy spans over a window and publishes the [`EngineSnapshot`]:
//! the engine's busy share and its longest idle gap. The gate is at least 800 permille busy and no
//! gap over 2,000 ms while a mind is resident. It also writes each turn's probe row.
//!
//! A step's span is the engine thread's time on it (bind, prefill chunk or token, including the
//! wait for the device), so the share is the engine's occupancy. A window is one turn: it closes
//! when her turn ends, so a fully idle engine reports its gap with the next turn, measured exactly.

use std::time::{Duration, Instant};

use continuum_flow::{Qos, Stage};
use continuum_persona_engine::protocol::EngineSnapshot;
use tokio::sync::watch;

/// The busy share of `length`, in permille. A step that straddled the window's start counts only up
/// to the window's length, so the share never passes 1000.
fn busy_permille(busy: Duration, length: Duration) -> u16 {
    if length.is_zero() {
        return 0;
    }
    let share = busy.min(length).as_micros() * 1000 / length.as_micros();
    share as u16 // at most 1000, by the min above
}

/// A gap in whole milliseconds; one longer than u32 ms (49 days) reads as the longest a snapshot
/// can say.
fn saturating_ms(gap: Duration) -> u32 {
    gap.as_millis().min(u128::from(u32::MAX)) as u32 // at most u32::MAX by the min: 49 days, which the gate fails either way
}

/// A span in whole milliseconds, the one conversion every turn row uses. Past u64 ms (585 million
/// years) it saturates.
pub(super) fn whole_ms(span: Duration) -> u64 {
    span.as_millis().min(u128::from(u64::MAX)) as u64 // at most u64::MAX by the min, unreachable for a real span
}

/// What the engine reports.
pub(super) enum Fact {
    /// The engine worked on `work` from `started` to `ended`.
    /// `frame` is the engine's frame when it ended (`LaneCore::frame`, the one count of steps).
    Busy { started: Instant, ended: Instant, work: crate::inference::engine_time::Work, tokens: u64, frame: u64 },
    /// A turn reached a transition (admitted, frame started, first progress, refused).
    Transition(super::transition::Transition),
    /// A mind's blocks moved (a swap), as the engine timed it.
    Swap(continuum_persona_engine::engine::Swapped),
    /// A turn ended with an answer.
    Turn(crate::inference::engine_turn::EngineTurn),
    /// Answered once every fact sent before it has been written: the stage is FIFO, so a stop
    /// acknowledges only after its last turns' records are written.
    Barrier(tokio::sync::oneshot::Sender<()>),
}

/// The engine's latest step that moved work: when it ended, what kind it was, and how many rows it
/// moved. The liveness owner reads it to tell a working engine from a stalled one without waiting
/// for a turn to finish; it names no mind and carries no content. `None` on the watch until the
/// first such step.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Progress {
    pub at: Instant,
    pub work: crate::inference::engine_time::Work,
    pub rows: std::num::NonZeroU64,
}

impl Progress {
    /// How long ago this step ended.
    pub fn age(&self, now: Instant) -> Duration {
        now.saturating_duration_since(self.at)
    }
}

pub(super) struct Record {
    incarnation: u64,
    steps: u64,
    window_start: Instant,
    busy: Duration,
    last_end: Instant,
    longest_idle: Duration,
    /// The busy time by kind of work since `time_from`: said at every swap and every turn's end, so a window where no
    /// turn finishes (the 5090's #2507: 900 s, none) still says where its time went.
    time: crate::inference::engine_time::EngineTime,
    time_from: Instant,
    published: watch::Sender<EngineSnapshot>,
    progress: watch::Sender<Option<Progress>>,
}

impl Record {
    pub(super) fn new(incarnation: u64, published: watch::Sender<EngineSnapshot>, progress: watch::Sender<Option<Progress>>) -> Self {
        let now = Instant::now();
        Self { incarnation, steps: 0, window_start: now, busy: Duration::ZERO, last_end: now, longest_idle: Duration::ZERO, time: Default::default(), time_from: now, published, progress }
    }

    /// The snapshot before any window closes.
    pub(super) fn empty(incarnation: u64) -> EngineSnapshot {
        EngineSnapshot { incarnation, frame: 0, observed_at_ms: 0, gpu_busy_permille: 0, longest_idle_ms: 0, minds: Vec::new() }
    }

    fn close_window(&mut self, now: Instant) {
        let length = now.saturating_duration_since(self.window_start);
        let snapshot = EngineSnapshot {
            incarnation: self.incarnation,
            frame: self.steps,
            observed_at_ms: continuum_base::time::EpochMs::now().millis(),
            gpu_busy_permille: busy_permille(self.busy, length),
            longest_idle_ms: saturating_ms(self.longest_idle),
            minds: Vec::new(),
        };
        continuum_base::probe!(
            class = "persona.engine.occupancy",
            busy_permille = u64::from(snapshot.gpu_busy_permille),
            longest_idle_ms = u64::from(snapshot.longest_idle_ms),
            steps = self.steps,
            window = ?length,
            "engine busy share and longest idle gap over one window (gate: >= 800 permille, <= 2000 ms)"
        );
        self.published.send_replace(snapshot);
        self.window_start = now;
        self.busy = Duration::ZERO;
        self.longest_idle = Duration::ZERO;
    }
}

impl Record {
    /// Say the split since the last one, through `at`, on the epoch clock (its end is now's epoch less how long ago
    /// `at` was).
    fn say_time(&mut self, at: Instant) {
        let span = at.saturating_duration_since(self.time_from);
        let to_ms = continuum_base::time::EpochMs::now().millis().saturating_sub(whole_ms(Instant::now().saturating_duration_since(at)));
        let time = crate::inference::engine_time::EngineTime { from_ms: to_ms.saturating_sub(whole_ms(span)), to_ms, ..std::mem::take(&mut self.time) };
        crate::inference::engine_time::say(time);
        self.time_from = at;
    }
}

impl Stage for Record {
    type Input = Fact;
    const QOS: Qos = Qos::Utility;

    async fn handle(&mut self, fact: Fact) {
        match fact {
            Fact::Swap(swapped) => {
                crate::inference::engine_swap::say(swapped.into());
                self.say_time(self.last_end.max(self.time_from));
            }
            Fact::Busy { started, ended, work, tokens, frame } => {
                self.steps = frame;
                let started = started.max(self.last_end); // spans arrive in order; an overlap counts once
                self.longest_idle = self.longest_idle.max(started.saturating_duration_since(self.last_end));
                let took = ended.saturating_duration_since(started);
                self.busy += took;
                self.time.add(work, took, tokens);
                self.last_end = self.last_end.max(ended);
                // a step that moved rows is progress; a switch, a resume or a learning slice that moved none is not
                if let Some(rows) = std::num::NonZeroU64::new(tokens) {
                    self.progress.send_replace(Some(Progress { at: ended, work, rows }));
                }
            }
            // A window is one turn: from the last turn's end through this one's last step, so the
            // idle gap before her turn counts against the share as much as the work in it.
            Fact::Transition(transition) => transition.write(self.incarnation),
            Fact::Turn(turn) => {
                // The in-process writer of the measured prefill rate (card de235c12): every answered turn here
                // ended in a completed prefill on THIS box's lane — her fresh tokens over the engine's own prefill
                // time, keyed by the model that served it, the same key the render budget reads its rate under. The
                // HTTP adapter keeps its writer for external lanes; observe() still skips short prefills and our own
                // transients. Here, off the engine thread, with her row — a file write never runs on the Core's step.
                let served = &turn.served;
                if let Some(tps) = served.measured_prefill_tps() {
                    crate::inference::prefill_rate::observe(&served.model, served.prefill_ms as f64, tps);
                }
                crate::inference::engine_turn::say_turn(turn);
                self.close_window(self.last_end);
                self.say_time(self.last_end.max(self.time_from));
            }
            Fact::Barrier(written) => {
                if written.send(()).is_err() {
                    continuum_base::probe!(class = "persona.engine.barrier_unheard", "a stop stopped waiting for its records to be written");
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::inference::engine_time::Work;

    // what this catches (liveness without a finished turn, Codex 2026-12-16): a long turn reports
    // its progress step by step, so a step that moved rows is published as it lands, while a
    // switch or a learning slice that moved none is not evidence of work and leaves it unchanged.
    #[tokio::test]
    async fn a_step_that_moved_rows_is_published_progress_and_one_that_moved_none_is_not() {
        let (published, _snapshot) = watch::channel(Record::empty(1));
        let (progress_tx, progress) = watch::channel(None);
        let mut record = Record::new(1, published, progress_tx);
        let start = Instant::now();
        let busy = |work, tokens, ms| Fact::Busy { started: start, ended: start + Duration::from_millis(ms), work, tokens, frame: 1 };

        record.handle(busy(Work::Switch, 0, 5)).await;
        assert_eq!(*progress.borrow(), None, "a switch moved no rows");

        record.handle(busy(Work::Prefill, 512, 40)).await;
        let rows = std::num::NonZeroU64::new(512).expect("test: nonzero");
        assert_eq!(*progress.borrow(), Some(Progress { at: start + Duration::from_millis(40), work: Work::Prefill, rows }));

        record.handle(busy(Work::Learn, 0, 90)).await;
        assert_eq!(progress.borrow().map(|p| p.work), Some(Work::Prefill), "a learning slice with no rows leaves the last progress");
    }
}
