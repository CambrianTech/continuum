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

use crate::dataflow::InputRevision;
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
        let lever = self.lever();
        let (least, most, left) = (lever.least.units(), lever.most.units(), lever.left.units());
        if most < least {
            return Err(Broken::Misdeclared { least, most });
        }
        if left == 0 {
            return Ok(None);
        }
        let floor = match (left < least, lever.tail) {
            (false, _) => least,
            (true, Tail::Runs) => left,
            (true, Tail::Waits) => return Ok(None),
        };
        let top = most.min(left).max(floor);
        let holds = |units: u64| grant.holds(self.cost(revisions, Self::Unit::of(units)));
        if !holds(floor) {
            return Ok(None);
        }
        // `fits` always holds; the largest unit that holds is in [fits, top]
        let (mut fits, mut top) = (floor, top);
        while fits < top {
            let mid = fits + (top - fits).div_ceil(2);
            if holds(mid) {
                fits = mid;
            } else {
                top = mid - 1;
            }
        }
        Ok(Some(Self::Unit::of(fits)))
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
