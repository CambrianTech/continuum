//! The engine's contract: one decode in flight, submitted only for the bound mind; staging and
//! retirement as fenced transfers through its tier; no handoff while a decode is on the device; and
//! custody never lost to a refusal.

use super::*;
use crate::persona::{Epoch, MindId, PersonaParts, PersonaUnit};
use crate::pipeline::BesideRefusal;
use crate::residency::{Fence, FenceTag, Tier};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

type Unit = PersonaUnit<(), Vec<u32>, (), (), ()>;

fn id(n: u128) -> PersonaId {
    PersonaId(uuid::Uuid::from_u128(n))
}

fn mind(n: u128) -> Unit {
    PersonaUnit::new(id(n), Epoch(1), PersonaParts { blocks: (), tokens: Vec::new(), genome: (), learning: (), decode: () })
}

/// A transfer or a decode the test lands by hand.
struct Pending {
    tag: FenceTag,
    landed: Rc<Cell<bool>>,
}
impl Fence for Pending {
    fn tag(&self) -> FenceTag {
        self.tag
    }
    fn complete(&self) -> bool {
        self.landed.get()
    }

    fn by(&self) -> crate::residency::By {
        crate::residency::By::Copy // a fixture's transfer holds no storage to point at
    }

    fn traffic(&self) -> crate::residency::Traffic {
        crate::residency::Traffic::default() // a fixture copies no rows
    }

    fn landed(&self) -> crate::residency::Landed {
        [None; crate::residency::LANDED_PER_MOVE] // nor times any
    }
}
impl Completion for Pending {
    fn complete(&self) -> bool {
        self.landed.get()
    }
}

type Log = Rc<RefCell<Vec<(FenceTag, Rc<Cell<bool>>)>>>;

/// A tier that records every transfer and decode it began, lands none until told, and refuses moves
/// on request. A decode is logged with the persona and epoch it was asked to run for.
#[derive(Default)]
struct Recording {
    moves: Log,
    /// The minds each batch step was asked to run for, in order.
    batched: Rc<RefCell<Vec<Vec<MindId>>>>,
    decodes: Log,
    refuse: Rc<Cell<Option<Direction>>>,
    /// Copy-ins land as they begin (the unified tier's pointer bind) while set.
    land_at_once: Rc<Cell<bool>>,
    /// How long the tier's own submit runs before it returns (a backend that builds and encodes the step's graph in
    /// the call).
    submit_takes: Cell<std::time::Duration>,
}
impl Tier for Recording {
    type Fence = Pending;
    type Blocks = ();
    fn name(&self) -> &'static str {
        "recording"
    }
    fn blocks_for(&mut self, _mind: MindId) -> Result<(), TierRefusal> {
        Ok(())
    }
    fn begin(&mut self, mind: MindId, (): &mut (), direction: Direction) -> Result<Pending, TierRefusal> {
        if self.refuse.get() == Some(direction) {
            return Err(TierRefusal { tier: "recording", mind, reason: "refused by the test", native: Native::NotAsked });
        }
        let tag = FenceTag { mind, direction };
        let landed = Rc::new(Cell::new(direction == Direction::In && self.land_at_once.get()));
        self.moves.borrow_mut().push((tag, Rc::clone(&landed)));
        Ok(Pending { tag, landed })
    }
}
impl Execute for Recording {
    type Work = ();
    type Done = Pending;
    fn submit(&mut self, mind: MindId, (): ()) -> Result<Pending, TierRefusal> {
        std::thread::sleep(self.submit_takes.get());
        let tag = FenceTag { mind, direction: Direction::In };
        let landed = Rc::new(Cell::new(false));
        self.decodes.borrow_mut().push((tag, Rc::clone(&landed)));
        Ok(Pending { tag, landed })
    }
    fn submit_batch(&mut self, steps: &[(MindId, &())]) -> Result<Pending, TierRefusal> {
        let Some(&(first, _)) = steps.first() else { return Ok(Pending { tag: FenceTag { mind: MindId { persona: PersonaId(uuid::Uuid::nil()), epoch: Epoch(0) }, direction: Direction::In }, landed: Rc::new(Cell::new(true)) }) };
        self.batched.borrow_mut().push(steps.iter().map(|(mind, _)| *mind).collect());
        self.submit(first, ())
    }
    fn settle(&mut self) -> Result<(), TierRefusal> {
        for (_, landed) in self.decodes.borrow().iter() {
            landed.set(true);
        }
        Ok(())
    }
    fn recover(&mut self) -> crate::residency::Recovered {
        crate::residency::Recovered::Computes
    }
    type Checkpoint = Option<u32>;
    fn checkpoint(&mut self, _mind: MindId, into: &mut Option<u32>) -> Result<u32, TierRefusal> {
        let at = self.decodes.borrow().len() as u32; // a test log never holds 4 billion steps
        *into = Some(at);
        Ok(at)
    }
    type KeptTake = ();
    fn checkpoint_into(&mut self, mind: MindId, into: &mut Option<u32>, _blocks: &mut ()) -> Result<(u32, ()), TierRefusal> {
        // the recording log holds no rows of its own: a take never writes any
        Ok((self.checkpoint(mind, into)?, ()))
    }
    fn rewind(&mut self, mind: MindId, from: &Option<u32>) -> Result<(), TierRefusal> {
        from.map(|_| ()).ok_or(TierRefusal { tier: "recording", mind, reason: "nothing taken", native: Native::NotAsked })
    }
    fn rewind_from(&mut self, mind: MindId, from: &mut Option<u32>, _src: &[u8]) -> Result<(), TierRefusal> {
        // the log's checkpoint has no rows of its own to read back
        self.rewind(mind, from)
    }
    fn share(&mut self, _donor: MindId, her: MindId, head: &Option<u32>) -> Result<u32, TierRefusal> {
        head.ok_or(TierRefusal { tier: "recording", mind: her, reason: "nothing taken", native: Native::NotAsked })
    }
    fn share_from(&mut self, donor: MindId, her: MindId, head: &mut Option<u32>, _src: &[u8]) -> Result<u32, TierRefusal> {
        // the log's checkpoint has no rows of its own to read
        self.share(donor, her, head)
    }
    fn clear(&mut self, _mind: MindId) -> Result<(), TierRefusal> {
        Ok(())
    }
    fn holds(&self, _mind: MindId) -> Result<u32, TierRefusal> {
        Ok(self.decodes.borrow().len() as u32) // a test log never holds 4 billion steps
    }
}

