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
//!
//! A bind needs a stream as well as bytes, and who leaves for the one coming is one rule for both (`leaver`): the
//! bound mind whose next step is farthest, as the lane saw her at this step. `make_room` asks it with the pager's
//! hint when she is short of bytes, `a_stream_for` when every stream is bound.

use continuum_flow::dataflow::{OwnerId, Reader, Snapshot};
use continuum_flow::Qos;
use continuum_persona_llama::kv_pager::{Coming, KvAct, KvRoom, Price, KV_ROOM};
use continuum_sage::component::{node, start, Bus, Component, Ctx, Key, Running, Sayer, Urgency, Wiring};

use super::lane::NextStep;
use super::*;
use crate::resources::{Free, ResourceKind, FREE};

/// What the room's change does to the engine's queue: one submission, so a thread asleep on it looks again.
pub(super) type RoomWake = Box<dyn Fn() -> bool + Send>;

/// The part that hears the room and wakes the engine's queue: a watch, so many changes before it runs are one wake. The
/// board of the node's memory moves for everyone, so it wakes the engine only past what a waiting walk was refused in.
pub(super) struct Waker {
    wake: RoomWake,
    free: Option<u64>,
    waits: Wait,
}

impl Waker {
    fn new(wake: RoomWake) -> Self {
        Self { wake, free: None, waits: Wait::Nobody }
    }

    fn takes(&mut self, said: RoomSaid) {
        match said {
            RoomSaid::Pager => {
                (self.wake)(); // a queue already closed has nobody to wake
                return;
            }
            RoomSaid::Free(free) => self.free = free,
            RoomSaid::Waits(waits) => self.waits = waits, // what was freed while it was being told is seen just below
        }
        // Every word of more room than that, until the engine says the walk goes on: the board can fall again before the
        // engine reads it, and a fall and the rise after it can reach this part as one, so no wake is the last one owed.
        if matches!(self.waits, Wait::Past(seen) if self.free > seen) {
            (self.wake)();
        }
    }
}

pub(super) enum RoomSaid {
    /// The pager moved minds.
    Pager,
    /// The device memory free now; none on a node that does not govern it.
    Free(Option<u64>),
    Waits(Wait),
}

/// Whether a walk waits for more of the device to be free.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Wait {
    Nobody,
    /// More than this, what was free when it was refused.
    Past(Option<u64>),
}

impl From<Snapshot<KvRoom>> for RoomSaid {
    fn from(_: Snapshot<KvRoom>) -> Self {
        Self::Pager
    }
}

impl From<Snapshot<Free>> for RoomSaid {
    fn from(said: Snapshot<Free>) -> Self {
        Self::Free(device_free(&said.value))
    }
}

fn device_free(free: &Free) -> Option<u64> {
    free.kind(ResourceKind::Vram).map(|device| device.available)
}

impl Component for Waker {
    type Input = RoomSaid;
    const NAME: &'static str = "persona-room-wake";
    const QOS: Qos = Qos::Interactive;

    fn wire(&self, wiring: &mut Wiring<'_, Self>) {
        wiring.watch::<KvRoom>(KV_ROOM, Key::ONE);
        wiring.watch::<Free>(FREE, Key::ONE);
    }

    async fn handle(&mut self, said: RoomSaid, _: &mut Ctx<Self>) {
        self.takes(said);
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
    free: Reader<Free>,
    /// The arrival said and not yet bound or withdrawn, and when its turn is offered.
    said: Option<(Coming, Held)>,
    attempts: u64,
    /// Every turn is waiting for room: the loop sleeps on its queue until the room changes (driver.rs).
    pub(super) asleep: bool,
    tells: Sayer<Waker>,
    waits: Wait,
    _waker: Running<Waker>,
}

/// The bound mind that leaves for the one coming.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Leaves {
    Beside(PersonaId),
    Active(PersonaId),
}

/// A bound mind as the choice of who leaves reads her: the lane's own picture of her at this step (`Lanes::next_step`).
#[derive(Debug, Clone, Copy, PartialEq)]
struct Holder {
    mind: PersonaId,
    next: NextStep,
    unserved: Measured<u64>,
}

