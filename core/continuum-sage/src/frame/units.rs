//! Long work done a unit at a time (STAGE-CONTRACT.md, "Units"): the parent every frame entry inherits. A leaf
//! declares only its difference (how its work divides, what a unit costs, what drawing one does); the parent does
//! the shared work once: choosing the largest unit the frame's grant holds, never below the least the leaf is correct
//! at, and checking that a draw did no more than its unit.
//!
//! 1. A special case is a unit size, never a mode: the whole of a piece of work is `unit >= left`.
//! 2. A unit is bounded and declared: `did <= unit`, checked where the draw returns.
//! 3. No refusal for size or pressure: a grant that holds no unit is answered `None` (the entry waits for a later
//!    frame), never a failure.

use std::time::Duration;

use continuum_flow::dataflow::InputRevision;
use crate::place::{Bytes, Quantity};

/// How a leaf's work divides, in its own quantity (rows, tokens, bytes).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Lever<U> {
    /// The smallest unit it is correct at (measured per model and backend, never a guess).
    pub least: U,
    /// The largest one run may take.
    pub most: U,
    /// What remains of the work.
    pub left: U,
    /// What a remainder smaller than `least` does: the leaf says, the parent never lowers its floor (Codex).
    pub tail: Tail,
}

/// What a leaf does with a remainder smaller than its least.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tail {
    /// It runs as a unit of its own: a prompt's last tokens, the last minds' rows.
    Runs,
    /// It waits until a least's worth is there.
    Waits,
}

/// One unit's cost, allocating nothing: its time on the device and its scratch beside what stays resident.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Cost {
    pub time: Duration,
    pub scratch: Bytes,
}

/// What a frame grants an entry: the time and the scratch it may spend.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Grant {
    pub time: Duration,
    pub scratch: Bytes,
}

impl Grant {
    /// The whole grant: every unit the leaf allows, the step as it ran before the lane grants frames by budget.
    pub const WHOLE: Grant = Grant { time: Duration::MAX, scratch: Bytes(u64::MAX) };

    fn holds(self, cost: Cost) -> bool {
        cost.time <= self.time && cost.scratch <= self.scratch
    }
}

/// What a draw did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Did<U> {
    pub did: U,
}

/// A leaf broke the Units contract: its result is not taken.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Broken {
    /// A draw did more than its unit.
    Overdrawn { unit: u64, did: u64 },
    /// Its lever's most is below its least: there is no unit it is correct at, a layout the leaf cannot run on.
    Misdeclared { least: u64, most: u64 },
}

impl std::fmt::Display for Broken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Overdrawn { unit, did } => write!(f, "a draw did {did} units of a {unit}-unit grant"),
            Self::Misdeclared { least, most } => write!(f, "a lever's most ({most}) is below its least ({least})"),
        }
    }
}

impl std::error::Error for Broken {}

/// Long work the frame runs a unit at a time. A leaf implements `lever`, `cost` and `draw`; the parent implements
/// `unit_within` and `run`.
pub trait Units {
    type Unit: Quantity;

    /// How its work divides now.
    fn lever(&self) -> Lever<Self::Unit>;

    /// What one run at `unit` costs, from the leaf's own measure, given the inputs it reads at their revisions.
    fn cost(&self, revisions: &[InputRevision], unit: Self::Unit) -> Cost;

    /// Put one unit of work in the frame. Never more than `unit`.
    fn draw(&mut self, unit: Self::Unit) -> Did<Self::Unit>;

    /// The largest unit `grant` holds, from the leaf's floor up to the most it may take (and no more than is left).
    /// The floor is its least; a remainder below that is its own unit only when the leaf's tail runs, so the parent
    /// never lowers a floor the leaf did not. `Ok(None)`: nothing fits this frame, or nothing is left. Costs rise with
    /// the unit, so a binary search over the leaf's own cost finds it; the search is inclusive, so it never overflows.
    fn unit_within(&self, revisions: &[InputRevision], grant: Grant) -> Result<Option<Self::Unit>, Broken> {
        let Some(span) = Reach::of(self.lever())? else { return Ok(None) };
        Ok(span.largest(|units| grant.holds(self.cost(revisions, Self::Unit::of(units)))).map(Self::Unit::of))
    }

    /// One run within `grant`: the largest unit it holds, drawn, and checked. `Ok(None)`: nothing fits this frame.
    fn run(&mut self, revisions: &[InputRevision], grant: Grant) -> Result<Option<(Self::Unit, Did<Self::Unit>)>, Broken> {
        let Some(unit) = self.unit_within(revisions, grant)? else { return Ok(None) };
        let did = self.draw(unit);
        if did.did > unit {
            return Err(Broken::Overdrawn { unit: unit.units(), did: did.did.units() });
        }
        Ok(Some((unit, did)))
    }
}

/// The units a lever allows now, from its floor (its least, or a remainder below it when its tail runs) to the most it
/// may take of what is left: the one place a lever is read, so every parent searches the same range.
#[derive(Debug, Clone, Copy)]
struct Reach {
    floor: u64,
    top: u64,
}

