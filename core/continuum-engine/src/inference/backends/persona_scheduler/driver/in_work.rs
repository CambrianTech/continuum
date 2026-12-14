//! InWork, her unit's learning part (MIND-PARTS §8c, "Her shadow is a part of her unit"): her own prefill learns into
//! her shadow as she serves, with nothing asked of a trainer. Her shadow is grown at her first prefill on the Core from
//! the engine's `InWorkPolicy` (her genome's policy owner), and its optimizer state is a gene block in this core's live
//! directory. A step labels at most one ubatch of her newest rows, and the pace (`pace.rs`) sets the share from
//! measured time. Learning never asks for memory and is never refused for it: the compute a tile grows is the
//! engine's like serving's, and memory pressure is the block layer's to answer by paging (IN-PROCESS-LEARNING.md,
//! "never refused").

use std::num::NonZeroU32;
use std::sync::Arc;
use std::time::Duration;

use continuum_persona_engine::persona::{MindId, PersonaId};
use llama::{FreshGeometry, Shadow, Walk};

use super::Driver;
use crate::inference::learning::InWorkPolicy;
use super::super::preserve::{Generation, PreservedShadow};

pub(super) mod kept;
mod pace;

/// Her learning slot in her unit: her shadow's growth this run, and the pair a stop last kept for her (her preserved
/// entry's), which her shadow grows from and which a stop that writes no new pair names again.
#[derive(Default)]
pub(crate) struct InWork {
    kept: Option<PreservedShadow>,
    now: Growth,
}

impl InWork {
    /// A mind resumed from her preserved entry: her shadow grows from `kept` when she has one.
    pub(super) fn resumed(kept: Option<PreservedShadow>) -> Self {
        Self { kept, now: Growth::default() }
    }
}

/// Her shadow this run.
enum Growth {
    /// Not grown yet: grown at her next prefill on the Core when the engine has a policy, at the policy's rank halved
    /// `shrink` times (never below 1). A growth that fails is said and tried again at her next prefill one step smaller:
    /// her learning fits what the engine can hold, and is never switched off.
    Ungrown { shrink: u32 },
    /// Her shadow, her pace within its row bound, the optimizer steps last said, and the steps her kept pair holds
    /// (written at a commit, so a stop writes a pair only for steps since).
    Learning { shadow: Arc<Shadow>, pace: pace::LearnPace, said: u64, kept: u64 },
}

impl Default for Growth {
    fn default() -> Self {
        Self::Ungrown { shrink: 0 }
    }
}

/// Why her shadow was not grown.
#[derive(Debug)]
enum Ungrowable {
    Write(llama::LearnRefusal),
    Load(llama::LearnRefusal),
    /// The engine's batch is empty or holds more positions than a lesson's rows count.
    Unaddressable,
    /// The context already holds a shadow under her adapter's key.
    Retained,
}

/// Why her kept pair could not be resumed: she grows a fresh shadow instead.
#[derive(Debug, thiserror::Error)]
enum Unresumable {
    #[error("this engine has no preserved home to read her kept pair from")]
    Unhoused,
    #[error("her kept moments could not be copied into her block: {0}")]
    Moments(std::io::Error),
    #[error("her kept weights could not be loaded: {0}")]
    Weights(llama::LearnRefusal),
}

impl std::fmt::Display for Ungrowable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Write(refusal) => write!(f, "her fresh shadow could not be written: {refusal}"),
            Self::Load(why) => write!(f, "her fresh shadow could not be loaded: {why}"),
            Self::Unaddressable => f.write_str("the engine's batch is empty or holds more positions than a lesson's rows count"),
            Self::Retained => f.write_str("the context already holds a shadow under her adapter's key"),
        }
    }
}

/// `rank` halved `shrink` times, never below 1: her shadow shrinks to fit, it is never switched off.
fn halved(rank: u32, shrink: u32) -> u32 {
    match rank.checked_shr(shrink) {
        Some(halved) if halved > 0 => halved,
        // halved past its last bit (or by 32 or more): the smallest shadow there is
        Some(_) | None => 1,
    }
}

