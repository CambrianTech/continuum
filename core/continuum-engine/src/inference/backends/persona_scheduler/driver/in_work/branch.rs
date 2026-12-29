//! Where her work learns (IN-PROCESS-LEARNING.md, "Her work learns beside her stream").
//!
//! A labelled row adds her shadow to what the row computes, so its cells are not the cells her worn genes compute.
//! Labelled on her own sequence those cells stayed in her context, were attended by every row after them and were
//! saved with her (the M5, 2026-12-27, card e3b4760d; Codex measured the next served row moving on a small model).
//! So a chunk that learns is served like any other, unlabelled, on her stream, and its rows are decoded again with
//! their labels on a branch: a sequence bound beside her that takes her state at the point before the chunk (the
//! fork verb, IN-PROCESS-LEARNING.md "One fork verb, three callers"), commits the step into her shadow, and is
//! emptied before anything else runs. The branch holds nothing between steps, and leaves its stream at the next
//! switch as any finished one-off does.
//!
//! What it costs: the labelled rows are decoded twice, and her point is taken once a learning step into one buffer
//! kept for her. A chunk whose branch cannot be had is served and not learned, said by its reason (`Unlearned`): her turn
//! never waits on her learning.

use std::num::NonZeroU32;

use continuum_persona_engine::engine::{DecodeError, StageError};
use continuum_persona_engine::persona::{Epoch, MindId, PersonaId};
use continuum_persona_engine::residency::TierRefusal;
use continuum_persona_llama::kv_pager::KvAct;
use continuum_persona_llama::Step;

use super::super::basis::Basis;
use super::super::history::History;
use super::super::{Driver, Mind, Parts, Tenure, TurnError};

/// Where a chunk that learns begins.
#[derive(Debug, Clone, Copy)]
pub(in super::super) enum Begins {
    /// At her first row: the branch decodes it from nothing.
    AtStart,
    /// After rows she holds: her point there is in her kept buffer (`InWork::point`).
    AtHerPoint,
}

/// Why a chunk of hers was served and not learned.
#[derive(Debug, thiserror::Error)]
pub(in super::super) enum Unbranched {
    #[error("her stream has no owner whose shadow it trains")]
    NotHers,
    #[error("no checkpoint buffer could be allocated")]
    NoBuffer,
    #[error("her point before the chunk could not be taken: {0}")]
    NoPoint(DecodeError),
    #[error("her point stood at {stood} and the chunk begins at {begins}")]
    Misplaced { stood: u32, begins: usize },
    #[error("every stream is taken")]
    NoStream,
    #[error("a branch has no blocks: {0}")]
    NoBlocks(TierRefusal),
    #[error("a branch could not be bound beside her: {0}")]
    Unbound(StageError),
    #[error("the engine refused the branch's step: {0}")]
    Refused(TurnError),
}

impl Driver<'_, '_> {
    /// Before a chunk of `owner`'s that learns is served on the active stream: her point where the chunk begins, taken
    /// into the buffer kept for her. Taken before, because after it her stream stands past the rows the branch decodes.
    pub(in super::super) fn point_before(&mut self, owner: Option<PersonaId>, pos: usize) -> Result<(PersonaId, Begins), Unbranched> {
        let owner = owner.ok_or(Unbranched::NotHers)?;
        // before her point is read: with no stream for her branch nothing learns, and the read is not free
        if !self.has_a_stream_for_the_branch_of(owner) {
            return Err(Unbranched::NoStream);
        }
        if pos == 0 {
            return Ok((owner, Begins::AtStart));
        }
        let kept = self.shadows.get_mut(&owner).and_then(|hers| hers.point.take());
        let mut point = kept.or_else(llama::PersonaCheckpoint::new).ok_or(Unbranched::NoBuffer)?;
        let stood = self.engine.checkpoint_active(&mut point);
        self.shadows.entry(owner).or_default().point = Some(point); // the buffer is hers again whatever the take said
        match stood {
            Ok(last) if last as usize + 1 == pos => Ok((owner, Begins::AtHerPoint)), // u32 to usize: lossless on every target we build
            Ok(stood) => Err(Unbranched::Misplaced { stood, begins: pos }),
            Err(refused) => Err(Unbranched::NoPoint(refused)),
        }
    }

