//! A lesson's reply open on the Core between two of its units (IN-PROCESS-LEARNING.md, "The objects": a unit is
//! what the Core is held for; STAGE-CONTRACT.md, "Units").
//!
//! A reply learns as a walk of units: each tile's forward, then each tile's reverse, then her served tail put back.
//! One lesson ran them all in one visit and held the Core from its first unit to its update (the M5, 2026-12-25:
//! 241.7 s and 246.3 s, a turn's service gap 265.6 s behind the second). Here the walk is an object the driver
//! keeps: a visit runs one unit while a turn waits and units back to back while none does, and a turn arriving
//! pauses it, never drains it, so the work done is kept. Between two visits the driver switches to the turn's mind
//! as it does for any turn, which parks the walk's sequence; the next visit binds it back (the fork's
//! `WALK_LIVE_PARK`: parked after every unit, another mind decoding in the stream it left, the same update).
//!
//! When the next visit comes is the lane's (`LaneCore::learning_owed`): each visit's measured time is what
//! learning is charged, so units are spaced by the share learning is owed, not by this file.
//!
//! While a walk is open the context's optimizer is its own (native code refuses a measure, a load, a checkpoint
//! and a second reply), so every other learning job waits behind it. A Release told for its seat, and the engine
//! ending, drain it: its remaining units only restore, and nothing commits.

use std::sync::Arc;
use std::time::{Duration, Instant};

use continuum_persona_engine::persona::{MindId, PersonaId};
use continuum_persona_engine::residency::{LessonRows, Unit};
use llama::{Finished, Optimizer, Shadow};

use super::learning::Job;
use super::{Driver, Tenure};
use crate::inference::learning::{say, Learning as Told, Said, SeatId, SeatState, StepId, StepOutcome, Walked};

/// Where a walk's sequence is bound back for its next unit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum On {
    /// Her own sequence: she holds the lesson's whole context.
    HerCache(PersonaId),
    /// The seat's lesson stream.
    ItsOwnStream,
}

/// The seat a walk learns for, out of the seats while its reply is open and put back when it ends.
pub(super) struct Walker {
    pub(super) seat: SeatId,
    pub(super) mind: PersonaId,
    pub(super) optimizer: Optimizer,
    pub(super) rows: LessonRows,
    pub(super) shadow: Arc<Shadow>,
}

/// One lesson's open reply: whose, where, and what its units have cost so far.
pub(super) struct Walk {
    walker: Walker,
    step: StepId,
    on: On,
    /// The mind the tier learns it as: her, or the lesson stream.
    learns_as: MindId,
    began: Instant,
    /// Its units' own time on the Core, apart from the time it spent parked between them.
    compute: Duration,
    visits: u32,
    beside: u32,
    units: u32,
    decoded: u64,
    trained: u64,
}

impl Walk {
    /// A turn took a step while this walk was open.
    pub(super) fn turn_stepped(&mut self) {
        self.beside += 1;
    }

    pub(super) fn new(walker: Walker, step: StepId, on: On, learns_as: MindId) -> Self {
        Self { walker, step, on, learns_as, began: Instant::now(), compute: Duration::ZERO, visits: 0, beside: 0, units: 0, decoded: 0, trained: 0 }
    }

    pub(super) fn seat(&self) -> SeatId {
        self.walker.seat
    }
}