impl Driver<'_, '_> {
    /// What her prefill step learns, growing her shadow first if she has none: her newest rows at her pace, `None` on a
    /// step her pace skips, when the engine has no policy, or when she is not the mind bound.
    pub(super) fn in_work_learns(&mut self, persona: PersonaId) -> Option<continuum_persona_llama::Learns> {
        let policy = Arc::clone(self.in_work.as_ref()?);
        let allowed = self.lane.slack_beside(persona); // a learning step holds the Core: it fits every other mind's slack
        let her = self.engine.active_mut().filter(|her| her.id() == persona)?;
        let mind = MindId { persona, epoch: her.epoch() };
        let kept = her.parts().learning.kept.clone();
        if let Growth::Ungrown { shrink } = her.parts().learning.now {
            let rank = halved(policy.rank, shrink);
            let grown = self.grow(&policy, rank, mind, kept).and_then(|shadow| Ok((shadow, self.ceiling()?)));
            let her = self.engine.active_mut()?;
            her.parts_mut().learning.now = match grown {
                Ok((shadow, ceiling)) => {
                    continuum_base::probe!(class = "learning.in_work.grown", persona = %persona.0, ceiling = ceiling.get(),
                        "her shadow learns: her prefill trains it, at most this many rows a step");
                    Growth::Learning { shadow, pace: pace::LearnPace::within(ceiling), said: 0, kept: 0 }
                }
                Err(why) => {
                    let next = if rank > 1 { shrink + 1 } else { shrink };
                    continuum_base::probe!(class = "learning.in_work.ungrown", persona = %persona.0, reason = %why, rank, next_rank = halved(policy.rank, next),
                        "DEFECT: her shadow was not grown: tried again at her next prefill, smaller while it can be");
                    Growth::Ungrown { shrink: next }
                }
            };
        }
        match &mut self.engine.active_mut()?.parts_mut().learning.now {
            Growth::Learning { shadow, pace, .. } => pace.this_step(allowed).map(|newest| continuum_persona_llama::Learns { shadow: Arc::clone(shadow), weight: 1.0, newest }),
            Growth::Ungrown { .. } => None,
        }
    }

    /// A prefill step of hers of `rows` rows, `labelled` of them learning, took `took`: her pace follows it, and the
    /// steps her shadow committed are said when they moved.
    pub(super) fn in_work_stepped(&mut self, persona: PersonaId, rows: u32, labelled: Option<NonZeroU32>, took: Duration) {
        let Some(her) = self.engine.active_mut().filter(|her| her.id() == persona) else { return };
        let mind = MindId { persona, epoch: her.epoch() };
        let Growth::Learning { shadow, pace, said, .. } = &mut her.parts_mut().learning.now else { return };
        let Some(labelled) = labelled else {
            pace.served(rows, took);
            return;
        };
        let added = pace.learned(rows, labelled.get().min(rows), took);
        let (shadow, said_before) = (Arc::clone(shadow), *said);
        // learning's share of the Core is the lane's to keep (its background class): what this step added is charged there
        self.lane.learned_in_work(added);
        match self.engine.shadow_committed(mind, &shadow) {
            Ok(steps) if steps > said_before => {
                if let Some(Growth::Learning { said, .. }) = self.engine.active_mut().map(|her| &mut her.parts_mut().learning.now) {
                    *said = steps;
                }
                continuum_base::probe!(class = "learning.in_work.committed", persona = %persona.0, steps, rows, labelled = labelled.get(),
                    took_ms = took.as_millis() as u64, "her prefill committed optimizer steps into her shadow as she served");
                self.keep_at_commit(persona, &shadow, steps);
            }
            Ok(_) => {}
            Err(refusal) => continuum_base::probe!(class = "learning.committed_unread", persona = %persona.0, refusal = %refusal,
                "her shadow's committed steps could not be read"),
        }
    }

    /// Her optimizer's block while this core runs: in its live directory, reclaimed with it.
    fn block_path(&self, persona: PersonaId) -> std::path::PathBuf {
        self.live.join(format!("{}.in-work.opt", persona.0))
    }

