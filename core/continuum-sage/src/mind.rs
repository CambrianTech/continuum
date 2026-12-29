//! A part of a mind (MIND-PARTS.md §3-4): the parent every one of her parts inherits, between SAGE's
//! [`Component`] and the part itself. A part declares only what differs: which family it is and what it says,
//! each topic at its [`Reach`]. Her owner, [`Mind`], gives every part the rest once: her bus and identity (each
//! frame is stamped with her owner id and epoch by the engine), rest and wake with her, her need folded from her
//! parts', and one reach per topic across all of her parts, checked when a part starts.

use std::collections::HashMap;
use std::sync::{Arc, OnceLock, Weak};

use parking_lot::RwLock;

use continuum_flow::dataflow::{OwnerId, TopicName};

use crate::component::{Bus, Component, Need, Owner, Profiler, Teller, Telemetry};

/// Which kind of part it is (MIND-PARTS.md §3). The family says what a part hears and says in general; the part
/// declares the rest.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Family {
    /// Hears the world outside her, says perceptions.
    Sense,
    /// Hears perceptions or her own events, says change facts.
    Detector,
    /// Hears perceptions and facts, says weights.
    Appraiser,
    /// Owns a durable slice of her and says its state.
    Keeper,
    /// Asks the Core or the world to do something, says outcomes.
    Actor,
    /// Changes her from what she lived.
    Learner,
    /// Decides her next step from the others' state.
    Settle,
}

/// How far a topic a part says may reach (MIND-PARTS.md §6). Public is the default for what she does; only her
/// private thoughts are kept in. Peers on the grid (`Grid`, by airc trust) arrive with the export (step 4).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reach {
    /// Her own parts only, never routed off her bus.
    Her,
    /// Anyone this node's trust admits: her tools, the lane, the health line, the desktop.
    Public,
    /// The members of the room a frame is keyed by, checked against live membership.
    Room,
}

/// One topic a part says, at its reach.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Says {
    pub topic: TopicName,
    pub reach: Reach,
}

impl Says {
    pub const fn her(topic: TopicName) -> Self {
        Self { topic, reach: Reach::Her }
    }

    pub const fn public(topic: TopicName) -> Self {
        Self { topic, reach: Reach::Public }
    }

    pub const fn room(topic: TopicName) -> Self {
        Self { topic, reach: Reach::Room }
    }
}

/// A part of a mind: a [`Component`] that names its family and every topic it says.
pub trait MindPart: Component {
    const FAMILY: Family;
    /// Every topic it publishes on her bus, each at its reach.
    const SAYS: &'static [Says];
}

/// A part refused at its start: one of its topics is already said by another of her parts at another reach, so
/// how far a frame of it may go would depend on which part said it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReachConflict {
    pub topic: TopicName,
    pub part: &'static str,
    pub reach: Reach,
    pub said_by: &'static str,
    pub said_at: Reach,
}

/// One part she runs, as her owner knows it.
#[derive(Debug, Clone, Copy)]
pub struct Part {
    pub name: &'static str,
    pub family: Family,
    pub says: &'static [Says],
}

/// The owner of one mind's parts, on her own bus. Dropping it stops them all, newest first, and her bus stops being
/// found by her id.
pub struct Mind {
    owner: Owner,
    id: OwnerId,
    parts: Vec<Part>,
}

/// A second owner refused for a mind that already runs one: one mind, one bus, one owner.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AlreadyRunning(pub OwnerId);

/// Every running mind's bus by her id, for exactly as long as her owner lives (added by `Mind::new`, removed when it
/// drops): what a part of her outside this crate (her deliberation in cognition) uses to say on her bus.
fn running() -> &'static RwLock<HashMap<OwnerId, Weak<Bus>>> {
    static RUNNING: OnceLock<RwLock<HashMap<OwnerId, Weak<Bus>>>> = OnceLock::new();
    RUNNING.get_or_init(RwLock::default)
}

/// Her bus while her owner runs; `None` when she is not running here.
pub fn bus_of(id: OwnerId) -> Option<Arc<Bus>> {
    running().read().get(&id).and_then(Weak::upgrade)
}

impl Mind {
    /// Her owner on `bus`, as `id` in `epoch` (a restart is a new epoch). Refused while another owner of her runs.
    pub fn new(bus: Arc<Bus>, id: OwnerId, epoch: u64) -> Result<Self, AlreadyRunning> {
        let mut running = running().write();
        if running.get(&id).and_then(Weak::upgrade).is_some() {
            return Err(AlreadyRunning(id));
        }
        running.insert(id, Arc::downgrade(&bus));
        Ok(Self { owner: Owner::with_bus(bus, id, epoch), id, parts: Vec::new() })
    }

