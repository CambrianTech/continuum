//! InWork, her unit's learning part (MIND-PARTS §8c, "Her shadow is a part of her unit"): her own prefill learns into
//! her shadow as she serves, with nothing asked of a trainer. Her shadow is grown at her first prefill on the Core from
//! the engine's `InWorkPolicy` (her genome's policy owner), and its optimizer state is a gene block in this core's live
//! directory. How many of a step's rows learn is bounded before anything allocates: at growth her rows are priced with
//! the walk's cost, and she labels at most the most rows whose tile needs no growth of the compute the engine already
//! holds. Within that, the pace (`pace.rs`) sets the share from measured time.

use std::num::NonZeroU32;
use std::sync::Arc;
use std::time::Duration;

use continuum_persona_engine::persona::{MindId, PersonaId};
use continuum_persona_engine::residency::LessonRows;
use llama::{FreshGeometry, MemoryRole, Shadow, Walk};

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
        Self { kept, now: Growth::Ungrown }
    }
}

/// Her shadow this run.
#[derive(Default)]
enum Growth {
    /// Not grown yet: grown at her first prefill on the Core when the engine has a policy.
    #[default]
    Ungrown,
    /// Her shadow, her pace within its row bound, and the optimizer steps last said.
    Learning { shadow: Arc<Shadow>, pace: pace::LearnPace, said: u64 },
    /// Her shadow, grown, while not one of her rows learns within the compute the engine holds now (right after a
    /// start it holds none): priced again at her next prefill, never refused for good.
    Unpriced { shadow: Arc<Shadow> },
    /// Her shadow could not be grown, or not one row of hers learns within what the engine holds: said once, and
    /// not tried again while this engine runs.
    Refused,
}

/// Why her shadow was not grown.
#[derive(Debug)]
enum Ungrowable {
    Write(llama::LearnRefusal),
    Load(llama::LearnRefusal),
    Engine(continuum_persona_engine::residency::TierRefusal),
    /// Not one row's tile fits in the compute the engine holds.
    NoRowWithin { held: u64, one_row: u64 },
    /// The context holds no position to price a lesson at.
    NoContext,
    /// The context or the batch holds more positions than a lesson's rows count.
    Unaddressable,
    /// The context already holds a shadow under her adapter's key.
    Retained,
    /// Her kept pair could not be read or copied: its files are left as they are.
    Kept(std::io::Error),
    /// Her entry names a kept pair, and this engine has no preserved home to read it from.
    Unhoused,
}

impl std::fmt::Display for Ungrowable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Write(refusal) => write!(f, "her fresh shadow could not be written: {refusal}"),
            Self::Load(why) => write!(f, "her fresh shadow could not be loaded: {why}"),
            Self::Engine(refusal) => write!(f, "the engine could not price her shadow: {refusal}"),
            Self::NoRowWithin { held, one_row } => write!(f, "one labelled row needs {one_row} bytes of compute, the engine holds {held}: learning would grow it"),
            Self::NoContext => f.write_str("the context holds no position to price a lesson at"),
            Self::Unaddressable => f.write_str("the context or the batch holds more positions than a lesson's rows count"),
            Self::Retained => f.write_str("the context already holds a shadow under her adapter's key"),
            Self::Kept(why) => write!(f, "her kept shadow could not be read: {why}"),
            Self::Unhoused => f.write_str("her entry names a kept shadow, and this engine has no preserved home"),
        }
    }
}

