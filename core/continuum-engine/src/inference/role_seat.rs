//! A role's seat on this node (ONE-RESIDENT-MODEL-PATIENT-DOCTOR-DREAM §12: "a role is an objective, a room and a
//! seat"): the mind a role's turns are owned by, and its hosting said into the node's registry
//! (`inference::resident_need`) for exactly as long as the role holds work. THE-LANE-ON-SAGE, "A resident is always
//! on the horizon": "Each resident hosted here is a lane candidate at all times, carrying her folded need ... and her
//! first-eligible time (aging is real only from it)". A role with work is such a candidate, so its turns age from when
//! the work arrived and a busy resident cannot starve them; a role with none is not hosted and costs the lane nothing.
//!
//! Work is held by a value ([`Held`]), never by a pair of calls: a pass that is dropped at an await lets go of the
//! seat by being dropped, so the role is never left hosted with nothing to do. Holders are counted, so several
//! sources worked at once keep one hosting, and it ends when the last of them lets go. Each change of the count is
//! said under the seat's own lock, so the registry hears "hosted" and "unhosted" in the order they happened: a last
//! drop racing a new hold can never leave a held seat said unhosted.
//!
//! A role has ONE seat on a node ([`Seats`]): whoever asks for the seat of a mind gets the same one, so two passes
//! composed apart share its count. Two seats for one mind would each say their own "unhosted" into a registry that
//! keeps the latest, and the first to let go would unhost a role the other still holds (Codex on #6741).

use std::collections::HashMap;
use std::sync::{Arc, OnceLock};

use continuum_sage::component::Urgency;
use parking_lot::Mutex;
use uuid::Uuid;

use crate::inference::resident_need::{Hosting, Residents};

/// One role's seat: its mind and how many hold it now. Made only by [`Seats`], once for each mind.
pub struct RoleSeat {
    mind: Uuid,
    registry: &'static Residents,
    holders: Mutex<u64>,
}

/// Every role's seat on one registry, one for each mind.
pub struct Seats {
    registry: &'static Residents,
    seats: Mutex<HashMap<Uuid, Arc<RoleSeat>>>,
}

impl Seats {
    /// This node's seats, on the node's registry.
    pub fn node() -> &'static Self {
        static NODE: OnceLock<Seats> = OnceLock::new();
        NODE.get_or_init(|| Self::on(Residents::node()))
    }

    fn on(registry: &'static Residents) -> Self {
        Self { registry, seats: Mutex::new(HashMap::new()) }
    }

    /// The seat of the role whose mind is `mind`: the same one to every caller.
    pub fn of(&self, mind: Uuid) -> Arc<RoleSeat> {
        let mut seats = self.seats.lock();
        Arc::clone(seats.entry(mind).or_insert_with(|| Arc::new(RoleSeat { mind, registry: self.registry, holders: Mutex::new(0) })))
    }
}

/// Work the role holds. The role is hosted while any of these lives; dropping the last says it unhosted.
#[must_use = "the role is hosted only while this is held"]
pub struct Held {
    seat: Arc<RoleSeat>,
}

impl RoleSeat {
    /// The need a role says while it holds work, and the need its requests carry: background work, aged to the Core
    /// like any admitted class (Codex on f1033f18: hosted at Content, no deadline, the same need on the request).
    pub const NEED: Urgency = Urgency::Content;

    /// The mind this role's turns are owned by: what a request of the role's names as its persona.
    pub fn mind(&self) -> Uuid {
        self.mind
    }