impl Reach {
    /// `None` when nothing is left or the remainder waits for a least's worth.
    fn of<U: Quantity>(lever: Lever<U>) -> Result<Option<Reach>, Broken> {
        let (least, most, left) = (lever.least.units(), lever.most.units(), lever.left.units());
        if most < least {
            return Err(Broken::Misdeclared { least, most });
        }
        let floor = match (left, left < least, lever.tail) {
            (0, _, _) => return Ok(None),
            (_, false, _) => least,
            (_, true, Tail::Runs) => left,
            (_, true, Tail::Waits) => return Ok(None),
        };
        Ok(Some(Reach { floor, top: most.min(left).max(floor) }))
    }

    /// The largest unit that `holds`, or `None` when even the floor does not. Costs rise with the unit, so a binary
    /// search; inclusive, so it reaches the top of the quantity without overflow.
    fn largest(self, holds: impl Fn(u64) -> bool) -> Option<u64> {
        if !holds(self.floor) {
            return None;
        }
        // `fits` always holds; the largest unit that holds is in [fits, top]
        let (mut fits, mut top) = (self.floor, self.top);
        while fits < top {
            let mid = fits + (top - fits).div_ceil(2);
            if holds(mid) {
                fits = mid;
            } else {
                top = mid - 1;
            }
        }
        Some(fits)
    }
}

/// One level's offers within a frame's `time` and the `room` free now, pushed onto `into`: the largest unit the time
/// holds (its scratch for the placer to find: the floor itself when even it is over the time, so `fit` books it on
/// time), and, when that unit's scratch is more than the room, the largest unit that fits both, the same level reduced
/// to fit (a smaller prefill chunk, fewer rows). Nothing when nothing is left or the floor waits.
fn level_offers<U: Quantity>(sizing: Sizing<U>, revisions: &[InputRevision], cost: impl Fn(&[InputRevision], U) -> Cost, into: &mut Vec<super::fit::Offer>) -> Result<(), Broken> {
    let Sizing { at, lever, within } = sizing;
    let Some(reach) = Reach::of(lever)? else { return Ok(()) };
    let offer = |units: u64| {
        let cost = cost(revisions, U::of(units));
        super::fit::Offer { level: at.level, unit: units, time: cost.time, scratch: cost.scratch, loss: at.loss }
    };
    let timed = reach.largest(|units| cost(revisions, U::of(units)).time <= within.time).unwrap_or(reach.floor); // unwrap_or: the floor over the time is offered as itself, and fit books it on time
    let whole = offer(timed);
    let over_room = whole.scratch > within.scratch;
    into.push(whole);
    if over_room {
        if let Some(fits) = reach.largest(|units| within.holds(cost(revisions, U::of(units)))).filter(|fits| *fits < timed) {
            into.push(offer(fits));
        }
    }
    Ok(())
}

/// What one level is sized against: which level it is, its lever, and the frame's grant.
#[derive(Debug, Clone, Copy)]
struct Sizing<U> {
    at: LevelAt,
    lever: Lever<U>,
    within: Grant,
}

/// Which level an offer is at, and what that level gives up.
#[derive(Debug, Clone, Copy)]
struct LevelAt {
    level: u8,
    loss: crate::decide::Measured<f64>,
}

/// The base's offers (`fit`): every `Units` entry is one level, its finest, losing nothing; its unit as the frame's
/// time holds it, and reduced to the room when that unit does not fit it.
pub trait Offers: Units {
    /// Fill `into` (cleared) with this entry's offers within `within` (the frame's time, the room free now).
    fn offers(&self, revisions: &[InputRevision], within: Grant, into: &mut Vec<super::fit::Offer>) -> Result<(), Broken> {
        into.clear();
        level_offers(Sizing { at: LevelAt { level: 0, loss: crate::decide::Measured::Value(0.0) }, lever: self.lever(), within }, revisions, |revisions, unit| self.cost(revisions, unit), into)
    }
}

/// A level of detail a concern declares: what it gives up there, measured in its own unit (0 at its finest).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Level {
    pub loss: crate::decide::Measured<f64>,
}

/// The intermediate for work with levels of detail (a gene slice's precision, a lesson's rows, a context's summary
/// depth): a leaf adds only its levels and what a unit costs and does at each; the parent expands the offers over
/// them. Level 0 is the finest; `Units::cost` and `Units::draw` are level 0's.
pub trait Leveled: Units {
    fn levels(&self) -> &[Level];
    fn cost_at(&self, revisions: &[InputRevision], level: u8, unit: Self::Unit) -> Cost;
    fn draw_at(&mut self, level: u8, unit: Self::Unit) -> Did<Self::Unit>;

    /// Every declared level's offers within `within`, finest first, each reduced to the room as the base's are.
    fn leveled_offers(&self, revisions: &[InputRevision], within: Grant, into: &mut Vec<super::fit::Offer>) -> Result<(), Broken> {
        into.clear();
        for (at, level) in self.levels().iter().enumerate() {
            let Ok(index) = u8::try_from(at) else { break }; // a level past 255 cannot be named by an offer
            level_offers(Sizing { at: LevelAt { level: index, loss: level.loss }, lever: self.lever(), within }, revisions, |revisions, unit| self.cost_at(revisions, index, unit), into)?;
        }
        Ok(())
    }

    /// Draw `unit` at `level`, checked like the base's run: never more than its unit.
    fn run_at(&mut self, level: u8, unit: Self::Unit) -> Result<Did<Self::Unit>, Broken> {
        let did = self.draw_at(level, unit);
        if did.did > unit {
            return Err(Broken::Overdrawn { unit: unit.units(), did: did.did.units() });
        }
        Ok(did)
    }
}
