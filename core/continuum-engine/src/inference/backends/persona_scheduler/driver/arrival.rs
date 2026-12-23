//! A mind's bind is priced before it happens (continuum-persona-llama `kv_pager/arrival.rs`). The driver says who is
//! coming and what her bind will make resident; the KV pager lets parked minds go for her and says, in its own state,
//! whether she fits and which bound minds should leave. The pager chooses; the driver carries it out and never waits:
//! a turn whose mind has no room yet is not offered to the lane until the room's state changes, and the thread
//! sleeps on its queue when every turn is such a one, woken by that change.
//!
//! One arrival at a time: the pager answers the newest, so only a bounded turn may supersede a
//! background arrival. Other peers wait for the first to be bound or withdrawn.
//! The M5, 2026-12-18 00:01Z (e2f65df937): with no such question, minds of 224k, 649k and 96k tokens were
//! bound beside one another, 58.19 GB against a 55.66 GB working set, and the device failed the step.

use continuum_flow::dataflow::{OwnerId, Reader, Snapshot};
use continuum_flow::Qos;
use continuum_persona_llama::kv_pager::{Coming, KvAct, KvRoom, Price, KV_ROOM};
use continuum_sage::component::{node, start, Component, Ctx, Key, Running, Urgency, Wiring};

use super::*;

/// What the room's change does to the engine's queue: one submission, so a thread asleep on it looks again.
pub(super) type RoomWake = Box<dyn Fn() -> bool + Send>;

/// The part that hears the room and wakes the engine's queue: a watch, so many changes before it runs are one wake.
pub(super) struct Waker {
    wake: RoomWake,
}

pub(super) struct RoomSaid;

impl From<Snapshot<KvRoom>> for RoomSaid {
    fn from(_: Snapshot<KvRoom>) -> Self {
        Self
    }
}

impl Component for Waker {
    type Input = RoomSaid;
    const NAME: &'static str = "persona-room-wake";
    const QOS: Qos = Qos::Interactive;

    fn wire(&self, wiring: &mut Wiring<'_, Self>) {
        wiring.watch::<KvRoom>(KV_ROOM, Key::ONE);
    }

    async fn handle(&mut self, _: RoomSaid, _: &mut Ctx<Self>) {
        (self.wake)(); // a queue already closed has nobody to wake
    }
}

/// When the arriving mind's turn is offered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Held {
    /// Now: her arrival was just said.
    Not,
    /// When the room says something newer than this revision (`None`: when it says anything).
    Room(Option<u64>),
}

/// The driver's side of arrivals.
pub(super) struct Arrivals {
    room: Reader<KvRoom>,
    /// The arrival said and not yet bound or withdrawn, and when its turn is offered.
    said: Option<(Coming, Held)>,
    attempts: u64,
    /// Every turn is waiting for room: the loop sleeps on its queue until the room changes (driver.rs).
    pub(super) asleep: bool,
    _waker: Running<Waker>,
}

/// The bound mind that leaves for the one coming.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Leaves {
    Beside(PersonaId),
    Active(PersonaId),
}

/// Who leaves for the one coming: the pager's hint in its order and then any mind beside it missed (a hint is as old
/// as the room that said it), preferring one between her turns, then the active mind between hers, then either
/// mid-turn. `None` only when nobody else is bound.
fn leaver<B: Iterator<Item = PersonaId>>(hint: &[PersonaId], beside: impl Fn() -> B, active: Option<PersonaId>, between_turns: impl Fn(&PersonaId) -> bool) -> Option<Leaves> {
    let of_beside = |quiet: bool| {
        let fits = |mind: &PersonaId| !quiet || between_turns(mind);
        hint.iter().copied().find(|mind| beside().any(|bound| bound == *mind) && fits(mind)).or_else(|| beside().find(|mind| fits(mind)))
    };
    of_beside(true)
        .map(Leaves::Beside)
        .or_else(|| active.filter(|active| between_turns(active)).map(Leaves::Active))
        .or_else(|| of_beside(false).map(Leaves::Beside))
        .or(active.map(Leaves::Active))
}

/// A full pool can still have idle streams. Keep an active turn on the device
/// if a neighbour has no queued work. Under byte pressure the pager's choice
/// takes precedence. With no idle neighbour the ordinary handoff still runs.
fn quiet_neighbour(active: PersonaId, mut beside: impl Iterator<Item = PersonaId>, queued: impl Fn(PersonaId) -> bool) -> Option<PersonaId> {
    if !queued(active) {
        return None;
    }
    beside.find(|&mind| !queued(mind))
}

