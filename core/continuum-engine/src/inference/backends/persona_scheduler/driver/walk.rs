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
//! ending, cancel it where its stream is (`Learns::learn_cancel`): bound, its served tail is restored; parked, it
//! ends there with nothing applied. It is never drained and then bound: native code ends a drained reply whose
//! mind is saved out, and a step after that is a failure (Cormac on #6591).
//!
//! A walk is always on the lesson's own stream. A lesson once learned on her own sequence when she held its
//! whole context (0 of 672 lessons on two nodes' journals, 2026-12-25); with turns served between its units,
//! hers among them, her turn would decode into rows the reply still owned, so that place is gone.

use std::sync::Arc;
use std::time::{Duration, Instant};

use continuum_persona_engine::persona::{MindId, PersonaId};
use continuum_persona_engine::residency::{LessonRows, Unit, UnitFit};
use continuum_sage::decide::cases::lane_core::Trained;
use llama::{Finished, Optimizer, Shadow};

use super::arrival::Wait;
use super::learning::{Job, Optimized};
use super::Driver;
use crate::inference::learning::{say, Learning as Told, Said, SeatId, SeatState, StepId, StepOutcome, Walked};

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
    /// The mind the tier learns it as: the seat's lesson stream.
    learns_as: MindId,
    began: Instant,
    /// Its units' own time on the Core, as the engine measured each.
    compute: Duration,
    /// Its visits' time binding its stream back, apart from its units.
    moving: Duration,
    visits: u32,
    beside: u32,
    units: u32,
    decoded: u64,
    trained: u64,
    /// The rows of its tiles, and the context they lie past.
    tile: std::num::NonZeroU32,
    context: u64,
    /// The most rows the next unit that trains may, decided when the one before it said what it took.
    width: Option<std::num::NonZeroU32>,
    /// The time of the units that decoded again to reach its rows.
    again: Duration,
    /// The most rows one of its units trained.
    widest: u32,
    /// What asking whether its units fit has cost, and how often one did not at the size first chosen.
    asking: Duration,
    refitted: u32,
    /// No unit of it fits now: the room when that was found. It goes on when there is more room than that, or a turn has
    /// stepped since, for a step is what gives the device's memory back.
    waits: Option<Room>,
}

/// The room as two owners say it: the pager's revision, and the device memory the node's authority has free. None is what
/// has not been said, never nothing free.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Room {
    pub(super) pager: Option<u64>,
    pub(super) free: Option<u64>,
}

impl Room {
    /// Whether this is more room than `seen`: the pager moved minds since, or more of the device is free. Each asking is
    /// then under more free memory than the last, so an asking that itself moves the board cannot wake itself for ever.
    pub(super) fn is_more_than(self, seen: Room) -> bool {
        self.pager != seen.pager || self.free > seen.free
    }
}

/// A reply as it opened on the tier: the mind it learns as, its tile, and the context before it.
pub(super) struct Opened {
    pub(super) learns_as: MindId,
    pub(super) tile: std::num::NonZeroU32,
    pub(super) context: u64,
}

impl Walk {
    /// A turn took a step while this walk was open.
    pub(super) fn turn_stepped(&mut self) {
        self.beside += 1;
        self.asks_again();
    }

    /// Something gave memory back: whether its next unit fits is asked again.
    pub(super) fn asks_again(&mut self) {
        self.waits = None;
    }

    pub(super) fn new(walker: Walker, step: StepId, opened: Opened) -> Self {
        let Opened { learns_as, tile, context } = opened;
        Self { walker, step, learns_as, began: Instant::now(), compute: Duration::ZERO, moving: Duration::ZERO, visits: 0, beside: 0, units: 0, decoded: 0, trained: 0, tile, context, width: None, again: Duration::ZERO, widest: 0, asking: Duration::ZERO, refitted: 0, waits: None }
    }

    pub(super) fn seat(&self) -> SeatId {
        self.walker.seat
    }

    /// Whether none of its units fits while the room is still as `room` says.
    pub(super) fn waits_on(&self, room: Room) -> bool {
        self.waits.is_some_and(|seen| !room.is_more_than(seen))
    }
}