    /// Her shadow, retained on the context: grown from `kept`, the pair her preserved entry names, when she has one (her
    /// weights read from it, her block copied from it and restored), fresh otherwise. A kept pair that cannot be read
    /// (unreadable files, or no preserved home to read them from) is said and she grows a fresh one: what she learned
    /// before is lost, her learning is not.
    fn grow(&mut self, policy: &InWorkPolicy, rank: u32, mind: MindId, kept: Option<PreservedShadow>) -> Result<Arc<Shadow>, Ungrowable> {
        let persona = mind.persona;
        let block = self.block_path(persona);
        let resumed = match kept {
            Some(pair) => match self.resume_kept(persona, &block, pair) {
                Ok(resumed) => Some(resumed),
                Err(why) => {
                    continuum_base::probe!(class = "learning.in_work.kept_unreadable", persona = %persona.0, why = %why,
                        "her kept shadow could not be read: she grows a fresh one and learns from here");
                    None
                }
            },
            None => None,
        };
        let (adapter, gene) = match resumed {
            Some(resumed) => resumed,
            None => {
                let geometry = FreshGeometry { rank, alpha: policy.alpha, targets: &policy.targets, seed: persona.0.as_u128() as u32, top_layers: policy.top_layers }; // as u32: 32 bits of her id seed her shadow
                // written where only this core reads it, loaded, and removed: her shadow lives in memory and her gene block
                let path = self.live.join(format!("{}.in-work.gguf", persona.0));
                self.model.write_fresh_shadow(&path, &geometry).map_err(Ungrowable::Write)?;
                let loaded = self.model.load_shadow(&path);
                if let Err(kept) = std::fs::remove_file(&path) {
                    continuum_base::probe!(class = "learning.shadow_file.kept", path = %path.display(), error = %kept, "her fresh shadow's scratch file stays in the live directory");
                }
                (loaded.map_err(Ungrowable::Load)?, continuum_persona_llama::GeneBlock::fresh(&block))
            }
        };
        let gene: Box<dyn llama::OptimizerStorage> = Box::new(gene);
        let shadow = Arc::new(Shadow { adapter: Arc::new(adapter), optimizer: policy.optimizer, recompute: true, walk: Walk::default(), storage: Some(Box::new(std::sync::Mutex::new(gene))) });
        // the context holds her adapter while native code's optimizer names it, whatever becomes of her unit
        self.engine.retain_shadow(&shadow, Box::new(InPlace)).map_err(|_| Ungrowable::Retained)?;
        Ok(shadow)
    }

    /// Her shadow from the pair her last stop kept: her weights loaded, her moments copied into her block and restored.
    fn resume_kept(&self, persona: PersonaId, block: &std::path::Path, pair: PreservedShadow) -> Result<(llama::LoraAdapter, continuum_persona_llama::GeneBlock), Unresumable> {
        let store = self.store.as_ref().ok_or(Unresumable::Unhoused)?;
        let (weights, moments) = (store.dir().join(pair.adapter), store.dir().join(pair.optimizer));
        std::fs::copy(&moments, block).map_err(Unresumable::Moments)?;
        let adapter = self.model.load_shadow(&weights).map_err(Unresumable::Weights)?;
        continuum_base::probe!(class = "learning.in_work.restored", persona = %persona.0, adapter = %weights.display(),
            "her shadow resumes from the pair her last stop kept: her weights and her moments of one generation");
        Ok((adapter, continuum_persona_llama::GeneBlock::restore(block)))
    }

