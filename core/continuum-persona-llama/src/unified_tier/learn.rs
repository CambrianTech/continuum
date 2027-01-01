//! The tier's learning in place (IN-PROCESS-LEARNING.md, L2): the bound mind learns a reply into a
//! shadow on her own stream, through the llama crate's [`Learner`]. A reply is begun, then worked a unit at a
//! time: between two units it stays open on the tier, which serves every other mind, and she may be moved out and
//! bound back. A drain makes its remaining units only restore her served tail and keeps what committed.
//!
//! Native code trains (and measures) only a shadow attached at a non-zero scale (`opt_untrainable`).
//! Attaching and detaching are the caller's: it holds the shadow until a detach is confirmed, so the
//! context never references a freed adapter (Codex on L2). The stream keeps the served genes. Only labelled rows
//! receive the selected shadow. A parked walk carries its mixture to whichever stream resumes it.

use std::num::NonZeroU32;
use std::path::Path;
use std::sync::Arc;

use continuum_persona_engine::persona::MindId;
use continuum_persona_engine::residency::{Execute, Learns, LessonRows, Native, Price, TierRefusal, Unit};
use llama::{Demoted, Finished, Label, LearnRun, Learner, MemoryRow, OptimizerLease, Progress, Reply, ReplyAdmission, Shadow};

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

#[derive(Debug, PartialEq)]
enum Parent<T> {
    Private,
    Replaces(T, f32),
}

// Only fresh writers mint ids and every descendant carries the same one. A
// legacy served gene cannot descend from a newly minted shadow. A legacy
// shadow, on the other hand, cannot tell us what it would replace.
fn parent_in<T>(source: Option<uuid::Uuid>, route: impl Iterator<Item = (Option<uuid::Uuid>, T, f32)>) -> Result<Parent<T>, &'static str> {
    let source = source.ok_or("the learning shadow has no verified lineage")?;
    let mut parent = Parent::Private;
    for (key, handle, scale) in route {
        if key != Some(source) {
            continue;
        }
        if matches!(parent, Parent::Replaces(..)) {
            return Err("the mixture names the same lineage twice");
        }
        if !scale.is_finite() || scale == 0.0 {
            return Err("the parent has no active scale");
        }
        parent = Parent::Replaces(handle, scale);
    }
    Ok(parent)
}

impl super::Learns {
    /// Check before splitting a served chunk or charging its rows to learning.
    pub fn check_route(shadow: &Shadow, genes: &super::Genes) -> Result<(), &'static str> {
        parent_in(shadow.adapter.lineage(), genes.iter().map(|(gene, scale)| (gene.lineage(), (), *scale))).map(|_| ())
    }
}

impl UnifiedTier<'_, '_> {
    /// Shared by walk measurement, walk execution and learning during ordinary prefill.
    pub(super) fn apply_shadow(&mut self, mind: MindId, shadow: &Shadow, genes: &super::Genes) -> Result<(), TierRefusal> {
        let route = genes.iter().map(|(gene, scale)| (gene.lineage(), gene, *scale));
        let parent = parent_in(shadow.adapter.lineage(), route).map_err(|why| refused(mind, why))?;
        let (replacement, scale) = match parent {
            Parent::Replaces(gene, scale) => (Some(Arc::clone(gene)), scale),
            Parent::Private => (None, 1.0),
        };
        self.training = None;
        self.ctx.set_loras(&[(shadow.adapter.as_ref(), scale)]).map_err(|message| reported(mind, "the engine refused the shadow", message))?;
        self.replacement = replacement;
        Ok(())
    }
}

impl Learns for UnifiedTier<'_, '_> {
    type Shadow = Shadow;
    type Mixture = super::Genes;
    type Lease = Box<dyn OptimizerLease>;
    type Reply = LearnReply;
    type Admission = Box<dyn ReplyAdmission>;
    type Learned = Finished;
    type Row = MemoryRow;
    type Demoted = Demoted;

    fn attach(&mut self, mind: MindId, shadow: &Shadow, mixture: &super::Genes) -> Result<(), TierRefusal> {
        self.settle()?;
        let stream = self.stream_of(mind).ok_or_else(|| refused(mind, "not bound"))?;
        self.wear(mind, stream, mixture)?;
        self.apply_shadow(mind, shadow, mixture)
    }

    fn detach(&mut self, mind: MindId) -> Result<(), TierRefusal> {
        self.settle()?;
        self.training = None;
        self.replacement = None;
        self.ctx.clear_loras().map_err(|message| reported(mind, "the engine could not take the shadow off", message))
    }

    fn measure(&mut self, mind: MindId, shadow: &Shadow, rows: LessonRows, tile: NonZeroU32) -> Result<Price<MemoryRow>, TierRefusal> {
        self.settle()?;
        // a unit of the walk is one step of the context, so its tile is one ubatch at most
        let step = NonZeroU32::new(self.ctx.n_ubatch()).ok_or_else(|| refused(mind, "a context with no ubatch learns nothing"))?;
        let tile = tile.min(step).min(rows.reply());
        let seq = self.stream_of(mind).ok_or_else(|| refused(mind, "not bound"))?.seq();
        let measured = Learner::new(self.ctx).replacing(self.replacement.as_deref()).cost(shadow, llama::WalkGeometry { seq, tile, reply: rows.reply(), lesson: rows.whole() }).map_err(|refusal| reported(mind, "the engine could not price her shadow learning", refusal))?;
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
        if self.training.as_ref().is_some_and(|training| std::ptr::eq(Arc::as_ptr(&training.0), shadow)) {
            self.settle()?;
            self.ctx.clear_loras().map_err(|message| reported(mind, "the engine could not take her shadow off", message))?;
            self.training = None;
            self.replacement = None;
        }
        Learner::new(self.ctx).release_shadow(&shadow.adapter).map_err(|refusal| reported(mind, "the engine kept her shadow's optimizer", refusal))
    }