/// Who leaves for the one coming, short of bytes or of a stream: the bound mind whose next step is farthest
/// ([`NextStep`]: no turn in flight, then a turn waiting to lead, then one decoding, which steps with every batch
/// while she is bound). Among minds that stand alike, one beside before the active one (she led the last step), then
/// the pager's hint in its order (a hint is as old as the room that said it, so a mind it missed still leaves), then
/// the longest unserved on the engine's own clock, a mind that has not stepped in this incarnation first. `None` only
/// when nobody else is bound.
fn leaver(hint: &[PersonaId], beside: impl Iterator<Item = Holder>, active: Option<Holder>) -> Option<Leaves> {
    let order = |holder: &Holder, active: bool| {
        let hinted = hint.iter().position(|mind| *mind == holder.mind);
        let unserved = match holder.unserved {
            Measured::Unmeasured => None, // she has not stepped in this incarnation: before any mind that has
            Measured::Value(frames) => Some(std::cmp::Reverse(frames)),
        };
        (holder.next, active, hinted.is_none(), hinted, unserved)
    };
    beside
        .map(|holder| (order(&holder, false), Leaves::Beside(holder.mind)))
        .chain(active.map(|holder| (order(&holder, true), Leaves::Active(holder.mind))))
        .min_by_key(|(order, _)| *order)
        .map(|(_, leaves)| leaves)
}