    /// The pair her entry names at a stop of `generation`: a shadow that committed a step this run is written as a new
    /// pair in `home`; any other keeps the pair she had. A pair that could not be written is said, and she keeps the pair
    /// she had: her weights and her moments are never of two generations, and her blocks are preserved either way.
    pub(super) fn keep_in_work(&self, persona: PersonaId, learning: InWork, home: &std::path::Path, generation: Generation) -> Option<PreservedShadow> {
        // only a shadow that committed a step has learned anything: one grown and never stepped (unpriced, or no step
        // yet, so her block was never mapped) has nothing newer than the pair she had
        let shadow = match learning.now {
            Growth::Learning { shadow, said, kept, .. } if said > kept => shadow,
            Growth::Learning { .. } | Growth::Ungrown { .. } => return learning.kept,
        };
        let flush = || flushed(&shadow);
        match kept::write(home, persona.0, generation, &shadow.adapter, &self.block_path(persona), flush) {
            Ok(pair) => {
                continuum_base::probe!(class = "learning.in_work.kept", persona = %persona.0, generation = generation.number(), "her shadow was kept with her: her next start resumes it");
                Some(pair)
            }
            Err(why) => {
                continuum_base::probe!(class = "learning.in_work.unkept", persona = %persona.0, why = %why, kept_before = learning.kept.is_some(),
                    "her shadow's pair was not written at this stop: her entry names the pair she had, if any");
                learning.kept
            }
        }
    }

    /// Her pair at a commit, written and published at once: a crash loses only the steps since, never pairs her weights
    /// with another generation's moments (Codex, 2026-12-14; failpoints in `preserve.rs`). A pair not kept here is said,
    /// and her stop writes it with her blocks.
    fn keep_at_commit(&mut self, persona: PersonaId, shadow: &Shadow, steps: u64) {
        let Some(store) = self.store.as_ref() else { return }; // no preserved home: her stop says so
        let started = std::time::Instant::now();
        let pair = match kept::write(store.dir(), persona.0, Generation::fresh(), &shadow.adapter, &self.block_path(persona), || flushed(shadow)) {
            Ok(pair) => pair,
            Err(why) => {
                continuum_base::probe!(class = "learning.in_work.commit_unkept", persona = %persona.0, steps, why = %why, "her pair was not written at this commit: her stop writes it");
                return;
            }
        };
        let served = super::super::preserve::ServedModel { model: self.model_id.clone() };
        let Some(store) = self.store.as_mut() else { return };
        match store.keep_shadow(&served, persona.0, &pair) {
            Ok(unremoved) => {
                if let Some(her) = self.engine.active_mut().filter(|her| her.id() == persona) {
                    let learning = &mut her.parts_mut().learning;
                    learning.kept = Some(pair);
                    if let Growth::Learning { kept, .. } = &mut learning.now {
                        *kept = steps;
                    }
                }
                continuum_base::probe!(class = "learning.in_work.commit_kept", persona = %persona.0, steps, took_ms = started.elapsed().as_millis() as u64,
                    unremoved = unremoved.len() as u64, "her pair was published at this commit: a crash resumes these steps");
            }
            Err(why) => continuum_base::probe!(class = "learning.in_work.commit_unpublished", persona = %persona.0, steps, why = %why,
                "her pair was written but not named: the next publish sweeps it, her stop writes her pair"),
        }
    }

    /// The most rows a step of hers labels: one ubatch, the engine's own step. Never memory: her pace sets the share.
    fn ceiling(&self) -> Result<NonZeroU32, Ungrowable> {
        u32::try_from(self.batch.get()).ok().and_then(NonZeroU32::new).ok_or(Ungrowable::Unaddressable)
    }
}

/// Her optimizer's block flushed to its file, so a copy of it is her moments as committed.
fn flushed(shadow: &Shadow) -> std::io::Result<()> {
    match &shadow.storage {
        Some(storage) => storage.lock().map_err(|_| std::io::Error::other("her optimizer's storage lock was poisoned"))?.flush(),
        None => Ok(()),
    }
}

/// The lease her shadow is retained under. Learning in place reserves nothing and is refused nothing: her optimizer's
/// moments are her gene block (host, file-backed), and the compute her tile grows is the engine's like serving's,
/// counted by the board's re-read of what the Core holds. Pressure is the block layer's to answer by paging.
struct InPlace;

impl llama::OptimizerLease for InPlace {
    fn admit(&self, slot: llama::Slot, bytes: u64) -> bool {
        continuum_base::probe!(class = "learning.in_work.admitted", slot = ?slot, bytes, "learning in place grew native memory: admitted, never reserved");
        true
    }

    fn release(&self, _slot: llama::Slot, _bytes: u64) {}
}