/// Why an open walk could not take its next unit.
#[derive(Debug, thiserror::Error)]
enum Stuck {
    #[error("her lesson's sequence could not be bound back for its next unit: {0}")]
    Unbound(#[from] super::TurnError),
    #[error("the unit was refused: {0}")]
    Refused(#[from] continuum_persona_engine::engine::DecodeError),
}

/// How a visit left the walk.
enum Visit {
    /// Paused between two units: a turn waits.
    Open,
    Ended(StepOutcome, Option<Arc<str>>),
}

impl Driver<'_, '_> {
    /// One visit of the open walk: one unit when turns already waited (`turns_wait`), else units until a request
    /// arrives (`go_on` false) or the reply ends.
    pub(super) fn walk_on(&mut self, mut walk: Walk, go_on: &mut dyn FnMut() -> bool, turns_wait: bool) {
        if self.learning.releases(walk.seat()) {
            self.engine.learn_drain();
        }
        let visiting = Instant::now();
        let visit = loop {
            match self.walk_unit(&walk) {
                Ok(Unit::More { decoded, trained }) => {
                    walk.units += 1;
                    walk.decoded += u64::from(decoded);
                    walk.trained += u64::from(trained);
                    if turns_wait || !go_on() {
                        break Visit::Open;
                    }
                }
                Ok(Unit::Finished(finished)) => break ended(finished, walk.on),
                // Her sequence could not be bound back, or the tier refused the unit: the reply ends where she is,
                // so the context learns its next lesson. Were it left open (the tier says none was), the seat is
                // quarantined with it.
                Err(stuck) => {
                    let why: Arc<str> = stuck.to_string().into(); // cold: a walk that could not go on
                    break match self.engine.learn_end_away() {
                        Some(finished) => ended(finished, walk.on),
                        None => Visit::Ended(StepOutcome::Refused { why: Arc::clone(&why) }, Some(why)),
                    };
                }
            }
        };
        let took = visiting.elapsed();
        walk.compute += took;
        walk.visits += 1;
        self.learning.optimized(took);
        match visit {
            Visit::Open => self.learning.keep_walk(walk),
            Visit::Ended(outcome, quarantined) => self.end_walk(walk, outcome, quarantined),
        }
    }

    /// The open walk run to its end now, drained: the engine is ending.
    pub(super) fn drain_walk(&mut self) {
        if let Some(walk) = self.learning.take_walk() {
            self.engine.learn_drain();
            self.walk_on(walk, &mut || true, false);
        }
    }

    fn walk_unit(&mut self, walk: &Walk) -> Result<Unit<Finished>, Stuck> {
        match walk.on {
            On::HerCache(hers) => self.switch_to(hers, Tenure::Resident)?,
            On::ItsOwnStream => drop(self.bind_lesson_stream(walk.seat())?),
        }
        let (unit, _took) = self.engine.learn_unit()?;
        Ok(unit)
    }

    fn end_walk(&mut self, walk: Walk, outcome: StepOutcome, quarantined: Option<Arc<str>>) {
        let Walk { walker, step, on, learns_as, began, compute, visits, beside, units, decoded, trained } = walk;
        let quarantined = match self.engine.detach_shadow(learns_as) {
            Ok(()) => quarantined,
            Err(attached) => Some(attached.to_string().into()), // cold: a gene that would not come off
        };
        // a lesson told again (Unchanged) finds what its stream holds; any other end is done with it
        if !matches!(outcome, StepOutcome::Unchanged) {
            self.end_lesson_stream(walker.seat);
        }
        continuum_base::probe!(class = "learning.walk", seat = %walker.seat.0, persona = %walker.mind.0, place = ?on,
            units = units, visits = visits, beside = beside, decoded = decoded, trained = trained,
            compute_ms = compute.as_millis() as u64, open_ms = began.elapsed().as_millis() as u64, outcome = ?outcome,
            "a lesson's walk ended: its units' own Core time apart from the time it was open");
        let seat = walker.seat;
        self.learning.seated_again(walker, quarantined.is_some());
        if let Some(why) = quarantined {
            say(Said::Seat { seat, state: SeatState::Quarantined { why } });
        }
        say(Said::Walked { seat, step, walked: Walked { units, visits, beside, compute } });
        say(Said::Step { seat, step, outcome });
    }
}

fn ended(finished: Finished, on: On) -> Visit {
    match finished {
        // Ended while her sequence was out: nothing applied. The lesson's own stream ends with the walk; her own
        // cache keeps rows past her served prefix that nobody restored, so there her seat is quarantined with them.
        Finished::Away { uncertain, .. } => {
            let why: Arc<str> = "her lesson's sequence could not be bound back: it ended there, nothing applied".into(); // cold: a walk that could not go on
            let quarantined = (uncertain || matches!(on, On::HerCache(_))).then(|| Arc::clone(&why));
            Visit::Ended(StepOutcome::Refused { why }, quarantined)
        }
        Finished::Learned { steps, loss, .. } => Visit::Ended(StepOutcome::Learned { steps, loss }, None),
        Finished::Unchanged { .. } => Visit::Ended(StepOutcome::Unchanged, None),
        Finished::Uncertain { steps, .. } => Visit::Ended(StepOutcome::Uncertain { steps }, None),
        Finished::Failed { refusal, .. } => {
            Visit::Ended(StepOutcome::Refused { why: "her restoration was not confirmed: the seat is quarantined".into() }, Some(refusal.to_string().into())) // cold: a quarantined seat
        }
    }
}

/// Whether `job` releases `seat`.
pub(super) fn releases(job: &Job, seat: SeatId) -> bool {
    matches!(job, Job::Told(Told::Release { seat: released }) if *released == seat)
}