impl Driver<'_, '_> {
    /// What her prefill step learns, growing her shadow first if she has none: her newest rows at her pace, `None` on a
    /// step her pace skips, when the engine has no policy, or when she is not the mind bound.
    pub(super) fn in_work_learns(&mut self, persona: PersonaId) -> Option<continuum_persona_llama::Learns> {
        let policy = Arc::clone(self.in_work.as_ref()?);
        let her = self.engine.active_mut().filter(|her| her.id() == persona)?;
        let mind = MindId { persona, epoch: her.epoch() };
        let kept = her.parts().learning.kept.clone();
        let unpriced = match &her.parts().learning.now {
            Growth::Ungrown => match self.grow(&policy, mind, kept) {
                Ok(shadow) => Some(shadow),
                Err(why) => {
                    self.engine.active_mut()?.parts_mut().learning.now = Growth::Refused;
                    continuum_base::probe!(class = "learning.in_work.refused", persona = %persona.0, reason = %why,
                        "her shadow was not grown: she serves without learning while this engine runs");
                    None
                }
            },
            Growth::Unpriced { shadow } => Some(Arc::clone(shadow)),
            Growth::Learning { .. } | Growth::Refused => None,
        };
        if let Some(shadow) = unpriced {
            let priced = self.priced(mind, &shadow);
            self.engine.active_mut()?.parts_mut().learning.now = match priced {
                Ok(ceiling) => {
                    continuum_base::probe!(class = "learning.in_work.grown", persona = %persona.0, ceiling = ceiling.get(),
                        "her shadow learns: her prefill trains it, at most this many rows a step");
                    Growth::Learning { shadow, pace: pace::LearnPace::within(ceiling), said: 0 }
                }
                Err(Ungrowable::NoRowWithin { held, one_row }) => {
                    continuum_base::probe!(class = "learning.in_work.unpriced", persona = %persona.0, held, one_row,
                        "not one of her rows learns within the compute the engine holds now: priced again at her next prefill");
                    Growth::Unpriced { shadow }
                }
                Err(why) => {
                    continuum_base::probe!(class = "learning.in_work.refused", persona = %persona.0, reason = %why,
                        "her shadow could not be priced: she serves without learning while this engine runs");
                    Growth::Refused
                }
            };
        }
        match &mut self.engine.active_mut()?.parts_mut().learning.now {
            Growth::Learning { shadow, pace, .. } => pace.this_step().map(|newest| continuum_persona_llama::Learns { shadow: Arc::clone(shadow), weight: 1.0, newest }),
            Growth::Ungrown | Growth::Unpriced { .. } | Growth::Refused => None,
        }
    }