/// Land the most recent entry of `log`.
fn land_last(log: &Log) {
    if let Some((_, landed)) = log.borrow().last() {
        landed.set(true);
    }
}

struct Harness {
    engine: PersonaEngine<Unit, Recording>,
    batched: Rc<RefCell<Vec<Vec<MindId>>>>,
    /// Copy-ins land as they begin (the unified tier's pointer bind) while set.
    land_at_once: Rc<Cell<bool>>,
    moves: Log,
    decodes: Log,
    refuse: Rc<Cell<Option<Direction>>>,
}

fn engine() -> Harness {
    let tier = Recording::default();
    let (moves, decodes, refuse, batched, land_at_once) = (Rc::clone(&tier.moves), Rc::clone(&tier.decodes), Rc::clone(&tier.refuse), Rc::clone(&tier.batched), Rc::clone(&tier.land_at_once));
    Harness { engine: PersonaEngine::new(tier), batched, land_at_once, moves, decodes, refuse }
}

/// Mind 1 active (her copy-in landed, handed off), nothing in flight.
fn with_one_active() -> Harness {
    let mut h = engine();
    assert!(h.engine.stage(mind(1)).is_ok());
    land_last(&h.moves);
    assert_eq!(h.engine.handoff(), Ok(None));
    h
}

