//! Making each entry fit (ONE-FRAME-ONE-MEMORY.md, "Making each entry fit"; Joel, 2026-11-28: "the algorithm at
//! central command makes it happen and the concern knows what works and/or how to reduce to fit"). One `decide` use
//! case, so its algorithms live in the one registry every decision uses (OpenCV's `cv::Algorithm` reuse): created by
//! name, typed parameters, learned state saved and loaded, compared on replay.
//!
//! The concern declares, through its `Units` (one level) or `Leveled` (several) parent, an offer per level: the unit
//! the frame's time holds at that level, its time and scratch, and the level's measured loss. Central command adds
//! what the placer says at its capacity revision: the room free now, what it could free below this entry, and how
//! long those moves take. The envelope admits only what is feasible; the order it writes is the baseline's choice.
//! hot-path: decided per entry per frame; the situation's buffer is reused.

use std::time::Duration;

use crate::decide::{Algorithms, Baseline, Deferred, Gate, Measured, Unknown, UseCase};
use crate::place::Bytes;

/// One way to run the entry: at a declared level, the unit the frame's time holds there.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Offer {
    /// The concern's level of detail: 0 is its finest.
    pub level: u8,
    pub unit: u64,
    /// The unit's time on the device and its scratch beside what stays resident.
    pub time: Duration,
    pub scratch: Bytes,
    /// What the level gives up, measured in the concern's own unit; 0 at its finest.
    pub loss: Measured<f64>,
}

/// One entry at a frame, as central command sees it.
#[derive(Debug, Clone, PartialEq)]
pub struct Situation {
    /// The concern's offers, finest level first.
    pub offers: Vec<Offer>,
    /// The frame's time left for this entry, after the entries placed before it (the shared grant's time).
    pub time: Duration,
    /// Free on the device at `revision`, after the entries placed before it (the shared grant's bytes).
    pub room: Bytes,
    /// What the placer could free for this entry by moving holdings below its priority, and how long that takes.
    pub freeable: Bytes,
    pub moves: Measured<Duration>,
    /// Everything the host leaves us at `revision`: a floor above this, at every level, is `Infeasible`.
    pub ours: Bytes,
    /// The capacity revision this was read at, recorded with the grant.
    pub revision: u64,
}

/// What a booking waits on (Codex, 2026-11-28 20:27Z): its bytes, from the placer's grant; or only time, the next
/// eligible frame, which a placer grant would never wake.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Wake {
    Bytes,
    Time,
}

/// What central command does with the entry this frame. An offer is named by its index in `Situation::offers`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    /// It fits now: run this offer (its finest level that fits, or a coarser one).
    Run(u8),
    /// It fits once the placer moves holdings below it: prepare this offer's ask, run it when granted.
    AfterMoves(u8),
    /// It waits, booked on what it waits for.
    Book(Wake),
}

/// What the entry came to (Codex: the actual elapsed wait and the measured quality; the wait a choice saved is a
/// matched comparison's, not an outcome's).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Outcome {
    pub waited: Duration,
    pub loss: Measured<f64>,
}

#[derive(Debug, Clone, Copy)]
pub struct Fit;

impl UseCase for Fit {
    type Situation = Situation;
    type Action = Action;
    type Outcome = Outcome;
    const NAME: &'static str = "fit";

    /// Feasible actions only, in the baseline's order: run now (finest first), then after moves (finest first),
    /// then a booking. An offer above everything the host leaves us is no option; only when every declared level is
    /// is the entry `Infeasible` (Codex: never for full precision alone).
    fn envelope(situation: &Situation, admissible: &mut Vec<Action>) -> Gate<Action> {
        let index = |at: usize| u8::try_from(at).ok();
        let possible = situation.offers.iter().any(|offer| offer.scratch <= situation.ours);
        if !possible {
            let least = situation.offers.iter().map(|offer| offer.scratch.0).min().unwrap_or(0); // unwrap_or: a concern with no offers declares nothing to fit
            return Gate::Defer(Deferred { condition: "infeasible: every level's floor above what the host leaves us", have: situation.ours.0 as f64, need: least as f64 });
        }
        let fits_time = |offer: &Offer| offer.time <= situation.time;
        for (at, offer) in situation.offers.iter().enumerate() {
            if offer.scratch <= situation.room && fits_time(offer) {
                admissible.extend(index(at).map(Action::Run));
            }
        }
        let movable = Bytes(situation.room.0.saturating_add(situation.freeable.0));
        for (at, offer) in situation.offers.iter().enumerate() {
            if offer.scratch > situation.room && offer.scratch <= movable && fits_time(offer) {
                admissible.extend(index(at).map(Action::AfterMoves));
            }
        }
        // a level whose bytes fit but whose time does not waits for a frame; one whose bytes do not, for a grant
        let bytes_now = situation.offers.iter().any(|offer| offer.scratch <= movable);
        admissible.push(Action::Book(if bytes_now { Wake::Time } else { Wake::Bytes }));
        Gate::Choose
    }

    fn retain(slot: &mut Situation, from: &Situation) {
        slot.offers.clone_from(&from.offers);
        slot.time = from.time;
        slot.room = from.room;
        slot.freeable = from.freeable;
        slot.moves = from.moves;
        slot.ours = from.ours;
        slot.revision = from.revision;
    }

    fn empty() -> Situation {
        Situation { offers: Vec::new(), time: Duration::ZERO, room: Bytes(0), freeable: Bytes(0), moves: Measured::Unmeasured, ours: Bytes(0), revision: 0 } // cold: an empty slot is built once, at the decider's construction
    }
}

/// How many fit decisions a decider keeps for replay: one per entry per frame, so at a few entries a frame and a frame
/// every few tens of milliseconds, about a minute.
pub const DECISIONS: std::num::NonZeroUsize = match std::num::NonZeroUsize::new(4_096) {
    Some(decisions) => decisions,
    None => std::num::NonZeroUsize::MIN,
};

/// The fit's algorithms by name: the baseline (the envelope's order: least wait, then the finest level).
pub fn algorithms() -> Result<Algorithms<Fit>, Unknown> {
    Algorithms::default().register("baseline", || Box::new(Baseline)) // cold: the registry is built once, with its frame
}