    fn learn_begin(&mut self, shadow: &Shadow, reply: &LearnReply, admission: Box<dyn ReplyAdmission>) -> Result<(), (TierRefusal, Box<dyn ReplyAdmission>)> {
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
        let Some(genes) = self.worn(stream).and_then(|set| set.as_ref().map(Arc::clone)) else {
            return Err((refused(mind, "the lesson has no applied mixture"), admission));
        };
        let native = Reply { seq: stream.seq(), n_cached: reply.n_cached, tokens: &reply.tokens, labels: &reply.labels, restore: &reply.restore };
        let mut learner = Learner::new(self.ctx).replacing(self.replacement.as_deref());
        let mut run = learner.begin(shadow, admission, &native).map_err(|refused| (reported(mind, "the reply did not begin", refused.refusal), refused.admission))?;
        // a reply native code cannot tile learns nothing and is said: drained, it only restores her served tail
        if let Err(untiled) = run.tile(&mut learner, reply.tile) {
            continuum_base::probe!(class = "learning.reply.untiled", mind = ?mind, tile = reply.tile.get(), refusal = %untiled,
                "native code refused the reply's tiles: it drains and restores, nothing learned");
            run.drain(&mut learner);
        }
        self.learning = Some(Open { mind, run, genes });
        Ok(())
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
        // observed at Kernels, a unit's graph runs a kernel at a time, as a turn's timed step does: which ops a
        // training tile's device time goes to (the M5, 2026-12-26: 512 rows decode in 1.6 s and train in 10 to 15 s)
        let profiled = self.observe.latest().is_some_and(|switch| *switch.value == continuum_sage::component::Observe::Kernels);
        if profiled {
            self.ctx.profile_next_graph();
        }
        let mut learner = Learner::new(self.ctx);
        match open.run.step(&mut learner) {
            Ok(Progress::More) => {
                let (decoded, trained) = learner.last_unit();
                if profiled {
                    super::Profiled { mind, work: "learn", nth_after_bind: None, minds: 1, tokens: u64::from(decoded), from: u64::from(trained) }.say(self.ctx);
                }
                self.learning = Some(open);
                Ok(Unit::More { decoded, trained })
            }
            // Done, or a refusal: finish says which, and quarantines an unconfirmed restoration.
            Ok(Progress::Done) | Err(_) => Ok(Unit::Finished(open.run.finish(&mut learner))),
        }
    }

    fn learn_widest(&mut self, rows: NonZeroU32) -> bool {
        self.learning.is_some() && Learner::new(self.ctx).widest(rows)
    }

    fn learn_cancel(&mut self) -> Option<Finished> {
        let open = self.learning.take()?;
        Some(open.run.finish(&mut Learner::new(self.ctx)))
    }

    fn learning(&self) -> Option<MindId> {
        self.learning.as_ref().map(|open| open.mind)
    }
}

impl Open {
    pub(super) fn genes_for(&self, owner: MindId) -> Option<super::Genes> {
        (self.mind == owner).then(|| Arc::clone(&self.genes))
    }
}

/// A reply open on the tier's context between two of its units: whose it is, and its run, lent the context per unit.
pub(super) struct Open {
    mind: MindId,
    run: LearnRun,
    genes: super::Genes,
}

#[cfg(test)]
mod route_tests {
    use super::{parent_in, Parent};

    #[test]
    fn replacement_follows_lineage_and_signed_scale_across_generations_and_permutations() {
        let p = Some(uuid::Uuid::from_u128(1));
        let b = Some(uuid::Uuid::from_u128(2));
        let mut route = [(p, 3, -0.25), (b, 4, 0.75)];
        for _ in 0..2 {
            assert_eq!(parent_in(p, route.into_iter()), Ok(Parent::Replaces(3, -0.25)));
            assert_eq!(parent_in(Some(uuid::Uuid::from_u128(3)), route.into_iter()), Ok(Parent::Private));
            assert!(parent_in(None, route.into_iter()).is_err());
            route.reverse();
        }
    }

    #[test]
    fn uncertain_or_inactive_parent_cannot_be_applied_twice() {
        let p = Some(uuid::Uuid::from_u128(1));
        for scale in [0.0, f32::NAN, f32::INFINITY] {
            assert!(parent_in(p, [(p, 1, scale)].into_iter()).is_err());
        }
        assert!(parent_in(p, [(p, 1, 0.2), (p, 2, 0.3)].into_iter()).is_err());
        assert_eq!(parent_in(p, [(None, 1, 1.0)].into_iter()), Ok(Parent::Private));
    }
}