/// Why an open walk could not take its next unit.
#[derive(Debug, thiserror::Error)]
enum Stuck {
    #[error("her lesson's sequence could not be bound back for its next unit: {0}")]
    Unbound(#[from] super::TurnError),
    #[error("the unit was refused: {0}")]
    Refused(#[from] continuum_persona_engine::engine::DecodeError),
    #[error("a unit trained {trained} rows and was told {width:?} at most")]
    Unbounded { trained: u32, width: Option<std::num::NonZeroU32> },
}

/// What the engine takes for the walk's next unit.
enum Fits {
    /// It trains this many rows at most.
    Rows(std::num::NonZeroU32),
    /// It trains none: a forward tile, a replay, the tail put back.
    Untrained,
    /// Not even one row fits now.
    NoRoom,
}

/// What asking for the next unit came to.
enum Next {
    Ran(Unit<Finished>, Duration),
    /// None fits, under the room as it stood before it was asked.
    NoRoom(Room),
}

/// How a visit left the walk.
enum Visit {
    /// Paused between two units: a turn waits, or the room does not hold one.
    Open,
    Ended(StepOutcome, Option<Arc<str>>),
}

impl Driver<'_, '_> {
    /// One visit of the open walk: one unit when turns already waited (`turns_wait`), else units until a request
    /// arrives (`go_on` false) or the reply ends.
    pub(super) fn walk_on(&mut self, mut walk: Walk, go_on: &mut dyn FnMut() -> bool, turns_wait: bool) {
        if self.learning.releases(walk.seat()) {
            return self.cancel_walk(walk);
        }
        self.arrival.wakes(Wait::Nobody); // it is asked now, and says so again if it is refused
        let visiting = Instant::now();
        let mut units = Duration::ZERO;
        let before = (walk.units, walk.decoded, walk.trained);
        let visit = loop {
            match self.walk_unit(&mut walk) {
                Ok(Next::NoRoom(room)) => {
                    walk.waits = Some(room);
                    self.arrival.wakes(Wait::Past(room.free));
                    continuum_base::probe!(class = "learning.walk.no_room", seat = %walk.walker.seat.0, trained = walk.trained, units = walk.units,
                        "no unit of the open walk fits the device now: it stays open, what it learned kept, until the room changes or a turn has stepped");
                    break Visit::Open;
                }
                Ok(Next::Ran(Unit::More { decoded, trained }, took)) => {
                    units += took;
                    walk.units += 1;
                    walk.decoded += u64::from(decoded);
                    walk.trained += u64::from(trained);
                    if trained > 0 {
                        self.lane.trained(Trained { rows: trained, took, again: std::mem::take(&mut walk.again) });
                        walk.widest = walk.widest.max(trained);
                    } else if walk.trained > 0 {
                        walk.again += took; // back from a checkpoint to the next unit's rows
                    }
                    if turns_wait || !go_on() {
                        break Visit::Open;
                    }
                }
                Ok(Next::Ran(Unit::Finished(finished), took)) => {
                    units += took;
                    break ended(finished);
                }
                // Her sequence could not be bound back, or the tier refused the unit: the reply ends where she is,
                // so the context learns its next lesson. Were it left open (the tier says none was), the seat is
                // quarantined with it.
                Err(stuck) => {
                    let why: Arc<str> = stuck.to_string().into(); // cold: a walk that could not go on
                    break match self.engine.learn_cancel() {
                        Some(finished) => ended(finished),
                        None => Visit::Ended(StepOutcome::Refused { why: Arc::clone(&why) }, Some(why)),
                    };
                }
            }
        };
        let took = visiting.elapsed();
        walk.compute += units;
        walk.moving += took.saturating_sub(units);
        walk.visits += 1;
        self.learning.optimized(Optimized { took, compute: units, units: walk.units - before.0, decoded: walk.decoded - before.1, trained: walk.trained - before.2 });
        match visit {
            Visit::Open => self.learning.keep_walk(walk),
            Visit::Ended(outcome, quarantined) => self.end_walk(walk, outcome, quarantined),
        }
    }

    /// The open walk ended now: the engine is ending.
    pub(super) fn drain_walk(&mut self) {
        if let Some(walk) = self.learning.take_walk() {
            self.cancel_walk(walk);
        }
    }

    /// End `walk` where its stream is, without binding it: its seat is released, or the engine is ending.
    fn cancel_walk(&mut self, walk: Walk) {
        self.arrival.wakes(Wait::Nobody);
        let cancelling = Instant::now();
        let visit = match self.engine.learn_cancel() {
            Some(finished) => ended(finished),
            None => {
                let why: Arc<str> = "the driver held a walk the tier had no reply for".into(); // cold: a cancelled walk
                Visit::Ended(StepOutcome::Refused { why: Arc::clone(&why) }, Some(why))
            }
        };
        // a cancelled walk ran no unit in this job: its time is the cancel's own
        self.learning.optimized(Optimized { took: cancelling.elapsed(), compute: Duration::ZERO, units: 0, decoded: 0, trained: 0 });
        if let Visit::Ended(outcome, quarantined) = visit {
            self.end_walk(walk, outcome, quarantined);
        }
    }

    /// The next unit, her stream bound and what it may train settled before it: the engine holds what it was told with the
    /// open reply, and nothing here rests on what a bind leaves of that. One that trains past what the engine took is a
    /// hold nobody sized, and ends the walk.
    fn walk_unit(&mut self, walk: &mut Walk) -> Result<Next, Stuck> {
        self.bind_lesson_stream(walk.seat())?;
        let room = self.arrival.room(); // before the asking: a change that comes meanwhile is newer than this
        let told = match self.fitted(walk)? {
            Fits::Rows(rows) => Some(rows),
            Fits::Untrained => None,
            Fits::NoRoom => return Ok(Next::NoRoom(room)),
        };
        let (unit, took) = self.engine.learn_unit()?;
        if let Unit::More { trained: trained @ 1.., .. } = unit {
            if told.is_none_or(|width| trained > width.get()) {
                return Err(Stuck::Unbounded { trained, width: told });
            }
            walk.width = None;
        }
        Ok(Next::Ran(unit, took))
    }

    /// The rows of the next unit: chosen by what the units before it took, then held to what the device has room for now.
    /// The room is asked of the very size that runs. One that fits says nothing of a smaller one (a graph packs as it
    /// packs), so when fewer fit the lane chooses again among those, and that size is asked: each time fewer, so it ends.
    fn fitted(&mut self, walk: &mut Walk) -> Result<Fits, Stuck> {
        let mut most = walk.tile;
        loop {
            let width = match walk.width {
                Some(width) => width,
                None => *walk.width.insert(self.lane.learning_unit(walk.context, most)),
            };
            let (fit, took) = self.engine.learn_fit(width)?;
            walk.asking += took;
            let fits = match fit {
                UnitFit::Ready(fits) => fits,
                // settled when the unit was rewound: nothing chosen now moves it
                UnitFit::Fixed(rows) => return Ok(Fits::Rows(rows)),
                UnitFit::Forward => return Ok(Fits::Untrained),
                UnitFit::NoRoom => {
                    walk.width = None; // chosen again when there is room
                    return Ok(Fits::NoRoom);
                }
                // the engine cannot say on this device: told as chosen, and its own admission decides as it runs
                UnitFit::Unknown => width,
            };
            if fits >= width {
                return Ok(if self.engine.learn_widest(width) { Fits::Rows(width) } else { Fits::Untrained });
            }
            walk.refitted += 1;
            walk.width = None;
            most = fits;
        }
    }

    fn end_walk(&mut self, walk: Walk, outcome: StepOutcome, quarantined: Option<Arc<str>>) {
        let Walk { walker, step, learns_as, began, compute, moving, visits, beside, units, decoded, trained, tile, context, widest, asking, refitted, .. } = walk;
        let quarantined = match self.engine.detach_shadow(learns_as) {
            Ok(()) => quarantined,
            Err(attached) => Some(attached.to_string().into()), // cold: a gene that would not come off
        };
        // a lesson told again (Unchanged) finds what its stream holds; any other end is done with it
        if !matches!(outcome, StepOutcome::Unchanged) {
            self.end_lesson_stream(walker.seat);
        }
        continuum_base::probe!(class = "learning.walk", seat = %walker.seat.0, persona = %walker.mind.0,
            units = units, visits = visits, beside = beside, decoded = decoded, trained = trained,
            tile = tile.get(), widest = widest, context = context, refitted = refitted, asking_us = asking.as_micros() as u64,
            compute_ms = compute.as_millis() as u64, moving_ms = moving.as_millis() as u64, open_ms = began.elapsed().as_millis() as u64, outcome = ?outcome,
            "a lesson's walk ended: its units' own Core time apart from the time it was open");
        let seat = walker.seat;
        self.learning.seated_again(walker, quarantined.is_some());
        if let Some(why) = quarantined {
            say(Said::Seat { seat, state: SeatState::Quarantined { why } });
        }
        say(Said::Walked { seat, step, walked: Walked { units, visits, beside, compute, moving } });
        say(Said::Step { seat, step, outcome });
    }
}

fn ended(finished: Finished) -> Visit {
    match finished {
        // Ended while its stream was out: nothing applied, and the lesson's stream ends with the walk. A graph that
        // was mid-update leaves her shadow uncertain: the seat is quarantined with it.
        Finished::Away { uncertain, .. } => {
            let why: Arc<str> = "her lesson ended while its stream was out: nothing applied".into(); // cold: a walk ended away
            Visit::Ended(StepOutcome::Refused { why: Arc::clone(&why) }, uncertain.then_some(why))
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

/// Who waits on the Core when learning could take it between two steps.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Waiting {
    /// No turn, and no request arriving.
    Nobody,
    /// Turns admitted: stepping, waiting their turn, or asleep for room.
    Turns,
    /// A request not yet read. It may be more urgent than anything admitted, so it is read before anything else runs.
    Arriving,
}

/// What the Core holds between two steps: who waits, and whether the lane owes learning a step.
#[derive(Debug, Clone, Copy)]
pub(super) struct Beside {
    pub(super) waiting: Waiting,
    pub(super) owed: bool,
}

/// How long learning takes the Core for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Takes {
    /// A request is arriving, or turns wait and the lane owes learning nothing: they go first.
    Nothing,
    /// Beside turns, paid by the lane's share: one unit of the walk, then the turns.
    OneUnit,
    /// Nobody waits: units until a request arrives.
    UntilAsked,
}

impl Beside {
    /// A turn counts whatever it waits for. One asleep for room waits for the room an open walk's stream may hold, and
    /// the room is given up only when the thread comes back from the walk. The lane owes nothing beside a turn more
    /// urgent than Want (`LaneCore::decide`), so no unit lands inside her answer.
    pub(super) fn takes(self) -> Takes {
        match (self.waiting, self.owed) {
            (Waiting::Nobody, _) => Takes::UntilAsked,
            (Waiting::Turns, true) => Takes::OneUnit,
            (Waiting::Turns, false) | (Waiting::Arriving, _) => Takes::Nothing,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // what this catches: a walk that never asks again on a device whose pager says nothing (the 5090), one that asks for
    // memory taken away, or for a board that merely moved, and memory not measured read as none free.
    #[test]
    fn a_walk_asks_again_only_for_more_room_than_it_was_refused_in() {
        let room = |pager, free| Room { pager, free };
        let seen = room(Some(4), Some(100));
        assert!(!seen.is_more_than(seen) && !room(Some(4), Some(60)).is_more_than(seen));
        assert!(room(Some(4), Some(101)).is_more_than(seen) && room(Some(5), Some(60)).is_more_than(seen));
        assert!(!room(Some(4), None).is_more_than(seen), "no longer measured is not more");
        assert!(room(None, Some(0)).is_more_than(Room::default()), "measured for the first time is worth one asking");
    }

    // what this catches (the M5, 2026-12-25 22:04-22:07Z, b6e0fd0696): a turn asleep for room read as an idle Core. The
    // walk then ran units until a request arrived, 210 s in one visit, while a 4,902-token one-off admitted 17 minutes
    // earlier waited for the room. Any admitted turn bounds learning to one unit, and only when the lane owes it; a request
    // arriving is read before any unit.
    #[test]
    fn a_turn_present_bounds_learning_to_the_unit_the_lane_owes() {
        let core = |waiting, owed| Beside { waiting, owed }.takes();
        assert_eq!(core(Waiting::Nobody, false), Takes::UntilAsked, "an idle Core learns until asked");
        assert_eq!(core(Waiting::Nobody, true), Takes::UntilAsked);
        assert_eq!(core(Waiting::Turns, true), Takes::OneUnit, "a turn, even asleep for room, is a turn waiting");
        assert_eq!(core(Waiting::Turns, false), Takes::Nothing, "unpaid learning waits for the turns");
        assert_eq!(core(Waiting::Arriving, true), Takes::Nothing, "a request not yet read is read first: it may be Urgent");
        assert_eq!(core(Waiting::Arriving, false), Takes::Nothing);
    }
}