// what this catches: a move of a mind's blocks with no receipt (MIND-PARTS §7, `engine/swap`: the M5 and the 5090
// both copied rows on 2026-11-29 and only a replay could tell). A switch from mind 1 to mind 2 leaves one receipt
// per move, oldest first, each naming whose blocks went which way and how; taking them leaves none.
#[test]
fn every_move_of_a_minds_blocks_leaves_one_receipt() {
    let mut h = with_one_active();
    assert!(h.engine.take_swaps().map(|s| (s.tag.mind.persona, s.tag.direction)).eq([(id(1), Direction::In)]), "her copy-in");
    assert!(h.engine.stage(mind(2)).is_ok());
    land_last(&h.moves);
    assert_eq!(h.engine.handoff(), Ok(Some(id(1))));
    assert!(h.engine.take_swaps().map(|s| (s.tag.mind.persona, s.tag.direction, s.by)).eq([(id(2), Direction::In, crate::residency::By::Copy), (id(1), Direction::Out, crate::residency::By::Copy)]), "the next mind in, then the one she replaced out");
    assert_eq!(h.engine.take_swaps().count(), 0, "taken once");
}

// what this catches: a decode run for a mind that is not the bound one (the caller naming a sequence,
// Codex on #6139), or two decodes in flight (the M5's --parallel 5, 2026-11-18). The tier is asked
// only for the active mind, and a second step waits for the first to land.
#[test]
fn a_step_runs_only_for_the_active_mind_and_one_at_a_time() {
    assert_eq!(engine().engine.submit(()), Err(DecodeError::NoneActive), "nobody active, nothing decodes");
    let mut h = with_one_active();
    assert!(h.engine.stage(mind(2)).is_ok());

    assert_eq!(h.engine.submit(()), Ok(()));
    let asked = h.decodes.borrow().last().map(|(tag, _)| tag.mind.persona);
    assert_eq!(asked, Some(id(1)), "the tier decodes the active mind, never the staged one");
    assert_eq!(h.engine.submit(()), Err(DecodeError::InFlight { active: id(1) }), "one decode in flight");
    land_last(&h.decodes);
    assert_eq!(h.engine.submit(()), Ok(()), "the next step once the first landed");
    assert_eq!(h.decodes.borrow().len(), 2);
}

// what this catches: a switch cutting off a decode still on the device (Codex on #6139). With her step
// submitted and not landed, the next mind's copy-in still begins and lands, but the handoff is refused
// and changes nothing; once her step lands, the handoff binds next.
#[test]
fn a_handoff_waits_for_the_active_decode_while_the_next_mind_streams_in() {
    let mut h = with_one_active();
    assert_eq!(h.engine.submit(()), Ok(()));
    assert!(h.engine.stage(mind(2)).is_ok(), "staging progresses while she decodes");
    land_last(&h.moves);

    assert_eq!(h.engine.handoff(), Err(HandoffError::DecodeInFlight { active: id(1) }));
    assert_eq!(h.engine.active(), Some(id(1)), "she is still bound");
    assert_eq!(h.engine.staged(), Some(id(2)), "next is still staged");
    assert_eq!(h.moves.borrow().len(), 2, "no copy-out began for her");

    assert_eq!(h.engine.settle(), Ok(()), "the tier attests the device finished");
    assert!(h.engine.decode_landed());
    assert_eq!(h.engine.handoff(), Ok(Some(id(1))));
    assert_eq!(h.engine.active(), Some(id(2)));
    assert!(h.engine.decode_landed(), "the new mind starts with nothing in flight");
}

// what this catches: the swap as suspend-then-resume (MODULE-ARCHITECTURE 9.4). The previous mind's
// copy-out begins only after the next is bound, and she is given back only once it lands.
#[test]
fn the_previous_mind_retires_after_the_bind_and_is_released_once_her_copy_out_lands() {
    let mut h = with_one_active();
    assert!(h.engine.stage(mind(2)).is_ok());
    assert_eq!(h.moves.borrow().len(), 2, "two copy-ins, no copy-out yet");

    land_last(&h.moves);
    assert_eq!(h.engine.handoff(), Ok(Some(id(1))));
    assert_eq!(h.engine.active(), Some(id(2)));
    let last = h.moves.borrow().last().map(|(tag, _)| *tag);
    assert_eq!(last, Some(FenceTag { mind: MindId { persona: id(1), epoch: Epoch(1) }, direction: Direction::Out }), "her copy-out began after the bind");

    assert!(matches!(h.engine.release_retired(), Err(RetireRefusal::NotLanded { .. })));
    land_last(&h.moves);
    assert_eq!(h.engine.release_retired().map(|unit| unit.id()), Ok(id(1)));
    assert_eq!(h.engine.retiring(), None);
}