    /// A prefill step of hers of `rows` rows, `labelled` of them learning, took `took`: her pace follows it, and the
    /// steps her shadow committed are said when they moved.
    pub(super) fn in_work_stepped(&mut self, persona: PersonaId, rows: u32, labelled: Option<NonZeroU32>, took: Duration) {
        let Some(her) = self.engine.active_mut().filter(|her| her.id() == persona) else { return };
        let mind = MindId { persona, epoch: her.epoch() };
        let Growth::Learning { shadow, pace, said } = &mut her.parts_mut().learning.now else { return };
        let Some(labelled) = labelled else {
            pace.served(rows, took);
            return;
        };
        pace.learned(rows, labelled.get().min(rows), took);
        let (shadow, said_before) = (Arc::clone(shadow), *said);
        match self.engine.shadow_committed(mind, &shadow) {
            Ok(steps) if steps > said_before => {
                if let Some(Growth::Learning { said, .. }) = self.engine.active_mut().map(|her| &mut her.parts_mut().learning.now) {
                    *said = steps;
                }
                continuum_base::probe!(class = "learning.in_work.committed", persona = %persona.0, steps, rows, labelled = labelled.get(),
                    took_ms = took.as_millis() as u64, "her prefill committed optimizer steps into her shadow as she served");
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
    /// weights read from it, her block copied from it and restored), fresh otherwise.
    fn grow(&mut self, policy: &InWorkPolicy, mind: MindId, kept: Option<PreservedShadow>) -> Result<Arc<Shadow>, Ungrowable> {
        let persona = mind.persona;
        let block = self.block_path(persona);
        let pair = match (kept, self.store.as_ref()) {
            (Some(pair), Some(store)) => Some((store.dir().join(pair.adapter), store.dir().join(pair.optimizer))),
            (Some(_), None) => return Err(Ungrowable::Unhoused),
            (None, _) => None,
        };
        let (adapter, gene) = match pair {
            Some((weights, moments)) => {
                std::fs::copy(&moments, &block).map_err(Ungrowable::Kept)?;
                let adapter = self.model.load_shadow(&weights).map_err(Ungrowable::Load)?;
                continuum_base::probe!(class = "learning.in_work.restored", persona = %persona.0, adapter = %weights.display(),
                    "her shadow resumes from the pair her last stop kept: her weights and her moments of one generation");
                (adapter, continuum_persona_llama::GeneBlock::restore(&block))
            }
            None => {
                let geometry = FreshGeometry { rank: policy.rank, alpha: policy.alpha, targets: &policy.targets, seed: persona.0.as_u128() as u32, top_layers: policy.top_layers }; // as u32: 32 bits of her id seed her shadow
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

    /// The pair her entry names at a stop of `generation`: a shadow that committed a step this run is written as a new
    /// pair in `home`; any other keeps the pair she had. A pair that could not be written is said, and she keeps the pair
    /// she had: her weights and her moments are never of two generations, and her blocks are preserved either way.
    pub(super) fn keep_in_work(&self, persona: PersonaId, learning: InWork, home: &std::path::Path, generation: Generation) -> Option<PreservedShadow> {
        // only a shadow that committed a step has learned anything: one grown and never stepped (unpriced, or no step
        // yet, so her block was never mapped) has nothing newer than the pair she had
        let shadow = match learning.now {
            Growth::Learning { shadow, said, .. } if said > 0 => shadow,
            Growth::Learning { .. } | Growth::Unpriced { .. } | Growth::Ungrown | Growth::Refused => return learning.kept,
        };
        let flush = || match &shadow.storage {
            Some(storage) => storage.lock().map_err(|_| std::io::Error::other("her optimizer's storage lock was poisoned"))?.flush(),
            None => Ok(()),
        };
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

    /// The most rows a step of hers may label without growing the compute the engine holds.
    fn priced(&mut self, mind: MindId, shadow: &Shadow) -> Result<NonZeroU32, Ungrowable> {
        let ceiling = self.row_ceiling(mind, shadow);
        // off the context whatever the pricing said: her next step selects it on her labelled rows only
        let detached = self.engine.detach_shadow(mind).map_err(Ungrowable::Engine);
        let ceiling = ceiling?;
        detached?;
        Ok(ceiling)
    }

    /// The most rows, halving from one ubatch, whose tile needs no growth of the device compute the engine holds,
    /// priced against a lesson the whole context long (her attention reads at most that).
    fn row_ceiling(&mut self, mind: MindId, shadow: &Shadow) -> Result<NonZeroU32, Ungrowable> {
        self.engine.attach_shadow(mind, shadow).map_err(Ungrowable::Engine)?;
        let whole = u32::try_from(self.capacity.tokens()).map_err(|_| Ungrowable::Unaddressable).and_then(|whole| NonZeroU32::new(whole).ok_or(Ungrowable::NoContext))?;
        let mut rows = u32::try_from(self.batch.get()).map_err(|_| Ungrowable::Unaddressable).and_then(|rows| NonZeroU32::new(rows).ok_or(Ungrowable::NoContext))?;
        loop {
            let lesson = LessonRows::new(rows.min(whole), whole).ok_or(Ungrowable::NoContext)?;
            let (_, workspace) = self.engine.measure_in_place(mind, shadow, lesson).map_err(Ungrowable::Engine)?;
            let device = |role: MemoryRole| workspace.iter().filter(|row| row.role == role && !row.host).map(|row| row.bytes).sum::<u64>();
            if device(MemoryRole::SharedComputeGrowth) == 0 {
                return Ok(rows);
            }
            match NonZeroU32::new(rows.get() / 2) {
                Some(fewer) => rows = fewer,
                None => return Err(Ungrowable::NoRowWithin { held: device(MemoryRole::SharedComputeHeld), one_row: device(MemoryRole::SharedComputeRequired) }),
            }
        }
    }
}

/// The lease her shadow is retained under. Learning in place asks nothing of it: her optimizer's moments are her gene
/// block (host, file-backed) and her rows run in the compute serving already holds, bounded before growth
/// (`row_ceiling`), so native code never asks to admit a byte, and the board's re-read of what the Core holds counts
/// the rest. An ask that does arrive is refused by name.
struct InPlace;

impl llama::OptimizerLease for InPlace {
    fn admit(&self, slot: llama::Slot, bytes: u64) -> bool {
        continuum_base::probe!(class = "learning.in_work.admit_refused", slot = ?slot, bytes, "learning in place was asked to admit memory: it admits none");
        false
    }

    fn release(&self, _slot: llama::Slot, _bytes: u64) {}
}