impl Driver<'_, '_> {
    pub(super) fn quiet_for(&self, incoming: PersonaId, turns: &[Turn]) -> Option<PersonaId> {
        if self.streams <= 1 || self.is_bound(incoming) || self.bound() < self.streams {
            return None;
        }
        quiet_neighbour(self.engine.active()?, self.engine.beside(), |id| turns.iter().any(|turn| turn.id == id))
    }

    pub(super) fn retire_beside(&mut self, mind: PersonaId) -> Result<(), TurnError> {
        self.engine.settle()?;
        self.engine.unbind_beside(mind)?;
        Ok(())
    }
}

/// What the driver does with a turn whose mind is not bound.
pub(super) enum Admit {
    /// Bind her.
    Go,
    /// No room yet: her turn stays where it is.
    Waits,
}

impl Arrivals {
    pub(super) fn watching(wake: RoomWake, stages_on: &tokio::runtime::Handle) -> Self {
        let _on = stages_on.enter();
        let waker = start(Waker { wake }, node(), OwnerId(uuid::Uuid::nil()), 0);
        Self { room: node().reader::<KvRoom>(KV_ROOM, Key::ONE), said: None, attempts: 0, asleep: false, _waker: waker }
    }

    fn revision(&self) -> Option<u64> {
        self.room.latest().map(|snapshot| snapshot.revision.through)
    }

    /// Read the pending mind's oldest turn once per pick. Its need can change
    /// while the pager answers. A background arrival must never hide a bounded
    /// mind from SAGE. Only the selected turn sends a replacement Coming, and
    /// make_room still requires the matching attempt before binding.
    pub(super) fn offers(&self, mut queue: impl Iterator<Item = (PersonaId, Urgency)>) -> impl Fn(PersonaId, Urgency) -> bool + '_ {
        let background = self.said.is_some_and(|(coming, _)| {
            queue.find(|(id, _)| *id == coming.mind).is_some_and(|(_, need)| need.wait_bound().is_none())
        });
        move |mind, need| match self.said {
            Some((coming, _)) if coming.mind != mind => background && need.wait_bound().is_some(),
            Some((_, Held::Room(seen))) => self.revision() != seen,
            Some((_, Held::Not)) | None => true,
        }
    }

    /// Whether the arrival said waits on a room that has not changed: with no turn to step, the thread sleeps on its
    /// queue, which the room's change wakes.
    pub(super) fn waits(&self) -> bool {
        matches!(self.said, Some((_, Held::Room(seen))) if self.revision() == seen)
    }

    /// The arrival said for `mind` at this very price, if it stands: a price that moved in either part is a new attempt.
    fn said_at(&self, mind: PersonaId, price: Price) -> Option<Coming> {
        self.said.map(|(coming, _)| coming).filter(|coming| coming.mind == mind && coming.price == price)
    }

    fn hold(&mut self, held: Held) {
        if let Some((_, was)) = self.said.as_mut() {
            *was = held;
        }
    }
}