// what this catches: a bind exposed before her bytes landed (fence before ready).
#[test]
fn a_handoff_before_the_copy_in_lands_changes_nothing() {
    let mut h = engine();
    assert!(h.engine.stage(mind(1)).is_ok());
    assert_eq!(h.engine.handoff(), Err(HandoffError::Pipeline(HandoffRefusal::NotReady { staged: id(1) })));
    assert_eq!(h.engine.active(), None);
    assert_eq!(h.engine.staged(), Some(id(1)));
}

// what this catches: a refusal that drops a mind. A refused stage starts no transfer and hands her back.
#[test]
fn a_refused_stage_starts_no_transfer_and_returns_her() {
    let mut h = engine();
    assert!(h.engine.stage(mind(1)).is_ok());
    let refused = h.engine.stage(mind(2)).err();
    assert!(matches!(refused.as_ref().map(|r| &r.reason), Some(StageError::Pipeline(StageRefusal::NextOccupied { .. }))));
    assert_eq!(refused.map(|r| r.returned.id()), Some(id(2)), "she came back");
    assert_eq!(h.moves.borrow().len(), 1, "no copy-in began for the refused stage");

    let mut fresh = engine();
    fresh.refuse.set(Some(Direction::In));
    let refused = fresh.engine.stage(mind(3)).err();
    assert!(matches!(refused.as_ref().map(|r| &r.reason), Some(StageError::Tier(_))));
    assert_eq!(refused.map(|r| r.returned.id()), Some(id(3)));
    assert_eq!(fresh.engine.staged(), None);
    assert!(fresh.moves.borrow().is_empty());
}

// what this catches: a refused copy-out losing the retiring mind. She stays retiring in the engine's
// custody, the next stays active, and the copy-out begins on retry.
#[test]
fn a_refused_copy_out_keeps_her_retiring_until_it_begins() {
    let mut h = with_one_active();
    assert!(h.engine.stage(mind(2)).is_ok());
    land_last(&h.moves);

    h.refuse.set(Some(Direction::Out));
    assert!(matches!(h.engine.handoff(), Err(HandoffError::CopyOut { previous, .. }) if previous == id(1)));
    assert_eq!(h.engine.active(), Some(id(2)), "the bind happened");
    assert_eq!(h.engine.retiring(), Some(id(1)), "she is still held, awaiting her copy-out");
    assert!(matches!(h.engine.release_retired(), Err(RetireRefusal::NotBegun { .. })));

    h.refuse.set(None);
    assert_eq!(h.engine.retry_retire(), Ok(()));
    land_last(&h.moves);
    assert_eq!(h.engine.release_retired().map(|unit| unit.id()), Ok(id(1)));
}

// what this catches (Codex on #6140 at 17c208cf5): a refused copy-out skipped by the next switch, or
// the retiring mind handed out twice. finish_retirement keeps her retiring while her copy-out is
// refused or still moving, gives her back exactly once, and an A/B/A switch then holds one of each.
#[test]
fn a_refused_copy_out_is_finished_before_the_next_switch_and_given_back_once() {
    let mut h = with_one_active();
    assert!(h.engine.stage(mind(2)).is_ok());
    land_last(&h.moves);
    h.refuse.set(Some(Direction::Out));
    assert!(matches!(h.engine.handoff(), Err(HandoffError::CopyOut { .. })));

    assert!(matches!(h.engine.finish_retirement(), Err(RetireError::CopyOut(_))), "still refused");
    assert_eq!(h.engine.retiring(), Some(id(1)), "she stays in custody");
    assert!(h.engine.units().map(|mind| mind.id()).eq([id(2), id(1)]), "both active and retiring minds remain in custody");
    h.refuse.set(None);
    assert!(matches!(h.engine.finish_retirement(), Err(RetireError::Release(RetireRefusal::NotLanded { .. }))), "begun, not landed");
    land_last(&h.moves);
    assert_eq!(h.engine.finish_retirement().map(|unit| unit.map(|unit| unit.id())), Ok(Some(id(1))));
    assert_eq!(h.engine.finish_retirement().map(|unit| unit.is_none()), Ok(true), "given back once");

    assert!(h.engine.stage(mind(1)).is_ok(), "A comes back after B");
    land_last(&h.moves);
    assert_eq!(h.engine.handoff(), Ok(Some(id(2))));
    land_last(&h.moves);
    assert_eq!(h.engine.finish_retirement().map(|unit| unit.map(|unit| unit.id())), Ok(Some(id(2))));
    assert_eq!((h.engine.active(), h.engine.staged(), h.engine.retiring()), (Some(id(1)), None, None));
}

