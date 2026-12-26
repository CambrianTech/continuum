//! The tier's learning in place (IN-PROCESS-LEARNING.md, L2): the bound mind learns a reply into a
//! shadow on her own stream, through the llama crate's [`Learner`]. A reply is begun, then worked a unit at a
//! time: between two units it stays open on the tier, which serves every other mind, and she may be moved out and
//! bound back. A drain makes its remaining units only restore her served tail and keeps what committed.
//!
//! Native code trains (and measures) only a shadow attached at a non-zero scale (`opt_untrainable`).
//! Attaching and detaching are the caller's: it holds the shadow until a detach is confirmed, so the
//! context never references a freed adapter (Codex on L2). The shadow is attached alone: it learns
//! against the base weights, never another mind's genes left applied.

use std::num::NonZeroU32;
use std::path::Path;
use std::sync::Arc;

use continuum_persona_engine::persona::MindId;
use continuum_persona_engine::residency::{Begun, Execute, Learns, LessonRows, Native, Price, TierRefusal, Unit};
use llama::{Demoted, Finished, Keepable, Label, LearnRun, Learner, MemoryRow, OptimizerLease, Progress, Reply, ReplyAdmission, Shadow};

use super::{refused, UnifiedTier, TIER};

/// One reply for her stream: the positions she holds before it, its tokens and their labels, and
/// the exact tail she held past `n_cached`, restored afterwards.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LearnReply {
    /// Whose reply it is: learned on the stream she is bound to.
    pub mind: MindId,
    pub n_cached: i32,
    pub tokens: Vec<i32>,
    /// One per token: the target after it.
    pub labels: Vec<Label>,
    pub restore: Vec<i32>,
    /// The rows one tile of the reply learns at once: its workspace is one tile's (`LearnRun::tile`).
    pub tile: NonZeroU32,
}

fn reported(mind: MindId, reason: &'static str, refusal: impl std::fmt::Display) -> TierRefusal {
    TierRefusal { tier: TIER, mind, reason, native: Native::Reported(refusal.to_string()) } // cold: refusal path
}

impl Learns for UnifiedTier<'_, '_> {
    type Shadow = Shadow;
    type Lease = Box<dyn OptimizerLease>;
    type Reply = LearnReply;
    type Admission = Box<dyn ReplyAdmission>;
    type Learned = Finished;
    type Row = MemoryRow;
    type Demoted = Demoted;

    fn attach(&mut self, mind: MindId, shadow: &Shadow) -> Result<(), TierRefusal> {
        self.settle()?;
        // The shadow is the context's set, added to the labelled rows. Her lesson runs on her own stream under that
        // set alone, as it did when one set served every row: her stream gives up the genes it named, and her next
        // serving step names them again. Every other stream keeps its own (fork #172), so a mind served beside a
        // lesson keeps her genes and the shadow stays on.
        if let Some(stream) = self.stream_of(mind) {
            self.forget_stream_genes(stream);
        }
        self.ctx.set_loras(&[(shadow.adapter.as_ref(), 1.0)]).map_err(|message| reported(mind, "the engine refused the shadow", message))
    }

    fn detach(&mut self, mind: MindId) -> Result<(), TierRefusal> {
        self.settle()?;
        self.training = None; // off the context: her labelled rows train nothing until a lesson selects a shadow again
        self.ctx.clear_loras().map_err(|message| reported(mind, "the engine could not take the shadow off", message))
    }

    fn measure(&mut self, mind: MindId, shadow: &Shadow, rows: LessonRows, tile: NonZeroU32) -> Result<Price<MemoryRow>, TierRefusal> {
        self.settle()?;
        // a unit of the walk is one step of the context, so its tile is one ubatch at most
        let step = NonZeroU32::new(self.ctx.n_ubatch()).ok_or_else(|| refused(mind, "a context with no ubatch learns nothing"))?;
        let tile = tile.min(step).min(rows.reply());
        let measured = Learner::new(self.ctx).cost(shadow, tile, rows.reply(), rows.whole()).map_err(|refusal| reported(mind, "the engine could not price her shadow learning", refusal))?;
        Ok(Price { tile, optimizer: measured.optimizer, workspace: measured.workspace })
    }

    fn committed(&mut self, mind: MindId, shadow: &Shadow) -> Result<u64, TierRefusal> {
        let steps = Learner::new(self.ctx).committed(shadow);
        u64::try_from(steps).map_err(|_| reported(mind, "the engine counted a negative step count for her shadow", steps))
    }

    fn save(&mut self, mind: MindId, shadow: &Shadow, into: &Path, binding: &str) -> Result<u64, TierRefusal> {
        self.settle()?;
        Learner::new(self.ctx).save_generation(&shadow.adapter, into, binding).map_err(|refusal| reported(mind, "the engine could not save the generation", refusal))
    }

    fn demote(&mut self, mind: MindId, shadow: &Shadow) -> Result<Demoted, TierRefusal> {
        self.settle()?;
        shadow.demote_optimizer().map_err(|failed| reported(mind, "her optimizer block could not be paged out", failed))
    }

