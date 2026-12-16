//! The tier's learning in place (IN-PROCESS-LEARNING.md, L2): the bound mind learns a reply into a
//! shadow on her own stream, through the llama crate's [`Learner`]. Between chunks it asks the caller
//! whether to go on; a no drains the reply, which restores her served tail and keeps what committed.
//!
//! Native code trains (and measures) only a shadow attached at a non-zero scale (`opt_untrainable`).
//! Attaching and detaching are the caller's: it holds the shadow until a detach is confirmed, so the
//! context never references a freed adapter (Codex on L2). The shadow is attached alone: it learns
//! against the base weights, never another mind's genes left applied.

use std::path::Path;
use std::sync::Arc;

use continuum_persona_engine::persona::MindId;
use continuum_persona_engine::residency::{Execute, Learns, Native, TierRefusal};
use llama::{Demoted, Finished, Label, Learner, MemoryRow, OptimizerLease, Progress, Reply, ReplyAdmission, Shadow};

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
    pub tile: std::num::NonZeroU32,
    /// The walk portion of the host bytes already charged to this shadow.
    pub walk_bytes: std::num::NonZeroUsize,
}

fn reported(mind: MindId, reason: &'static str, refusal: impl std::fmt::Display) -> TierRefusal {
    TierRefusal { tier: TIER, mind, reason, native: Native::Reported(refusal.to_string()) }
}

fn bounded_tile(requested: std::num::NonZeroU32, ubatch: u32) -> Option<std::num::NonZeroU32> {
    std::num::NonZeroU32::new(ubatch).map(|limit| limit.min(requested))
}

#[test]
fn elastic_walk_never_exceeds_the_native_tile() {
    let rows = |n: u32| std::num::NonZeroU32::MIN.saturating_add(n - 1);
    assert_eq!(bounded_tile(rows(511), 256), Some(rows(256)));
    assert_eq!(bounded_tile(rows(255), 256), Some(rows(255)));
    assert_eq!(bounded_tile(rows(511), 0), None);
    assert_eq!(bounded_tile(rows(511), 512), Some(rows(511)));
}

impl UnifiedTier<'_, '_> {
    /// One native graph per tile. Use the same bound when pricing and when the
    /// elastic grant changes. An explicit tile replaces the fork's ubatch.
    pub fn learning_tile(&self, mind: MindId, requested: std::num::NonZeroU32) -> Result<std::num::NonZeroU32, TierRefusal> {
        bounded_tile(requested, self.ctx.n_ubatch()).ok_or_else(|| refused(mind, "a context with no ubatch learns nothing"))
    }

    /// Read the same restoration and accounting errors that begin checks, before switching minds or prefilling.
    pub fn learning_blocker(&self) -> Option<&llama::LearnRefusal> {
        self.ctx.learning_blocker()
    }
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

    fn measure(&mut self, mind: MindId, shadow: &Shadow, walk: continuum_persona_engine::residency::WalkMeasure) -> Result<(Vec<MemoryRow>, Vec<MemoryRow>), TierRefusal> {
        self.settle()?;
        let rows = walk.lesson;
        let tile = walk.tile;
        if self.learning_tile(mind, tile)? != tile || tile > rows.reply() {
            return Err(refused(mind, "the requested tile exceeds the reply or the context ubatch"));
        }
        let mut learner = Learner::new(self.ctx);
        let measured = learner.cost(shadow, llama::WalkGeometry { tile, reply: rows.reply(), lesson: rows.whole(), host_bytes: walk.host_bytes }).map_err(|refusal| reported(mind, "the engine could not price her shadow learning", refusal))?;
        Ok((measured.optimizer, measured.workspace))
    }

    fn measure_in_place(&mut self, mind: MindId, shadow: &Shadow, rows: continuum_persona_engine::residency::LessonRows) -> Result<(Vec<MemoryRow>, Vec<MemoryRow>), TierRefusal> {
        self.settle()?;
        let measured = Learner::new(self.ctx).in_place_cost(shadow, rows.reply(), rows.whole()).map_err(|refusal| reported(mind, "the engine could not price her in-place step", refusal))?;
        Ok((measured.optimizer, measured.workspace))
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
        let mut learner = Learner::new(self.ctx);
        // A new optimizer would keep the failed workspace alive. Retry native recovery
        // here too, in case the previous release could not restore the scheduler.
        if !recover_workspace(&mut learner) {
            return Err(lease);
        }
        learner.retain_shadow(&shadow.adapter, lease)
    }

    fn release(&mut self, mind: MindId, shadow: &Shadow) -> Result<Box<dyn OptimizerLease>, TierRefusal> {
        if self.training.as_ref().is_some_and(|training| std::ptr::eq(Arc::as_ptr(training), shadow)) {
            self.settle()?;
            self.ctx.clear_loras().map_err(|message| reported(mind, "the engine could not take her shadow off", message))?;
            self.training = None;
        }
        let mut learner = Learner::new(self.ctx);
        let lease = learner.release_shadow(&shadow.adapter).map_err(|refusal| reported(mind, "the engine kept her shadow's optimizer", refusal))?;
        // The optimizer is already gone. A pending workspace recovery must never make
        // the driver retry this shadow's release or charge its lease a second time.
        recover_workspace(&mut learner);
        Ok(lease)
    }

    fn learn(&mut self, shadow: &Shadow, reply: &LearnReply, admission: Box<dyn ReplyAdmission>, go_on: &mut dyn FnMut() -> bool) -> Result<Finished, (TierRefusal, Box<dyn ReplyAdmission>)> {
        let mind = reply.mind;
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
        if let Err(untiled) = run.tile(reply.tile, reply.walk_bytes) {
            continuum_base::probe!(class = "learning.reply.untiled", mind = ?mind, tile = reply.tile.get(), refusal = %untiled,
                "native code refused the reply's tiles: it drains and restores, nothing learned");
            run.drain();
        }
        loop {
            if !go_on() {
                run.drain();
            }
            match run.step() {
                Ok(Progress::More) => {}
                // Done, or a refusal: finish says which, and quarantines an unconfirmed restoration.
                Ok(Progress::Done) | Err(_) => break,
            }
        }
        Ok(run.finish())
    }
}

/// Only the learner can prove all optimizer references gone and restore serving's
/// scheduler. The stream owner still retires the failed lesson. No step is credited.
fn recover_workspace(learner: &mut Learner<'_, '_>) -> bool {
    match learner.recover() {
        Ok(None) => true,
        Ok(Some(recovered)) => {
            let seq = recovered.seq;
            drop(recovered.admission);
            continuum_base::probe!(class = "learning.workspace.recovered", seq, "native workspace released after quarantine");
            true
        }
        Err(reason) => {
            continuum_base::probe!(class = "learning.workspace.recovery_pending", why = %reason, "keeping the failed workspace under admission");
            false
        }
    }
}