// what this catches (CONTINUUM-ENGINE 4.16, restore is the norm): a stop that cannot take the last
// mind out of the stream without staging another, so her suspend would move her blocks behind the
// pipeline's back. With nobody to follow, the active mind retires through the same copy-out a
// handoff begins, and is given back once it lands; nobody is active after.
#[test]
fn the_active_mind_retires_with_nobody_to_follow_through_the_same_copy_out() {
    let mut h = with_one_active();
    assert_eq!(h.engine.retire_active(), Ok(Some(id(1))));
    assert_eq!(h.engine.active(), None);
    let last = h.moves.borrow().last().map(|(tag, _)| *tag);
    assert_eq!(last, Some(FenceTag { mind: MindId { persona: id(1), epoch: Epoch(1) }, direction: Direction::Out }), "her copy-out began");
    assert!(matches!(h.engine.release_retired(), Err(RetireRefusal::NotLanded { .. })));
    land_last(&h.moves);
    assert_eq!(h.engine.release_retired().map(|unit| unit.id()), Ok(id(1)));
    assert_eq!(h.engine.retire_active(), Ok(None), "nobody active: nothing retires");
}

fn whole(n: u128) -> MindId {
    MindId { persona: id(n), epoch: Epoch(1) }
}

/// Bind mind `n` beside the active one, her copy-in landing as it begins (as the unified tier's pointer bind does).
fn bind_beside_now(h: &mut Harness, n: u128) {
    h.land_at_once.set(true);
    let bound = h.engine.bind_beside(mind(n));
    h.land_at_once.set(false);
    assert!(bound.is_ok(), "test: mind {n} binds beside");
}

// what this catches (THE-LANE-ON-SAGE open question 1): a batch that decodes a mind not bound here, or a second
// step behind one still on the device. The active mind and the one beside her decode in one step; another step,
// batched or not, waits for it to land; a mind that is not bound is refused by name and nothing is submitted.
#[test]
fn a_batch_decodes_the_bound_minds_in_one_step_and_one_step_at_a_time() {
    let mut h = with_one_active();
    let Err(refused) = h.engine.bind_beside(mind(2)) else { panic!("test: a copy-in not yet landed is refused") };
    assert!(matches!(refused.reason, StageError::Beside(BesideRefusal::NotLanded { .. })), "she binds only once her copy-in landed");
    bind_beside_now(&mut h, 2);
    assert_eq!(h.engine.beside().collect::<Vec<_>>(), [id(2)]);

    assert_eq!(h.engine.submit_batch(&[(id(1), &()), (id(2), &())]), Ok(()));
    assert_eq!(h.batched.borrow().last().cloned(), Some(vec![whole(1), whole(2)]), "one step for both");
    assert_eq!(h.engine.submit_batch(&[(id(1), &()), (id(2), &())]), Err(DecodeError::InFlight { active: id(1) }), "one step in flight");
    assert_eq!(h.engine.submit(()), Err(DecodeError::InFlight { active: id(1) }), "a single step waits behind the batch too");
    land_last(&h.decodes);
    assert_eq!(h.engine.submit_batch(&[(id(1), &()), (id(3), &())]), Err(DecodeError::NotBound { persona: id(3) }), "a mind not bound is named");
    assert_eq!(h.batched.borrow().len(), 1, "and nothing was submitted for it");
}