impl Driver<'_, '_> {
    /// Whether `turn`'s mind, not bound, is bound now. To make room one bound mind leaves per answer: the pager's
    /// first choice between her turns, then the active mind between hers, then either mid-turn (her turn resumes at
    /// her next step, like any switch), so the one coming never waits out another's whole turn.
    pub(super) fn make_room(&mut self, turn: &Turn, turns: &[Turn]) -> Result<Admit, TurnError> {
        if self.pager.is_none() || self.is_bound(turn.id) {
            return Ok(Admit::Go); // bound already: her step moves nothing
        }
        let hers = self.parked.get(&turn.id).map(|her| &her.parts().blocks);
        let price = self.engine.tier().arriving(hers, turn.prompt.len());
        let need = price.need();
        if need == 0 {
            self.withdraw(turn.id); // everything her bind reads is resident already
            return Ok(Admit::Go);
        }
        let coming = match self.arrival.said_at(turn.id, price) {
            Some(coming) => coming,
            None => {
                self.arrival.attempts += 1;
                let coming = Coming { mind: turn.id, attempt: self.arrival.attempts, price };
                let residency = hers.map(|blocks| blocks.residency().0);
                self.arrival.said = Some((coming, Held::Not));
                self.tell_pager(KvAct::Coming { coming, residency });
                coming
            }
        };
        let latest = self.arrival.room.latest();
        let revision = latest.as_ref().map(|snapshot| snapshot.revision.through);
        let answer = latest.as_ref().and_then(|snapshot| snapshot.value.answer.as_ref()).filter(|answer| answer.coming == coming);
        // every path below waits for the room to say something newer than what was just read
        self.arrival.hold(Held::Room(revision));
        let Some(answer) = answer else { return Ok(Admit::Waits) }; // the room has not answered this arrival yet
        if answer.short == 0 {
            continuum_base::probe!(class = "persona.engine.room_made", persona = %turn.id.0, need = need, attempt = coming.attempt, bound = self.bound() as u64,
                "the room holds what her bind makes resident: she is bound");
            return Ok(Admit::Go);
        }
        self.retire_previous()?; // a retirement left behind finishes first: one at a time
        let between_turns = |mind: &PersonaId| !turns.iter().any(|turn| turn.id == *mind && !matches!(turn.phase, Phase::Waiting));
        let active = self.engine.active().filter(|active| *active != turn.id);
        let leaves = leaver(&answer.leave, || self.engine.beside(), active, between_turns);
        let left = match leaves {
            Some(Leaves::Beside(mind)) => {
                self.retire_beside(mind)?;
                mind
            }
            Some(Leaves::Active(mind)) => {
                match self.engine.retire_active() {
                    Ok(_) | Err(HandoffError::CopyOut { .. }) => {} // a refused copy-out is retried by the next retirement
                    Err(refused) => return Err(refused.into()),
                }
                mind
            }
            // nobody else is bound and every parked mind that could go has gone: binding her would fail the device
            None => return Err(super::admission::NoRoom { need, short: answer.short }.into()),
        };
        continuum_base::probe!(class = "persona.engine.left_for", persona = %left.0, coming = %coming.mind.0, need = coming.price.need(), short = answer.short,
            bound = self.bound() as u64, "a bound mind left her stream so the one coming fits");
        self.retire_previous()?; // she parks: the pager hears it, lets her pages go and answers again
        Ok(Admit::Waits)
    }

    /// She is bound: her arrival is over.
    pub(super) fn arrived(&mut self, mind: PersonaId) {
        if self.arrival.said.is_some_and(|(coming, _)| coming.mind == mind) {
            self.arrival.said = None;
        }
    }