    /// The chunk just served on the active stream, decoded again with its labels on her branch: how many rows learned,
    /// `None` (said by its reason) when the chunk was served and not learned. Only a failed device is the turn's
    /// error: its recovery is the turn's.
    pub(in super::super) fn learn_beside(&mut self, begins: Result<(PersonaId, Begins), Unbranched>, labelled: NonZeroU32, step: Step) -> Result<Option<NonZeroU32>, TurnError> {
        let owner = begins.as_ref().ok().map(|(owner, _)| *owner);
        match begins.and_then(|(owner, begins)| self.branch_step(owner, begins, step)) {
            Ok(()) => Ok(Some(labelled)),
            Err(Unbranched::Refused(failed)) if failed.device_failed() => Err(failed),
            Err(why) => {
                self.unlearned(owner, &super::Unlearned::Unbranched(why));
                Ok(None)
            }
        }
    }

    fn is_beside(&self, branch: PersonaId) -> bool {
        self.engine.beside().any(|bound| bound == branch)
    }

    /// Whether `owner`'s branch is bound beside her already, or a stream is free to bind it on.
    fn has_a_stream_for_the_branch_of(&self, owner: PersonaId) -> bool {
        let bound = self.shadows.get(&owner).and_then(|hers| hers.branch).is_some_and(|branch| self.is_beside(branch));
        bound || self.bound() < self.streams
    }

    /// The labelled step on `owner`'s branch, from her point.
    fn branch_step(&mut self, owner: PersonaId, begins: Begins, step: Step) -> Result<(), Unbranched> {
        let her = self.engine.active().ok_or(Unbranched::NotHers)?;
        let branch = self.branch_of(owner)?;
        let point = match begins {
            Begins::AtStart => None,
            Begins::AtHerPoint => Some(self.shadows.get_mut(&owner).and_then(|hers| hers.point.take()).ok_or(Unbranched::NoBuffer)?),
        };
        let learned = self.engine.submit_branched(branch, point.as_ref(), step);
        if let (Some(point), Some(hers)) = (point, self.shadows.get_mut(&owner)) {
            hers.point = Some(point);
        }
        learned.map_err(|refused| {
            // the tier emptied the branch whatever its step said; one that would not empty reads her pages still, and
            // every cut of hers lets it go first (`lesson_head.rs`)
            if self.empty_lesson_stream(branch).is_err() {
                self.still_reads(her, branch);
            }
            Unbranched::Refused(refused.into())
        })
    }

    /// `owner`'s branch, bound beside the active mind and holding nothing: bound now when a stream is free. It is no
    /// live one-off, so it leaves its stream at the next switch (`release_finished_one_off`) and is bound again at her
    /// next learning step. A mind at work is never moved out for it.
    fn branch_of(&mut self, owner: PersonaId) -> Result<PersonaId, Unbranched> {
        let hers = self.shadows.entry(owner).or_default();
        let branch = *hers.branch.get_or_insert_with(|| PersonaId(uuid::Uuid::now_v7()));
        if self.is_beside(branch) {
            return Ok(branch);
        }
        if self.bound() >= self.streams {
            return Err(Unbranched::NoStream);
        }
        let first = MindId { persona: branch, epoch: Epoch(1) };
        let blocks = self.engine.blocks_for(first).map_err(Unbranched::NoBlocks)?;
        let unit = Mind::new(branch, first.epoch, Parts { blocks, tokens: History::default(), genome: Basis::default(), learning: (), decode: Tenure::OneOff });
        // refused, the unit is dropped here: it holds nothing
        self.engine.bind_beside(unit).map_err(|refused| Unbranched::Unbound(refused.reason))?;
        self.tell_pager(KvAct::Bound(branch));
        Ok(branch)
    }
}