// what this catches: a mind beside dropped or copied out by a second path. She leaves through the one copy-out a
// retired mind takes, waits for the step on the device first, and is given back once her copy-out lands.
#[test]
fn a_mind_beside_leaves_through_the_one_copy_out_and_is_given_back() {
    let mut h = with_one_active();
    bind_beside_now(&mut h, 2);
    assert_eq!(h.engine.submit_batch(&[(id(1), &()), (id(2), &())]), Ok(()));
    assert!(matches!(h.engine.unbind_beside(id(2)), Err(BatchError::DecodeInFlight { .. })), "nothing moves while the step is on the device");
    land_last(&h.decodes);
    assert_eq!(h.engine.unbind_beside(id(2)), Ok(()));
    assert_eq!(h.engine.retiring(), Some(id(2)));
    assert_eq!(h.engine.beside().count(), 0);
    let last = h.moves.borrow().last().map(|(tag, _)| *tag);
    assert_eq!(last, Some(FenceTag { mind: whole(2), direction: Direction::Out }), "her copy-out began");
    land_last(&h.moves);
    assert_eq!(h.engine.finish_retirement().map(|unit| unit.map(|unit| unit.id())), Ok(Some(id(2))));
}

// what this catches: a swap that moves bytes, or one made behind a step on the device. The active mind and the one
// beside her trade places with no transfer; refused while a step is in flight; a mind bound once is not bound again.
#[test]
fn the_active_mind_and_one_beside_her_trade_places_without_a_transfer() {
    let mut h = with_one_active();
    bind_beside_now(&mut h, 2);
    let moves = h.moves.borrow().len();
    assert_eq!(h.engine.submit(()), Ok(()));
    assert!(matches!(h.engine.swap_active(id(2)), Err(BatchError::DecodeInFlight { .. })));
    land_last(&h.decodes);
    assert_eq!(h.engine.swap_active(id(2)), Ok(()));
    assert_eq!(h.engine.active(), Some(id(2)));
    assert_eq!(h.engine.beside().collect::<Vec<_>>(), [id(1)]);
    assert_eq!(h.moves.borrow().len(), moves, "no transfer");
    h.land_at_once.set(true);
    let again = h.engine.bind_beside(mind(1));
    assert!(matches!(again, Err(Refused { reason: StageError::Beside(BesideRefusal::AlreadyPresent { .. }), .. })), "a mind bound once is not bound again");
}

// what this catches: two pictures of who holds the Core. The lane kept its own holder, fed only by a turn's switch,
// so a learning job's bind left it naming the previous mind; the mind on the Core read no tenure and every waiter's
// switch stayed unpaid (the M5, 2026-12-10 10:14:23Z: Atlas alone 14 s, 846 decisions past the 1 s bound). The engine's
// holding is the one record: every bind names her (a handoff, one whose copy-out was refused, a swap with a mind
// beside) and starts her service at zero; a refused handoff changes nothing; her settled steps are her service.
#[test]
fn every_bind_names_who_holds_the_core_and_her_steps_are_her_service() {
    let zero = std::time::Duration::ZERO;
    let mut h = with_one_active();
    assert_eq!(h.engine.holding(), Some((id(1), zero)), "bound, not yet served");
    assert_eq!(h.engine.submit(()), Ok(()));
    assert_eq!(h.engine.settle(), Ok(()));
    assert!(h.engine.holding().is_some_and(|(holder, served)| holder == id(1) && served > zero), "her settled step is her service");
    // what this catches: a step's clock started after the tier's submit returned, so the part of her step the tier
    // runs inside the call counted for none of her tenure (9ebc6074e6)
    let inside = std::time::Duration::from_millis(5);
    h.engine.tier().submit_takes.set(inside);
    assert_eq!(h.engine.submit(()), Ok(()));
    assert_eq!(h.engine.settle(), Ok(()));
    h.engine.tier().submit_takes.set(zero);
    assert!(h.engine.holding().is_some_and(|(_, served)| served >= inside), "the tier's own part of her step is her service");

    assert!(h.engine.stage(mind(2)).is_ok());
    land_last(&h.moves);
    h.refuse.set(Some(Direction::Out));
    assert!(matches!(h.engine.handoff(), Err(HandoffError::CopyOut { .. })), "the bind happens, the copy-out is refused");
    assert_eq!(h.engine.holding(), Some((id(2), zero)), "a bind whose copy-out was refused names her, unserved");
    assert!(h.engine.handoff().is_err(), "a retirement in flight: refused");
    assert_eq!(h.engine.holding(), Some((id(2), zero)), "a refused handoff changes nothing");
    h.refuse.set(None);
    assert_eq!(h.engine.retry_retire(), Ok(()));
    land_last(&h.moves);
    assert_eq!(h.engine.release_retired().map(|unit| unit.id()), Ok(id(1)));

    bind_beside_now(&mut h, 3);
    assert_eq!(h.engine.swap_active(id(3)), Ok(()));
    assert_eq!(h.engine.holding(), Some((id(3), zero)), "a swap with a mind beside names her, unserved");
}