/// A one-off whose work is not over and whom the lane offers no turn is a lesson's stream between its slices: its
/// work goes on when learning next leads, so a mind with nothing in flight gives up her stream before it does.
fn unfinished(seen: NextStep, live_one_off: bool) -> NextStep {
    match seen {
        NextStep::NoTurn if live_one_off => NextStep::WhenLed,
        NextStep::NoTurn | NextStep::WhenLed | NextStep::EveryStep => seen,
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
        Self::on(node(), wake)
    }

    fn on(bus: &Bus, wake: RoomWake) -> Self {
        let waker = start(Waker::new(wake), bus, OwnerId(uuid::Uuid::nil()), 0);
        let (room, free) = (bus.reader::<KvRoom>(KV_ROOM, Key::ONE), bus.reader::<Free>(FREE, Key::ONE));
        Self { room, free, said: None, attempts: 0, asleep: false, tells: waker.teller().sayer(), waits: Wait::Nobody, _waker: waker }
    }

    /// The room as it stands: what an open walk no unit of which fits waits to see change.
    pub(super) fn room(&self) -> super::walk::Room {
        super::walk::Room { pager: self.revision(), free: self.free.latest().and_then(|said| device_free(&said.value)) }
    }

    /// Whether the engine is to be woken for more free memory, and past what: from a walk's refusal until it goes on or ends.
    pub(super) fn wakes(&mut self, waits: Wait) {
        if self.waits != waits {
            self.waits = waits;
            self.tells.say(RoomSaid::Waits(waits));
        }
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
    /// Whether `turn`'s mind, not bound, is bound now. To make room one bound mind leaves per answer: the one whose
    /// next step is farthest (`leaver`), a mind mid-turn only when every bound mind is (her turn resumes at her next
    /// step, like any switch), so the one coming never waits out another's whole turn.
    pub(super) fn make_room(&mut self, turn: &Turn) -> Result<Admit, TurnError> {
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
        // nobody else is bound and every parked mind that could go has gone: binding her would fail the device
        let Some(leaves) = self.leaves(&answer.leave) else { return Err(super::admission::NoRoom { need, short: answer.short }.into()) };
        let left = self.leave(leaves)?;
        continuum_base::probe!(class = "persona.engine.left_for", persona = %left.0, coming = %coming.mind.0, need = coming.price.need(), short = answer.short,
            bound = self.bound() as u64, "a bound mind left her stream so the one coming fits");
        self.retire_previous()?; // she parks: the pager hears it, lets her pages go and answers again
        Ok(Admit::Waits)
    }

    /// `mind`, bound, as the choice of who leaves reads her.
    fn holder(&self, mind: PersonaId) -> Holder {
        let (seen, unserved) = self.lane.next_step(mind);
        Holder { mind, next: unfinished(seen, self.live_one_offs.contains(&mind)), unserved }
    }

    /// Who leaves for a mind coming in, who is not bound: each bound mind as the lane saw her at this step.
    fn leaves(&self, hint: &[PersonaId]) -> Option<Leaves> {
        leaver(hint, self.engine.beside().map(|mind| self.holder(mind)), self.engine.active().map(|mind| self.holder(mind)))
    }

    /// She leaves: a mind beside gives up her stream once no step is on the device, and the active mind retires. Her
    /// copy-out is begun here; `retire_previous` parks her when it has landed.
    fn leave(&mut self, leaves: Leaves) -> Result<PersonaId, TurnError> {
        match leaves {
            Leaves::Beside(mind) => {
                self.engine.settle()?; // her stream is given up only with no step on the device
                self.engine.unbind_beside(mind)?;
                Ok(mind)
            }
            Leaves::Active(mind) => match self.engine.retire_active() {
                Ok(_) | Err(HandoffError::CopyOut { .. }) => Ok(mind), // a refused copy-out is retried by the next retirement
                Err(refused) => Err(refused.into()),
            },
        }
    }

    /// A stream for `coming`, who is not bound, when every one is taken: the bound mind whose next step is farthest
    /// gives hers up and parks, so the minds at work stay bound together and step as one batch (batch_step.rs). Her
    /// pages stay hers: whether they stay resident is still the pager's choice. When the mind to leave is the active
    /// one nothing is done here: the switch takes her out as `coming` comes in, as it does with one stream.
    ///
    /// The M5, 2026-12-25 02:37-02:52Z (1bce59ecd3): the switch always took the active mind out. Four idle minds kept
    /// four of the Core's five streams for the whole window while the four minds at work traded the fifth: 1,130
    /// `persona.engine.beside_full`, no step carrying two minds, each decoding at 26.1-26.7 ms a token, 38 tok/s in all.
    pub(super) fn a_stream_for(&mut self, coming: PersonaId) -> Result<(), TurnError> {
        if self.engine.active().is_none() || self.bound() < self.streams {
            return Ok(());
        }
        let Some(leaves) = self.leaves(&[]) else { return Ok(()) };
        let (left, beside) = match leaves {
            Leaves::Beside(mind) => (mind, true),
            Leaves::Active(mind) => (mind, false),
        };
        // one stream is the handoff by design, and probing each of its switches filled the probe file in minutes
        // (13,450 rows on the M5 2026-12-12, so each file rotated before a fault could be read back)
        if self.streams > 1 {
            let Holder { next, unserved, .. } = self.holder(left);
            continuum_base::probe!(class = "persona.engine.beside_full", persona = %coming.0, left = %left.0, beside = beside, next = ?next, unserved = ?unserved,
                bound = self.bound() as u64, streams = self.streams as u64, "every stream is bound: the mind whose next step is farthest leaves for the one coming");
        }
        if !beside {
            return Ok(()); // the active mind: the switch takes her out as `coming` comes in
        }
        self.leave(leaves)?;
        self.retire_previous() // she parks, and the pager hears it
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

    fn arrivals(bus: &continuum_sage::component::Bus, said: Option<(Coming, Held)>) -> Arrivals {
        Arrivals { said, attempts: 1, ..Arrivals::on(bus, Box::new(|| true)) }
    }

    // what this catches (Codex on 96c71a6633): an idle engine asleep on a lesson that would fit now, since the pager says
    // nothing when another holder of the device lets go; woken for every move of the board with nobody waiting, or for less
    // memory; and a gain missed for good (Codex on e61307429b): one that came before the engine finished telling it was
    // waiting, or one after a gain that was gone again before the engine read it, whether or not the fall was seen here.
    #[test]
    fn the_engine_is_woken_for_more_free_than_a_walk_was_refused_in_until_it_goes_on() {
        let (woke, mut wakes) = tokio::sync::mpsc::unbounded_channel();
        let mut waker = Waker::new(Box::new(move || woke.send(()).is_ok()));
        let mut said = |said| {
            waker.takes(said);
            std::iter::from_fn(|| wakes.try_recv().ok()).count()
        };
        assert_eq!([said(RoomSaid::Free(Some(80))), said(RoomSaid::Free(Some(100)))], [0, 0], "nobody waits");
        assert_eq!(said(RoomSaid::Waits(Wait::Past(Some(100)))), 0);
        assert_eq!([said(RoomSaid::Free(Some(60))), said(RoomSaid::Free(Some(100)))], [0, 0], "less, then no more than it was refused in");
        assert_eq!([101, 99, 110].map(|free| said(RoomSaid::Free(Some(free)))), [1, 0, 1], "a gain gone before it was read, and the next");
        assert_eq!([101, 120].map(|free| said(RoomSaid::Free(Some(free)))), [1, 1], "the fall between two gains never reached it");
        assert_eq!(said(RoomSaid::Waits(Wait::Past(Some(120)))), 0, "asked at 120 and refused");
        assert_eq!(said(RoomSaid::Waits(Wait::Past(Some(110)))), 1, "it was already more when the engine said it waits");
        assert_eq!([said(RoomSaid::Waits(Wait::Nobody)), said(RoomSaid::Free(Some(500)))], [0, 0], "it goes on, or was cancelled");
        assert_eq!(said(RoomSaid::Pager), 1);
    }

    // what this catches (Codex on 08e0e8fbf6): a stale hint that names nobody still bound read as "nobody is bound"
    // while a live mind sits beside (the arrival then bound into a known deficit); a mind mid-turn asked to leave
    // while one between her turns could; the arriving mind's wait bounded by another's whole turn. And the M5,
    // 2026-12-25 02:37-02:52Z (1bce59ecd3): with every stream bound the active mind was always the one taken out, so
    // four idle minds kept four of five streams while the four at work traded the fifth (1,130
    // `persona.engine.beside_full`, no step carrying two minds, 38 tok/s in all).
    #[test]
    fn the_mind_whose_next_step_is_farthest_leaves() {
        let (hinted, missed, active, gone) = (mind(), mind(), mind(), mind());
        let since = |mind, frames| Holder { mind, next: NextStep::NoTurn, unserved: Measured::Value(frames) };
        let idle = |mind| since(mind, 4);
        let decoding = |mind| Holder { mind, next: NextStep::EveryStep, unserved: Measured::Value(0) };
        let to_lead = |mind| Holder { mind, next: NextStep::WhenLed, unserved: Measured::Value(9_000) };
        let pick = |hint: &[PersonaId], beside: &[Holder], active: Option<Holder>| leaver(hint, beside.iter().copied(), active);
        assert_eq!(pick(&[hinted], &[idle(missed), idle(hinted)], Some(idle(active))), Some(Leaves::Beside(hinted)), "the pager's choice");
        assert_eq!(pick(&[gone], &[idle(missed)], None), Some(Leaves::Beside(missed)), "a stale hint: the live mind beside leaves");
        assert_eq!(pick(&[hinted], &[decoding(hinted), idle(missed)], Some(idle(active))), Some(Leaves::Beside(missed)), "the hinted is mid-turn: a quiet one goes");
        assert_eq!(pick(&[hinted], &[decoding(hinted)], Some(idle(active))), Some(Leaves::Active(active)), "then the active mind between her turns");
        assert_eq!(pick(&[hinted], &[decoding(hinted)], Some(decoding(active))), Some(Leaves::Beside(hinted)), "everyone mid-turn: the hinted still leaves");
        assert_eq!(pick(&[], &[], Some(decoding(active))), Some(Leaves::Active(active)), "one stream: the active mind yields mid-turn");
        assert_eq!(pick(&[gone], &[], None), None, "alone: nobody to leave, and the caller refuses");
        // a stream, not bytes, so no hint: the minds at work stay bound together and the mind idle longest goes
        let (long_idle, lately, waiting, never) = (mind(), mind(), mind(), mind());
        assert_eq!(
            pick(&[], &[decoding(missed), since(lately, 40), since(long_idle, 9_000)], Some(decoding(active))),
            Some(Leaves::Beside(long_idle)),
            "the mind idle longest gives up her stream; the active mind keeps hers and the one coming steps beside her"
        );
        let unstepped = Holder { mind: never, next: NextStep::NoTurn, unserved: Measured::Unmeasured };
        assert_eq!(pick(&[], &[since(long_idle, 9_000), unstepped], Some(decoding(active))), Some(Leaves::Beside(never)), "a mind that never stepped here before one that did");
        assert_eq!(pick(&[], &[decoding(missed), to_lead(waiting)], Some(decoding(active))), Some(Leaves::Beside(waiting)), "a turn waiting to lead holds a stream no step uses: she goes before a mind decoding");
        assert_eq!(pick(&[], &[to_lead(waiting), since(lately, 40)], Some(decoding(active))), Some(Leaves::Beside(lately)), "and after any mind with no turn, however lately she was served");
        assert_eq!(pick(&[], &[decoding(missed)], Some(to_lead(active))), Some(Leaves::Active(active)), "the active mind mid-prefill before a mind decoding beside her");
        assert_eq!(pick(&[], &[decoding(missed)], Some(decoding(active))), Some(Leaves::Beside(missed)), "every bound mind decoding: one beside goes, never nobody");
        // a lesson's stream between its slices: the lane offers it no turn, and an idle mind still goes before it
        assert_eq!((unfinished(NextStep::NoTurn, true), unfinished(NextStep::NoTurn, false)), (NextStep::WhenLed, NextStep::NoTurn));
        assert_eq!(unfinished(NextStep::EveryStep, true), NextStep::EveryStep, "a one-off mid-turn stands as the lane saw her");
        let lesson = Holder { mind: never, next: unfinished(NextStep::NoTurn, true), unserved: Measured::Unmeasured };
        assert_eq!(pick(&[], &[lesson, since(lately, 40)], Some(decoding(active))), Some(Leaves::Beside(lately)), "an idle mind before a lesson in progress");
        assert_eq!(pick(&[], &[lesson, to_lead(waiting)], Some(decoding(active))), Some(Leaves::Beside(never)), "and the lesson before a mind whose turn waits");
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
