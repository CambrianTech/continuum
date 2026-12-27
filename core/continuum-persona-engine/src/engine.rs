//! [`PersonaEngine`]: the one owner of an engine's decode (CONTINUUM-ENGINE 4.14; MODULE-ARCHITECTURE
//! 9.4: "a shared resource is a dependency too: the engine's decode is one resource, so the minds'
//! decodes are ordered children of the engine, serialized by that edge").
//!
//! The edge is the engine itself. [`PersonaEngine::submit`] hands the tier the active mind's work and
//! nothing else: the tier decodes on the stream she is bound to, so a step cannot name another
//! sequence or move a mind. Its completion is held, and [`handoff`](PersonaEngine::handoff) is refused
//! until it has landed, so a decode still running on the device is never cut off by a switch (Codex
//! on #6139). Only one decode is in flight at a time; no count, lane or launch parameter exists to ask
//! for more. Staging the next mind and retiring the previous one are transfers through the same tier,
//! fenced, and proceed while a decode runs.
//!
//! - [`submit`](PersonaEngine::submit): decode a step of the active mind, after the previous step landed;
//! - [`stage`](PersonaEngine::stage): begin her copy-in, and hold her as next under its fence;
//! - [`handoff`](PersonaEngine::handoff): once the active mind's decode and the next mind's copy-in have
//!   landed, bind next, then begin the previous mind's copy-out;
//! - [`release_retired`](PersonaEngine::release_retired): give the previous mind back once her copy-out
//!   landed.
//!
//! Every refusal that receives a unit returns it: custody never ends in a refusal.
//!
//! The active mind's own state ([`active_mut`](PersonaEngine::active_mut)) cannot be held across a
//! submit:
//!
//! ```compile_fail,E0499
//! use continuum_persona_engine::engine::PersonaEngine;
//! use continuum_persona_engine::pipeline::Identified;
//! use continuum_persona_engine::residency::Execute;
//!
//! fn step_while_holding_her<U: Identified, T: Execute>(engine: &mut PersonaEngine<U, T>, work: T::Work) {
//!     let her = engine.active_mut();
//!     let _ = engine.submit(work);
//!     drop(her);
//! }
//! ```

#[cfg(test)]
mod tests;
mod batch;
mod moves;
pub use moves::Swapped;
pub use batch::BatchError;

use crate::persona::{MindId, PersonaId};
use crate::pipeline::{HandoffRefusal, Identified, Refused, RetireRefusal, Roles, StageRefusal};
use crate::residency::{Completion, Direction, Execute, Learns, Native, Perceive, TierRefusal, Unit};
use crate::persona::Carries;