    /// Her turn ended before her bind, or her bind needs nothing: nothing is held for her arrival.
    pub(super) fn withdraw(&mut self, mind: PersonaId) {
        if let Some((coming, _)) = self.arrival.said.filter(|(coming, _)| coming.mind == mind) {
            self.arrival.said = None;
            self.tell_pager(KvAct::Withdrawn { mind, attempt: coming.attempt });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use continuum_persona_llama::kv_pager::Reached;

    #[test]
    fn two_busy_streams_stop_displacing_each_other_when_a_neighbour_is_idle() {
        let [a, b, c, d, e, f] = [1, 2, 3, 4, 5, 6].map(|i| PersonaId(uuid::Uuid::from_u128(i)));
        let beside = [b, c, d, e];
        assert_eq!(quiet_neighbour(a, beside.into_iter(), |id| [a, b, f].contains(&id)), Some(c));
        assert_eq!(quiet_neighbour(a, beside.into_iter(), |_| true), None);
        assert_eq!(quiet_neighbour(a, beside.into_iter(), |id| id == f), None);
        assert_eq!(quiet_neighbour(a, std::iter::empty(), |_| true), None);
    }

    fn arrivals(bus: &continuum_sage::component::Bus, said: Option<(Coming, Held)>) -> Arrivals {
        let waker = start(Waker { wake: Box::new(|| true) }, bus, OwnerId(uuid::Uuid::nil()), 0);
        Arrivals { room: bus.reader::<KvRoom>(KV_ROOM, Key::ONE), said, attempts: 1, asleep: false, _waker: waker }
    }

    // what this catches (Codex on 08e0e8fbf6): a stale hint that names nobody still bound read as "nobody is bound"
    // while a live mind sits beside (the arrival then bound into a known deficit); a mind mid-turn asked to leave
    // while one between her turns could; the arriving mind's wait bounded by another's whole turn
    #[test]
    fn somebody_bound_always_leaves_and_the_quiet_go_first() {
        let (hinted, missed, active, gone) = (mind(), mind(), mind(), mind());
        let quiet = |busy: &'static [usize]| move |who: &[PersonaId; 3], mind: &PersonaId| !busy.iter().any(|at| who[*at] == *mind);
        let who = [hinted, missed, active];
        let pick = |hint: &[PersonaId], beside: &[PersonaId], active: Option<PersonaId>, busy: &'static [usize]| {
            leaver(hint, || beside.iter().copied(), active, |mind| quiet(busy)(&who, mind))
        };
        assert_eq!(pick(&[hinted], &[missed, hinted], Some(active), &[]), Some(Leaves::Beside(hinted)), "the pager's choice");
        assert_eq!(pick(&[gone], &[missed], None, &[]), Some(Leaves::Beside(missed)), "a stale hint: the live mind beside leaves");
        assert_eq!(pick(&[hinted], &[hinted, missed], Some(active), &[0]), Some(Leaves::Beside(missed)), "the hinted is mid-turn: a quiet one goes");
        assert_eq!(pick(&[hinted], &[hinted], Some(active), &[0]), Some(Leaves::Active(active)), "then the active mind between her turns");
        assert_eq!(pick(&[hinted], &[hinted], Some(active), &[0, 2]), Some(Leaves::Beside(hinted)), "everyone mid-turn: the hinted still leaves");
        assert_eq!(pick(&[], &[], Some(active), &[2]), Some(Leaves::Active(active)), "one stream: the active mind yields mid-turn");
        assert_eq!(pick(&[gone], &[], None, &[]), None, "alone: nobody to leave, and the caller refuses");
    }

    fn mind() -> PersonaId {
        PersonaId(uuid::Uuid::now_v7())
    }

    // what this catches: a stale room read as an answer (her turn offered at every pick while nothing changed: the
    // engine thread spins and the lane's steps go to a turn that cannot move), a peer of equal need offered while the
    // first is unanswered (the pager answers one), or the thread asleep on a room that already changed
    #[tokio::test]
    async fn a_turn_waiting_for_room_is_offered_again_only_when_the_room_changes() {
        let bus = continuum_sage::component::Bus::new();
        let mut says = continuum_sage::component::Source::<KvRoom>::on(&bus, KV_ROOM, Key::ONE, "test-room").expect("test: the first claim");
        let (coming, other) = (mind(), mind());
        let price = Price { reach: 12, read: Some(Reached { pages: 3, resident: 4 }) };
        let arriving = Coming { mind: coming, attempt: 1, price };
        let queue = || [(coming, Urgency::Content)].into_iter();
        let waits = arrivals(&bus, Some((arriving, Held::Room(None))));
        assert!(!waits.offers(queue())(coming, Urgency::Content) && waits.waits(), "nothing said yet: her turn is held and the thread may sleep");
        assert!(!waits.offers(queue())(other, Urgency::Content), "one arrival at a time");
        // M5: a pending background bind hid Aris for 1,868 seconds.
        let offer = waits.offers([(coming, Urgency::Content), (coming, Urgency::Want)].into_iter());
        assert!(offer(other, Urgency::Want) && offer(other, Urgency::Urgent));
        assert!(!offer(coming, Urgency::Want), "her own unanswered request still waits");
        assert!(!waits.offers([(coming, Urgency::Want)].into_iter())(other, Urgency::Want));
        says.say(KvRoom::default());
        assert!(offer(other, Urgency::Want), "a ready background answer cannot hide a bounded waiter either");
        assert!(waits.offers(queue())(coming, Urgency::Content) && !waits.waits(), "the room said something: she looks again");
        let seen = arrivals(&bus, Some((arriving, Held::Room(waits.revision()))));
        assert!(!seen.offers(queue())(coming, Urgency::Content) && seen.waits(), "the same room she already read");
        let said = arrivals(&bus, Some((arriving, Held::Not)));
        assert!(said.offers(queue())(coming, Urgency::Content) && !said.waits(), "just said: she asks the room");
        // a prompt that reaches further while her pages came back needs the same 8 bytes, and is another arrival
        assert_eq!(said.said_at(coming, price), Some(arriving));
        let further = Price { reach: 16, read: Some(Reached { pages: 4, resident: 8 }) };
        assert_eq!(further.need(), price.need());
        assert_eq!((said.said_at(coming, further), said.said_at(other, price)), (None, None));
        let nobody = arrivals(&bus, None);
        assert!(nobody.offers(std::iter::empty())(other, Urgency::Content) && !nobody.waits(), "nobody coming: every turn is offered and nothing sleeps on the room");
    }
}
