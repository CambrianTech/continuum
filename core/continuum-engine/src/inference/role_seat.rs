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

use std::sync::Arc;

use continuum_sage::component::Urgency;
use parking_lot::Mutex;
use uuid::Uuid;

use crate::inference::resident_need::{Hosting, Residents};

/// One role's seat: its mind, the need it says while it holds work, and how many hold it now.
pub struct RoleSeat {
    mind: Uuid,
    need: Urgency,
    registry: &'static Residents,
    holders: Mutex<u64>,
}

/// Work the role holds. The role is hosted while any of these lives; dropping the last says it unhosted.
#[must_use = "the role is hosted only while this is held"]
pub struct Held {
    seat: Arc<RoleSeat>,
}

impl RoleSeat {
    /// The seat of the role whose mind is `mind`, saying `need` while it holds work, on this node's registry.
    pub fn on_node(mind: Uuid, need: Urgency) -> Arc<Self> {
        Self::on(Residents::node(), mind, need)
    }

    fn on(registry: &'static Residents, mind: Uuid, need: Urgency) -> Arc<Self> {
        Arc::new(Self { mind, need, registry, holders: Mutex::new(0) })
    }

    /// The mind this role's turns are owned by: what a request of the role's names as its persona.
    pub fn mind(&self) -> Uuid {
        self.mind
    }

    /// The need the role says while it holds work, and the need its requests carry.
    pub fn need(&self) -> Urgency {
        self.need
    }

    /// The role has work: hosted from the first holder until the last lets go.
    pub fn hold(self: &Arc<Self>) -> Held {
        let mut holders = self.holders.lock();
        *holders += 1;
        if *holders == 1 {
            self.registry.say(self.mind, Hosting::Hosted { need: self.need });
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
        let seat = RoleSeat::on(registry, mind, Urgency::Content);
        assert_eq!(said(registry, mind), None, "a seat nobody holds says nothing");
        let first = seat.hold();
        let second = seat.hold();
        assert!(said(registry, mind).is_some_and(|now| now.hosting == Hosting::Hosted { need: Urgency::Content } && now.epoch == HostEpoch(1)));
        drop(first);
        assert!(said(registry, mind).is_some_and(|now| now.hosting == Hosting::Hosted { need: Urgency::Content }), "one holder left: still hosted");
        drop(second);
        assert!(said(registry, mind).is_some_and(|now| now.hosting == Hosting::Unhosted), "the last let go");
    }

    // what this catches: a last drop racing a new hold leaving a HELD seat said unhosted (the unhost said after the
    // new host), or the new hosting folded as the old one's need change instead of a hosting of its own.
    #[test]
    fn a_hold_taken_as_the_last_one_drops_is_a_new_hosting_and_stays_hosted() {
        let (registry, mind) = (registry(), Uuid::from_u128(22));
        let seat = RoleSeat::on(registry, mind, Urgency::Content);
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
