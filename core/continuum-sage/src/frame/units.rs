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

/// A draw that did more than its unit: the leaf broke the contract, and its result is not taken.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Overdrawn {
    pub unit: u64,
    pub did: u64,
}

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

    /// The largest unit `grant` holds, between the leaf's least and the most it may take (and no more than is left);
    /// `None` when even the least does not fit or nothing is left. Costs rise with the unit, so a binary search over
    /// the leaf's own cost finds it in a few calls.
    fn unit_within(&self, revisions: &[InputRevision], grant: Grant) -> Option<Self::Unit> {
        let lever = self.lever();
        let top = lever.most.units().min(lever.left.units());
        let floor = lever.least.units().min(top);
        if top == 0 || !grant.holds(self.cost(revisions, Self::Unit::of(floor))) {
            return None;
        }
        let (mut fits, mut over) = (floor, top + 1);
        while over - fits > 1 {
            let mid = fits + (over - fits) / 2;
            if grant.holds(self.cost(revisions, Self::Unit::of(mid))) {
                fits = mid;
            } else {
                over = mid;
            }
        }
        Some(Self::Unit::of(fits))
    }

    /// One run within `grant`: the largest unit it holds, drawn, and checked. `Ok(None)`: nothing fits this frame.
    fn run(&mut self, revisions: &[InputRevision], grant: Grant) -> Result<Option<(Self::Unit, Did<Self::Unit>)>, Overdrawn> {
        let Some(unit) = self.unit_within(revisions, grant) else { return Ok(None) };
        let did = self.draw(unit);
        if did.did > unit {
            return Err(Overdrawn { unit: unit.units(), did: did.did.units() });
        }
        Ok(Some((unit, did)))
    }
}

impl std::fmt::Display for Overdrawn {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "a draw did {} units of a {}-unit grant", self.did, self.unit)
    }
}

impl std::error::Error for Overdrawn {}