    /// The role has work: hosted from the first holder until the last lets go.
    pub fn hold(self: &Arc<Self>) -> Held {
        let mut holders = self.holders.lock();
        *holders += 1;
        if *holders == 1 {
            self.registry.say(self.mind, Hosting::Hosted { need: Self::NEED });
        }
        Held { seat: Arc::clone(self) }
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        let mut holders = self.seat.holders.lock();
        *holders -= 1;
        if *holders == 0 {
            self.seat.registry.say(self.seat.mind, Hosting::Unhosted);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::inference::resident_need::{Changed, HostEpoch};

    fn registry() -> &'static Residents {
        Box::leak(Box::default())
    }

    /// What the registry holds for `mind` now, as an engine that registers would take it.
    fn said(registry: &'static Residents, mind: Uuid) -> Option<Changed> {
        let (_registration, snapshot) = registry.register(Box::new(|| true));
        snapshot.into_iter().find(|changed| changed.persona == mind)
    }

    // what this catches: a role left hosted with nothing to do because a dropped pass never reached an "idle" call;
    // overlapping holders ending the hosting when the first lets go; and a seat that never held work said hosted.
    #[test]
    fn the_role_is_hosted_from_its_first_holder_until_its_last_lets_go() {
        let (registry, mind) = (registry(), Uuid::from_u128(21));
        let seat = Seats::on(registry).of(mind);
        assert_eq!(said(registry, mind), None, "a seat nobody holds says nothing");
        let first = seat.hold();
        let second = seat.hold();
        assert!(said(registry, mind).is_some_and(|now| now.hosting == Hosting::Hosted { need: Urgency::Content } && now.epoch == HostEpoch(1)));
        drop(first);
        assert!(said(registry, mind).is_some_and(|now| now.hosting == Hosting::Hosted { need: Urgency::Content }), "one holder left: still hosted");
        drop(second);
        assert!(said(registry, mind).is_some_and(|now| now.hosting == Hosting::Unhosted), "the last let go");
    }

    // what this catches (Codex on #6741): two passes composed apart each given a seat of their own for one role, so
    // the first to let go said the role unhosted while the other still held work.
    #[test]
    fn a_role_asked_for_twice_is_one_seat_and_stays_hosted_until_both_let_go() {
        let (registry, mind) = (registry(), Uuid::from_u128(23));
        let seats = Seats::on(registry);
        let (a, b) = (seats.of(mind), seats.of(mind));
        assert!(Arc::ptr_eq(&a, &b) && !Arc::ptr_eq(&a, &seats.of(Uuid::from_u128(24))));
        let (first, second) = (a.hold(), b.hold());
        drop(first);
        assert!(said(registry, mind).is_some_and(|now| now.hosting == Hosting::Hosted { need: RoleSeat::NEED } && now.epoch == HostEpoch(1)), "B still holds");
        drop(second);
        assert!(said(registry, mind).is_some_and(|now| now.hosting == Hosting::Unhosted));
    }

    // what this catches: a last drop racing a new hold leaving a HELD seat said unhosted (the unhost said after the
    // new host), or the new hosting folded as the old one's need change instead of a hosting of its own.
    #[test]
    fn a_hold_taken_as_the_last_one_drops_is_a_new_hosting_and_stays_hosted() {
        let (registry, mind) = (registry(), Uuid::from_u128(22));
        let seat = Seats::on(registry).of(mind);
        let racing = std::thread::scope(|scope| {
            let mut held = Some(seat.hold());
            let mut kept = Vec::new();
            for _ in 0..200 {
                let leaving = held.take();
                let dropper = scope.spawn(move || drop(leaving));
                let holder = scope.spawn(|| seat.hold());
                let Ok(next) = holder.join() else { panic!("the holder panicked") };
                let Ok(()) = dropper.join() else { panic!("the dropper panicked") };
                assert!(said(registry, mind).is_some_and(|now| now.hosting == Hosting::Hosted { need: Urgency::Content }), "held: hosted, whichever ran first");
                kept.push(said(registry, mind).map(|now| now.epoch));
                held = Some(next);
            }
            kept
        });
        assert!(racing.windows(2).all(|pair| pair[0] <= pair[1]), "a hosting's epoch never goes back");
        assert!(said(registry, mind).is_some_and(|now| now.hosting == Hosting::Unhosted), "the last holder left the scope");
    }
}