    /// Start `part` as one of hers; refused, with nothing started, when it says a topic another of her parts
    /// says at another reach.
    pub fn start<P: MindPart>(&mut self, part: P) -> Result<Teller<P>, ReachConflict> {
        for says in P::SAYS {
            let earlier = self.parts.iter().find_map(|running| running.says.iter().find(|said| said.topic == says.topic).map(|said| (running.name, said.reach)));
            if let Some((said_by, said_at)) = earlier.filter(|&(_, said_at)| said_at != says.reach) {
                return Err(ReachConflict { topic: says.topic, part: P::NAME, reach: says.reach, said_by, said_at });
            }
        }
        self.parts.push(Part { name: P::NAME, family: P::FAMILY, says: P::SAYS });
        Ok(self.owner.start(part))
    }

    /// The parts she runs, oldest first: what an exporter reads to know each topic's reach.
    pub fn parts(&self) -> &[Part] {
        &self.parts
    }

    /// Her bus: where her parts hear and say.
    pub fn bus(&self) -> &Bus {
        self.owner.bus()
    }

    /// Her need: the loudest of her parts', read now without waiting on any.
    pub fn need(&self) -> Need {
        self.owner.need()
    }

    /// Where her time goes: every part's measured waits and handle times, slowest-waiting first.
    pub fn profile(&self) -> Vec<(&'static str, Telemetry)> {
        self.owner.profile()
    }

    /// Her parts' numbers as a handle that holds no lifetime.
    pub fn profiler(&self) -> Profiler {
        self.owner.profiler()
    }

    /// Rest her: every part gives back what it holds and wakes on its next input. True when every part took it.
    pub async fn rest(&self) -> bool {
        self.owner.rest().await
    }
}

impl Drop for Mind {
    fn drop(&mut self) {
        running().write().remove(&self.id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::component::{Ctx, Wiring};
    use continuum_flow::Qos;

    const SEEN: TopicName = TopicName("mind/test/seen");

    struct Sees;
    impl Component for Sees {
        type Input = ();
        const NAME: &'static str = "sees";
        const QOS: Qos = Qos::Work;
        fn wire(&self, _: &mut Wiring<'_, Self>) {}
        async fn handle(&mut self, _: (), _: &mut Ctx<Self>) {}
    }
    impl MindPart for Sees {
        const FAMILY: Family = Family::Sense;
        const SAYS: &'static [Says] = &[Says::her(SEEN)];
    }

    struct AlsoSees;
    impl Component for AlsoSees {
        type Input = ();
        const NAME: &'static str = "also-sees";
        const QOS: Qos = Qos::Work;
        fn wire(&self, _: &mut Wiring<'_, Self>) {}
        async fn handle(&mut self, _: (), _: &mut Ctx<Self>) {}
    }
    impl MindPart for AlsoSees {
        const FAMILY: Family = Family::Detector;
        const SAYS: &'static [Says] = &[Says::public(SEEN)];
    }

    // what this catches: a topic two of her parts say at different reaches, so whether a frame of it leaves her
    // would depend on which part said it (MIND-PARTS.md §6: privacy by construction). The second is refused with
    // nothing started; the parts she runs are only the first.
    #[tokio::test]
    async fn a_topic_has_one_reach_across_her_parts() {
        let mut mind = Mind::new(Arc::new(Bus::new()), OwnerId(uuid::Uuid::from_u128(7)), 1).expect("test: the first owner of this mind");
        assert!(mind.start(Sees).is_ok(), "the first part to say a topic sets its reach");
        let refused = mind.start(AlsoSees).err();
        assert_eq!(refused, Some(ReachConflict { topic: SEEN, part: "also-sees", reach: Reach::Public, said_by: "sees", said_at: Reach::Her }));
        assert_eq!(mind.parts().iter().map(|part| (part.name, part.family)).collect::<Vec<_>>(), vec![("sees", Family::Sense)]);
    }

    // what this catches: a part outside sage (her deliberation) finding a dead mind's bus, or two owners of one mind
    // each with its own bus. Her bus is found by her id exactly while her owner runs; a second owner is refused; once
    // the owner drops she is not found, and a new owner of her is accepted.
    #[tokio::test]
    async fn her_bus_is_found_by_her_id_exactly_while_her_owner_runs() {
        let id = OwnerId(uuid::Uuid::from_u128(8));
        let mind = Mind::new(Arc::new(Bus::new()), id, 1).expect("test: the first owner");
        assert!(bus_of(id).is_some(), "found while she runs");
        assert_eq!(Mind::new(Arc::new(Bus::new()), id, 2).err(), Some(AlreadyRunning(id)), "one owner per mind");
        drop(mind);
        assert!(bus_of(id).is_none(), "not found once her owner dropped");
        assert!(Mind::new(Arc::new(Bus::new()), id, 2).is_ok(), "a new owner of her once the old is gone");
    }
}