/// Why a mind was not staged. Either way she is handed back.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum StageError {
    #[error(transparent)]
    Pipeline(#[from] StageRefusal),
    #[error(transparent)]
    Beside(#[from] crate::pipeline::BesideRefusal),
    #[error(transparent)]
    Tier(#[from] TierRefusal),
}

impl StageError {
    /// The tier had no room for her blocks: nothing changed and she is returned.
    pub fn no_room(&self) -> bool {
        matches!(self, Self::Tier(TierRefusal { native: crate::residency::Native::NoRoom, .. }))
    }
}

/// Why a decode step was not submitted. Nothing was submitted.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DecodeError {
    #[error("no mind is active")]
    NoneActive,
    /// One decode is in flight at a time: the previous step has not landed.
    #[error("{active:?}'s previous decode has not landed")]
    InFlight { active: PersonaId },
    /// A batch named a mind not bound here.
    #[error("{persona:?} is not bound here")]
    NotBound { persona: PersonaId },
    #[error(transparent)]
    Tier(#[from] TierRefusal),
}

/// Why a handoff did not complete.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum HandoffError {
    /// Nothing changed: the active mind's decode is still on the device.
    #[error("{active:?}'s decode has not landed")]
    DecodeInFlight { active: PersonaId },
    /// Nothing changed: next is not ready, or the previous retirement is still in flight.
    #[error(transparent)]
    Pipeline(#[from] HandoffRefusal),
    /// The bind happened (next is active); the previous mind's copy-out could not begin. She stays
    /// retiring, awaiting a copy-out, in the engine's custody: [`PersonaEngine::retry_retire`].
    #[error("{previous:?} is bound out but her copy-out did not begin: {refusal}")]
    CopyOut { previous: PersonaId, refusal: TierRefusal },
}

/// Why a retirement did not finish. She stays retiring, in the engine's custody.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RetireError {
    /// Her copy-out could not begin.
    #[error(transparent)]
    CopyOut(#[from] HandoffError),
    /// Her copy-out has not landed, or the pipeline refused the release.
    #[error(transparent)]
    Release(#[from] RetireRefusal),
}

/// One engine's decode, its three places, and the tier that moves minds between them and runs them.
pub struct PersonaEngine<U, T: Execute> {
    roles: Roles<U, T::Fence>,
    tier: T,
    /// The active mind's last submitted step, until a handoff after it landed.
    decoding: Option<T::Done>,
    /// When the step on the device was submitted: settled, its time is the active mind's service.
    submitted: Option<std::time::Instant>,
    /// Every transfer since its owner last took them (`Self::take_swaps`).
    moves: moves::Moves,
}

impl<U, T> PersonaEngine<U, T>
where
    U: Identified + Carries<T::Blocks>,
    T: Execute,
{
    pub fn new(tier: T) -> Self {
        Self { roles: Roles::default(), tier, decoding: None, submitted: None, moves: moves::Moves::default() }
    }

    /// The transfers since the last call, oldest first: each move's direction, how it moved and how long it took.
    pub fn take_swaps(&mut self) -> impl Iterator<Item = Swapped> + '_ {
        self.moves.take()
    }

    /// The mind decoding now.
    pub fn active(&self) -> Option<PersonaId> {
        self.roles.active().map(Identified::persona)
    }


    /// The units held across the active, staged and retiring roles.
    pub fn units(&self) -> impl Iterator<Item = &U> {
        self.roles.units()
    }

    /// The active mind's own state (her tokens, her position), never the tier she runs on.
    pub fn active_mut(&mut self) -> Option<&mut U> {
        self.roles.active_mut()
    }

    pub fn staged(&self) -> Option<PersonaId> {
        self.roles.staged()
    }

    pub fn retiring(&self) -> Option<PersonaId> {
        self.roles.retiring()
    }

    /// The tier, for what it reports (her logits, her position); moves and decodes go through the
    /// engine.
    pub fn tier(&self) -> &T {
        &self.tier
    }

    /// New blocks for `mind`, for the unit that will carry them (the tier allocates them; the engine
    /// never hands the tier itself out, so nothing moves a mind behind the pipeline).
    pub fn blocks_for(&mut self, mind: MindId) -> Result<T::Blocks, TierRefusal> {
        self.tier.blocks_for(mind)
    }

    /// Whether the active mind's last submitted step has landed (`true` when none was submitted).
    pub fn decode_landed(&self) -> bool {
        self.decoding.as_ref().map_or(true, Completion::complete)
    }

    /// Wait until the active mind's submitted steps have finished on the device (the tier's own
    /// attestation, never an assumption that a returned submit has landed).
    pub fn settle(&mut self) -> Result<(), TierRefusal> {
        self.tier.settle()?;
        self.served();
        Ok(())
    }

    /// The submitted step has finished: its time is the active mind's service (`Roles::holding`).
    fn served(&mut self) {
        if let Some(at) = self.submitted.take() {
            self.roles.serve(at.elapsed());
        }
    }

    /// Who holds the Core and her service on it since her bind: the one record every bind writes.
    pub fn holding(&self) -> Option<(PersonaId, std::time::Duration)> {
        self.roles.holding()
    }

    /// Submit one step of the active mind's decode. Refused while her previous step is still on the
    /// device: one decode is in flight at a time.
    pub fn submit(&mut self, work: T::Work) -> Result<(), DecodeError> {
        self.submit_unit(|tier, mind| Ok((tier.submit(mind, work)?, ())))
    }

    /// Advance the active mind's perceptual input by one native unit. The
    /// caller cannot supply a different sequence or borrow the tier mutably.
    pub fn perceive(&mut self, input: T::Input) -> Result<T::Progress, T::Failure>
    where
        T: Perceive,
        T::Failure: From<DecodeError>,
    {
        self.submit_unit(|tier, mind| tier.perceive(mind, input))
    }

    fn submit_unit<R, E: From<DecodeError>>(
        &mut self,
        submit: impl FnOnce(&mut T, MindId) -> Result<(T::Done, R), E>,
    ) -> Result<R, E> {
        let mind = self.active_mind()?;
        if !self.decode_landed() {
            return Err(DecodeError::InFlight { active: mind.persona }.into());
        }
        // Start before submit. Building and encoding the graph on the CPU is service to this mind too.
        let began = std::time::Instant::now();
        let (done, progress) = submit(&mut self.tier, mind)?;
        self.decoding = Some(done);
        self.submitted = Some(began);
        Ok(progress)
    }

    /// Checkpoint the active mind where she stands (CONTINUUM-ENGINE 4.15); her last position it
    /// holds through. Waits for her submitted step to land first, so it reads what she decoded.
    pub fn checkpoint_active(&mut self, into: &mut T::Checkpoint) -> Result<u32, DecodeError> {
        let mind = self.active_mind()?;
        self.tier.settle()?;
        self.served();
        self.decoding = None;
        Ok(self.tier.checkpoint(mind, into)?)
    }

    /// Checkpoint the active mind where she stands, taking her recurrent rows into an extent of her own slab (card
    /// ef91d28c): the fork binds its row destinations there for this call only, so no intermediate copy exists and the
    /// handle keeps her header. Her blocks come from the active unit itself — `roles` and `tier` are separate fields, so
    /// the reservation's borrow of her slab lives beside the tier call that fills it. Answers her last position and what
    /// the take left ([`Execute::KeptTake`]). The same waits as [`Self::checkpoint_active`].
    pub fn checkpoint_active_into(&mut self, into: &mut T::Checkpoint) -> Result<(u32, T::KeptTake), DecodeError> {
        let mind = self.active_mind()?;
        self.tier.settle()?;
        self.served();
        self.decoding = None;
        let her = self.roles.active_mut().ok_or(DecodeError::NoneActive)?;
        Ok(self.tier.checkpoint_into(mind, into, her.blocks_mut())?)
    }

    /// Put the active mind back at `from`'s position: what she holds past it is cut. A refusal
    /// leaves her as she was.
    pub fn rewind_active(&mut self, from: &T::Checkpoint) -> Result<(), DecodeError> {
        let mind = self.active_mind()?;
        self.tier.settle()?;
        self.served();
        self.decoding = None;
        Ok(self.tier.rewind(mind, from)?)
    }

    /// Put the active mind back at `from`'s position, reading her recurrent rows from `src`: the bytes a take wrote into
    /// one of her extents, held by the caller for this call (empty where the point was taken without state). The same
    /// waits as [`Self::rewind_active`].
    pub fn rewind_active_from(&mut self, from: &mut T::Checkpoint, src: &[u8]) -> Result<(), DecodeError> {
        let mind = self.active_mind()?;
        self.tier.settle()?;
        self.served();
        self.decoding = None;
        Ok(self.tier.rewind_from(mind, from, src)?)
    }

    /// How many positions the active mind's sequence holds once her submitted step landed, from the engine's own memory.
    pub fn active_holds(&mut self) -> Result<u32, DecodeError> {
        let mind = self.active_mind()?;
        self.tier.settle()?;
        Ok(self.tier.holds(mind)?)
    }

    /// Empty the active mind's sequence once her submitted step landed: she holds nothing, and her next
    /// step starts at 0.
    pub fn clear_active(&mut self) -> Result<(), DecodeError> {
        let mind = self.active_mind()?;
        self.tier.settle()?;
        self.served();
        self.decoding = None;
        Ok(self.tier.clear(mind)?)
    }

    /// After a step its device failed: the tier computes again (`Execute::recover`) and no step is in flight. What
    /// that step wrote is untrusted: the caller rewinds each mind it carried (`Self::rewind_bound`).
    pub fn recover(&mut self) -> crate::residency::Recovered {
        self.decoding = None;
        self.submitted = None;
        self.tier.recover()
    }

    /// Put `persona`, bound here (active or beside), back at `from`'s position: what she holds past it is cut.
    pub fn rewind_bound(&mut self, persona: PersonaId, from: &T::Checkpoint) -> Result<(), DecodeError> {
        let mind = self.bound_mind(persona)?;
        self.tier.settle()?;
        self.served();
        self.decoding = None;
        Ok(self.tier.rewind(mind, from)?)
    }

    /// Put `persona`, bound here (active or beside), back at `from`'s position reading her rows from `src`: the same as
    /// [`Self::rewind_active_from`] for a mind beside the active one.
    pub fn rewind_bound_from(&mut self, persona: PersonaId, from: &mut T::Checkpoint, src: &[u8]) -> Result<(), DecodeError> {
        let mind = self.bound_mind(persona)?;
        self.tier.settle()?;
        self.served();
        self.decoding = None;
        Ok(self.tier.rewind_from(mind, from, src)?)
    }

    /// The active mind, holding nothing, takes `donor`'s state as it stood at `head`, a point `donor` (bound beside
    /// her) took and still holds: the fork verb ([`Execute::share`]). Her last position it leaves her holding. Both
    /// sequences' work lands first; a refusal changes nothing.
    pub fn take_head(&mut self, donor: PersonaId, head: &T::Checkpoint) -> Result<u32, DecodeError> {
        let (from, her) = (self.bound_mind(donor)?, self.active_mind()?);
        self.tier.settle()?;
        self.served();
        self.decoding = None;
        Ok(self.tier.share(from, her, head)?)
    }

    /// [`Self::take_head`] for a kept point: its recurrent rows are read from `src`, the bytes of the donor's extent
    /// they were taken into, held by the caller for this call.
    pub fn take_head_from(&mut self, donor: PersonaId, head: &mut T::Checkpoint, src: &[u8]) -> Result<u32, DecodeError> {
        let (from, her) = (self.bound_mind(donor)?, self.active_mind()?);
        self.tier.settle()?;
        self.served();
        self.decoding = None;
        Ok(self.tier.share_from(from, her, head, src)?)
    }

    /// Empty `persona`'s sequence, bound here: she holds nothing, and her next step starts at 0.
    pub fn clear_bound(&mut self, persona: PersonaId) -> Result<(), DecodeError> {
        let mind = self.bound_mind(persona)?;
        self.tier.settle()?;
        self.served();
        self.decoding = None;
        Ok(self.tier.clear(mind)?)
    }

    fn bound_mind(&mut self, persona: PersonaId) -> Result<MindId, DecodeError> {
        self.roles.bound_mut(persona).map(|unit| unit.mind()).ok_or(DecodeError::NoneActive)
    }

    fn active_mind(&self) -> Result<MindId, DecodeError> {
        self.roles.active().map(Identified::mind).ok_or(DecodeError::NoneActive)
    }

    /// Begin `unit`'s copy-in (the tier is handed the blocks she carries) and hold her as next.
    /// Refused before any transfer starts when next is occupied or she is already here, so a refusal
    /// never leaves a copy-in running for nobody. Runs while the active mind decodes.
    pub fn stage(&mut self, mut unit: U) -> Result<(), Refused<StageError, U>> {
        if let Some(reason) = self.roles.admits(unit.persona()) {
            return Err(Refused { reason: reason.into(), returned: unit });
        }
        let mind = unit.mind();
        let fence = match self.moves.begin(&mut self.tier, mind, unit.blocks_mut(), Direction::In) {
            Ok(fence) => fence,
            Err(refusal) => return Err(Refused { reason: refusal.into(), returned: unit }),
        };
        self.roles
            .stage(unit, fence)
            .map_err(|refused| Refused { reason: refused.reason.into(), returned: refused.returned.0 })
    }

    /// Bind next once the active mind's decode and next's copy-in have landed, then begin the
    /// previous mind's copy-out. Returns who retired (`None` when nobody was active). Changes nothing
    /// until both have landed and the previous retirement is released.
    pub fn handoff(&mut self) -> Result<Option<PersonaId>, HandoffError> {
        self.require_landed()?;
        let previous = self.roles.handoff()?;
        self.retired(previous)
    }

    /// Retire the active mind with nobody to follow her (a stop's suspend): once her decode has
    /// landed, begin her copy-out. Returns who retired (`None` when nobody was active); bring it to
    /// its end with [`Self::finish_retirement`].
    pub fn retire_active(&mut self) -> Result<Option<PersonaId>, HandoffError> {
        self.require_landed()?;
        let previous = self.roles.retire()?;
        self.retired(previous)
    }

    /// A move out of the active role is refused while her decode is on the device.
    fn require_landed(&self) -> Result<(), HandoffError> {
        match self.active() {
            Some(active) if !self.decode_landed() => Err(HandoffError::DecodeInFlight { active }),
            _ => Ok(()),
        }
    }

    /// After the active role changed hands: her decode is over, and whoever left begins her copy-out.
    fn retired(&mut self, previous: Option<PersonaId>) -> Result<Option<PersonaId>, HandoffError> {
        self.decoding = None;
        if previous.is_some() {
            self.retry_retire()?;
        }
        Ok(previous)
    }

    /// Begin the copy-out of the mind awaiting it (after a handoff whose copy-out was refused): the
    /// tier is handed her own blocks. Does nothing when no copy-out awaits.
    pub fn retry_retire(&mut self) -> Result<(), HandoffError> {
        let tier_name = self.tier.name();
        let Some((tag, unit)) = self.roles.awaiting_copy_out_mut() else { return Ok(()) };
        let fence = self
            .moves
            .begin(&mut self.tier, tag.mind, unit.blocks_mut(), Direction::Out)
            .map_err(|refusal| HandoffError::CopyOut { previous: tag.mind.persona, refusal })?;
        // The tag came from the pipeline itself, so the fence it carries is the one it expects.
        self.roles.begin_retire(fence).map_err(|refused| HandoffError::CopyOut {
            previous: tag.mind.persona,
            refusal: TierRefusal { tier: tier_name, mind: tag.mind, reason: refusal_reason(&refused.reason), native: Native::NotAsked },
        })
    }

    /// Give the previous mind back once her copy-out has landed.
    pub fn release_retired(&mut self) -> Result<U, RetireRefusal> {
        self.roles.release_retired()
    }

    /// Bring a retirement to its end: begin her copy-out if a refusal left it unbegun, then give her
    /// back once it landed. `Ok(None)` when nobody is retiring. A driver calls this before it stages,
    /// so a refused copy-out is retried rather than skipped, and the retiring mind is never handed
    /// out twice (Codex on #6140).
    pub fn finish_retirement(&mut self) -> Result<Option<U>, RetireError> {
        if self.retiring().is_none() {
            return Ok(None);
        }
        self.retry_retire()?;
        Ok(Some(self.release_retired()?))
    }
}

/// Learning in place: the active mind learns a reply between her turns (IN-PROCESS-LEARNING.md, L2).
/// Like a decode, it runs only on the mind bound now, after her submitted step landed.
impl<U, T> PersonaEngine<U, T>
where
    U: Identified + Carries<T::Blocks>,
    T: Learns,
{
    /// Attach `shadow` alone for `mind`: hold it until [`Self::detach_shadow`] confirms it off.
    pub fn attach_shadow(&mut self, mind: MindId, shadow: &T::Shadow) -> Result<(), TierRefusal> {
        self.decoding = None;
        self.tier.attach(mind, shadow)
    }

    /// Take every adapter off the context; until this succeeds, an attached shadow is referenced.
    pub fn detach_shadow(&mut self, mind: MindId) -> Result<(), TierRefusal> {
        self.decoding = None;
        self.tier.detach(mind)
    }

    /// What an attached `shadow` would hold learning a lesson of up to `rows` in tiles of at most `tile`, for `mind`
    /// (`Learns::measure`). Waits for a submitted step to land first.
    pub fn measure_shadow(&mut self, mind: MindId, shadow: &T::Shadow, rows: crate::residency::LessonRows, tile: std::num::NonZeroU32) -> Result<crate::residency::Price<T::Row>, TierRefusal> {
        self.decoding = None;
        self.tier.measure(mind, shadow, rows, tile)
    }

    /// Save `shadow` as a generation in `into`, bound to `binding`: the optimizer steps it holds.
    pub fn save_shadow(&mut self, mind: MindId, shadow: &T::Shadow, into: &std::path::Path, binding: &str) -> Result<u64, TierRefusal> {
        self.decoding = None;
        self.tier.save(mind, shadow, into, binding)
    }

    /// The optimizer steps `shadow` has committed, her serving steps' lessons included.
    pub fn shadow_committed(&mut self, mind: MindId, shadow: &T::Shadow) -> Result<u64, TierRefusal> {
        self.tier.committed(mind, shadow)
    }

    /// Page a retained `shadow`'s optimizer out between lessons; it stays retained.
    pub fn demote_shadow(&mut self, mind: MindId, shadow: &T::Shadow) -> Result<T::Demoted, TierRefusal> {
        self.decoding = None;
        self.tier.demote(mind, shadow)
    }

    /// Retain a shadow on the tier with the lease that pays for its optimizer.
    pub fn retain_shadow(&mut self, shadow: &T::Shadow, lease: T::Lease) -> Result<(), T::Lease> {
        self.tier.retain(shadow, lease)
    }

    /// Release a shadow once native code frees its optimizer; `mind` names whose it was.
    pub fn release_shadow(&mut self, mind: MindId, shadow: &T::Shadow) -> Result<T::Lease, TierRefusal> {
        self.tier.release(mind, shadow)
    }

    /// The active mind begins learning `reply` into `shadow`. Waits for her submitted step to land first, so the
    /// reply begins from what she decoded. The reply is then open: [`Self::learn_unit`] works it a unit at a time.
    pub fn learn_begin(&mut self, shadow: &T::Shadow, reply: &T::Reply, admission: T::Admission) -> Result<(), (DecodeError, T::Admission)> {
        // A reply learns only on a bound mind's stream: the tier refuses one naming a mind not bound.
        if let Err(none) = self.active_mind() {
            return Err((none, admission));
        }
        if let Err(refused) = self.tier.settle() {
            return Err((refused.into(), admission));
        }
        self.served();
        self.decoding = None;
        self.tier.learn_begin(shadow, reply, admission).map_err(|(refused, admission)| (refused.into(), admission))
    }

    /// One unit of the active mind's open reply, and the Core time it took.
    pub fn learn_unit(&mut self) -> Result<(Unit<T::Learned>, std::time::Duration), DecodeError> {
        let mind = self.active_mind()?;
        self.tier.settle()?;
        self.served();
        self.decoding = None;
        // a reply learned on the Core is her service as a decode is: without it a learning mind never paid her tenure
        let began = std::time::Instant::now();
        let unit = self.tier.learn_unit(mind);
        let took = began.elapsed();
        self.roles.serve(took);
        Ok((unit?, took))
    }

    /// The most rows the open reply's next training unit trains, and each after it until told again. False when nothing of
    /// it is left to train.
    pub fn learn_widest(&mut self, rows: std::num::NonZeroU32) -> bool {
        self.tier.learn_widest(rows)
    }

    /// End the open reply now, wherever its mind is (`Learns::learn_cancel`).
    pub fn learn_cancel(&mut self) -> Option<T::Learned> {
        self.tier.learn_cancel()
    }

    /// The mind whose reply is open on the tier, if one is.
    pub fn learning(&self) -> Option<MindId> {
        self.tier.learning()
    }
}

fn refusal_reason(refusal: &RetireRefusal) -> &'static str {
    match refusal {
        RetireRefusal::NothingRetiring => "nobody is retiring",
        RetireRefusal::AlreadyMoving { .. } => "her copy-out was already begun",
        RetireRefusal::NotBegun { .. } => "her copy-out has not begun",
        RetireRefusal::NotLanded { .. } => "her copy-out has not landed",
        RetireRefusal::WrongFence { .. } => "the tier returned another unit's fence",
    }
}