    fn retain(&mut self, shadow: &Shadow, lease: Box<dyn OptimizerLease>) -> Result<(), Box<dyn OptimizerLease>> {
        Learner::new(self.ctx).retain_shadow(&shadow.adapter, lease)
    }

    fn release(&mut self, mind: MindId, shadow: &Shadow) -> Result<Box<dyn OptimizerLease>, TierRefusal> {
        if self.training.as_ref().is_some_and(|training| std::ptr::eq(Arc::as_ptr(training), shadow)) {
            self.settle()?;
            self.ctx.clear_loras().map_err(|message| reported(mind, "the engine could not take her shadow off", message))?;
            self.training = None;
        }
        Learner::new(self.ctx).release_shadow(&shadow.adapter).map_err(|refusal| reported(mind, "the engine kept her shadow's optimizer", refusal))
    }

    fn learn_begin(&mut self, shadow: &Shadow, reply: &LearnReply, admission: Box<dyn ReplyAdmission>, resume: Option<&[u8]>) -> Result<Begun, (TierRefusal, Box<dyn ReplyAdmission>)> {
        let mind = reply.mind;
        if self.learning.is_some() {
            return Err((refused(mind, "a reply is already open on this context"), admission));
        }
        let Some(stream) = self.stream_of(mind) else {
            return Err((refused(mind, "not bound"), admission));
        };
        if let Err(unsettled) = self.settle() {
            return Err((unsettled, admission));
        }
        let native = Reply { seq: stream.seq(), n_cached: reply.n_cached, tokens: &reply.tokens, labels: &reply.labels, restore: &reply.restore };
        let mut learner = Learner::new(self.ctx);
        let mut run = learner.begin(shadow, admission, &native).map_err(|refused| (reported(mind, "the reply did not begin", refused.refusal), refused.admission))?;
        // a reply native code cannot tile learns nothing and is said: drained, it only restores her served tail
        let begun = match (run.tile(&mut learner, reply.tile), resume) {
            (Err(untiled), _) => {
                run.drain(&mut learner);
                Begun::Untiled(reported(mind, "native code refused the reply's tiles", untiled))
            }
            (Ok(()), None) => Begun::Fresh,
            (Ok(()), Some(kept)) => match run.resume(&mut learner, kept) {
                Ok(()) => Begun::Resumed,
                Err(other) => Begun::WrittenOff(reported(mind, "the kept walk is not this reply's", other)),
            },
        };
        self.learning = Some(Open { mind, run });
        Ok(begun)
    }

    fn learn_unit(&mut self, mind: MindId) -> Result<Unit<Finished>, TierRefusal> {
        if self.learning.as_ref().map(|open| open.mind) != Some(mind) {
            return Err(refused(mind, "no reply of hers is open on this context"));
        }
        let Some(stream) = self.stream_of(mind) else {
            return Err(refused(mind, "not bound"));
        };
        self.settle()?;
        let Some(mut open) = self.learning.take() else {
            return Err(refused(mind, "no reply of hers is open on this context"));
        };
        // Parked between two units she may be bound back to any stream; the fork's reply followed her there at her
        // bind (llama-context-learn-park.cpp), and the run names it for whatever its end leaves uncertain.
        open.run.bound_to(stream.seq());
        let mut learner = Learner::new(self.ctx);
        match open.run.step(&mut learner) {
            Ok(Progress::More) => {
                let (decoded, trained) = learner.last_unit();
                self.learning = Some(open);
                Ok(Unit::More { decoded, trained })
            }
            // Done, or a refusal: finish says which, and quarantines an unconfirmed restoration.
            Ok(Progress::Done) | Err(_) => Ok(Unit::Finished(open.run.finish(&mut learner))),
        }
    }

    fn learn_cancel(&mut self) -> Option<Finished> {
        let open = self.learning.take()?;
        Some(open.run.finish(&mut Learner::new(self.ctx)))
    }

    fn learn_keepable(&mut self) -> Option<std::num::NonZeroUsize> {
        match self.learning.as_ref()?.run.keepable(&mut Learner::new(self.ctx)) {
            Keepable::New { bytes } => Some(bytes),
            Keepable::Nothing | Keepable::Stands => None,
        }
    }

    fn learn_keep(&mut self, block: &mut [u8]) -> Option<Result<(), TierRefusal>> {
        let mind = self.learning()?;
        // the gradient is read from the device: no step, decode or perception, is on it
        if let Err(unsettled) = self.settle() {
            return Some(Err(unsettled));
        }
        let open = self.learning.as_ref()?;
        Some(open.run.keep(&mut Learner::new(self.ctx), block).map_err(|unread| reported(mind, "the open reply's walk was not kept", unread)))
    }

    fn learning(&self) -> Option<MindId> {
        self.learning.as_ref().map(|open| open.mind)
    }
}

/// A reply open on the tier's context between two of its units: whose it is, and its run, lent the context per unit.
pub(super) struct Open {
    mind: MindId,
    run: LearnRun,
}