// what this catches: the M5 on 355a08f436, 2026-12-17: minds beside decoded in step after step while the active one,
// prefilling, was in none of them; she stayed the holder, their time was booked as her service, and no waiting rule
// reached her for 114.7 s. Whoever leads a step holds the Core from it, with her service starting there and nothing
// moved; the mind she took it from waits beside like any other. A lead not bound here changes nothing.
#[test]
fn the_mind_who_leads_a_batch_holds_the_core() {
    let mut h = with_one_active();
    bind_beside_now(&mut h, 2);
    bind_beside_now(&mut h, 3);
    let moves = h.moves.borrow().len();
    assert_eq!(h.engine.submit(()), Ok(()));
    assert_eq!(h.engine.settle(), Ok(()));
    assert_eq!(h.engine.submit_batch(&[(id(9), &()), (id(3), &())]), Err(DecodeError::NotBound { persona: id(9) }));
    assert_eq!(h.engine.active(), Some(id(1)), "a refused step changes nothing");
    assert_eq!(h.engine.submit_batch(&[(id(2), &()), (id(3), &())]), Ok(()));
    assert_eq!(h.engine.holding(), Some((id(2), std::time::Duration::ZERO)), "she leads, so she holds it, unserved until it lands");
    assert_eq!(h.engine.settle(), Ok(()));
    assert!(h.engine.holding().is_some_and(|(holder, served)| holder == id(2) && !served.is_zero()), "the step is her service");
    assert!(h.engine.beside().any(|beside| beside == id(1)), "the mind she took it from waits beside");
    assert_eq!(h.moves.borrow().len(), moves, "no transfer");
}

impl Perceive for Recording {
    type Input = ();
    type Progress = PersonaId;
    type Failure = DecodeError;

    fn perceive(&mut self, mind: MindId, (): ()) -> Result<(Pending, PersonaId), DecodeError> {
        Ok((self.submit(mind, ())?, mind.persona))
    }
}

// What this catches: a visual unit bypassing the active mind's fence or service clock,
// or an overlapping request charging her for a unit the tier never received.
#[test]
fn perception_and_text_share_the_active_minds_completion() {
    let mut h = with_one_active();
    assert!(h.engine.stage(mind(2)).is_ok());
    let inside = std::time::Duration::from_millis(5);
    h.engine.tier().submit_takes.set(inside);
    assert_eq!(h.engine.perceive(()), Ok(id(1)));
    h.engine.tier().submit_takes.set(std::time::Duration::ZERO);
    land_last(&h.moves);
    assert_eq!(h.engine.submit(()), Err(DecodeError::InFlight { active: id(1) }));
    assert_eq!(h.engine.handoff(), Err(HandoffError::DecodeInFlight { active: id(1) }));
    land_last(&h.decodes);
    assert_eq!(h.engine.settle(), Ok(()));
    assert_eq!(h.engine.submit(()), Ok(()));
    let charged = h.engine.holding();
    assert!(charged.is_some_and(|(owner, served)| owner == id(1) && served >= inside));
    let started = h.engine.submitted;
    assert_eq!(h.engine.perceive(()), Err(DecodeError::InFlight { active: id(1) }));
    assert_eq!(h.engine.holding(), charged, "refusal adds no service");
    assert_eq!(h.engine.submitted, started, "refusal cannot replace the step's clock");
    assert_eq!(h.decodes.borrow().len(), 2);
    land_last(&h.decodes);
    assert_eq!(h.engine.handoff(), Ok(Some(id(1))));
    assert_eq!(h.engine.perceive(()), Ok(id(2)));
}
