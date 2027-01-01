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
use super::super::preserve::Preserved;

pub(super) mod branch;
pub(super) mod kept;
mod pace;

/// A mind's learning this run: her shadow's growth, one for every stream of hers, held by the driver under her id
/// (`Driver::shadows`), never in a stream's unit. What she learned before is her own record's (`kept.rs`), read when
/// her shadow grows, never her saved context's.
#[derive(Default)]
pub(crate) struct InWork {
    now: Growth,
    /// The stream her labelled rows are decoded on, beside whichever stream of hers is on the Core (`branch.rs`):
    /// named at her first learning step.
    branch: Option<PersonaId>,
    /// Her point before the chunk that learns, one buffer taken into again at every learning step.
    point: Option<llama::PersonaCheckpoint>,
}

/// Her shadow this run.
enum Growth {
    /// Not grown yet: grown at her next prefill on the Core when the engine has a policy, at the policy's rank halved
    /// `shrink` times (never below 1). A growth that fails is said and tried again at her next prefill one step smaller:
    /// her learning fits what the engine can hold, and is never switched off.
    Ungrown { shrink: u32 },
    /// An unreadable generation requires recovery. Never read it again on the hot path.
    Unreadable,
    /// Her shadow, her pace within its row bound, the optimizer steps last said, and the steps her kept pair holds
    /// (written at a commit, so a stop writes a pair only for steps since).
    Learning { shadow: Arc<Shadow>, pace: pace::LearnPace, said: u64, kept: u64, refused: Option<std::sync::Weak<[(Arc<llama::LoraAdapter>, f32)]>> },
}

impl Default for Growth {
    fn default() -> Self {
        Self::Ungrown { shrink: 0 }
    }
}

/// Why her shadow was not grown.
#[derive(Debug)]
enum Ungrowable {
    Resume(Unresumable),
    Write(llama::LearnRefusal),
    Load(llama::LearnRefusal),
    /// The context already holds a shadow under her adapter's key.
    Retained,
}

/// A failed resume leaves the saved pair intact.
#[derive(Debug, thiserror::Error)]
pub(super) enum Unresumable {
    #[error("her learning record could not be resumed: {0}")]
    Record(continuum_saved_state::Loaded<std::convert::Infallible>),
    #[error("her kept moments could not be copied into her block: {0}")]
    Moments(std::io::Error),
    #[error("her kept weights could not be loaded: {0}")]
    Weights(llama::LearnRefusal),
    #[error("her saved shadow has no verified lineage")]
    MissingLineage,
}

/// Why a step of hers was served and did not learn. Her turn goes on either way; this is said once, by its reason
/// (`Driver::unlearned`).
#[derive(Debug, thiserror::Error)]
pub(super) enum Unlearned {
    #[error("her saved pair requires recovery, and her turns go on without updating it: {0}")]
    KeptUnreadable(Unresumable),
    #[error("her route cannot train this shadow: {0}")]
    Route(&'static str),
    #[error("her update left a value that is not finite and was undone: her shadow stands at its commit {steps} (the engine's log names the tensor)")]
    Undone { steps: u64 },
    #[error("her shadow's committed steps could not be read: {0}")]
    Unread(continuum_persona_engine::residency::TierRefusal),
    #[error("her labelled rows had no branch beside her stream: {0}")]
    Unbranched(branch::Unbranched),
}

impl std::fmt::Display for Ungrowable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Resume(reason) => reason.fmt(f),
            Self::Write(refusal) => write!(f, "her fresh shadow could not be written: {refusal}"),
            Self::Load(why) => write!(f, "her fresh shadow could not be loaded: {why}"),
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
    /// step her pace skips, when the engine has no policy, or when `stream` is not the mind bound. Her shadow is
    /// `owner`'s, one for every stream of hers (IN-PROCESS-LEARNING, "One shadow for all of her streams"): it rides
    /// whichever of them is on the Core.
    pub(super) fn in_work_learns(&mut self, stream: PersonaId, owner: PersonaId, genes: &continuum_persona_llama::Genes) -> Option<continuum_persona_llama::Learns> {
        let policy = Arc::clone(self.in_work.as_ref()?);
        // One shadow trains on the context at a time (the fork selects one), and a walk paused between its units keeps
        // the one it trains selected: her rows served meanwhile carry no labels, and learn again once the walk ends.
        if self.engine.learning().is_some() {
            return None;
        }
        let allowed = self.lane.slack_beside(stream); // a learning step holds the Core: it fits every other mind's slack
        self.engine.active_mut().filter(|her| her.id() == stream)?;
        let ungrown = match self.shadows.entry(owner).or_default().now {
            Growth::Ungrown { shrink } => Some(shrink),
            Growth::Learning { .. } | Growth::Unreadable => None,
        };
        if let Some(shrink) = ungrown {
            let rank = halved(policy.rank, shrink);
            let grown = self.grow(&policy, rank, owner).map(|shadow| (shadow, self.ceiling()));
            let now = match grown {
                Ok((shadow, ceiling)) => {
                    continuum_base::probe!(class = "learning.in_work.grown", persona = %owner.0, ceiling = ceiling.get(),
                        "her shadow learns: her prefill trains it, at most this many rows a step");
                    Growth::Learning { shadow, pace: pace::LearnPace::within(ceiling), said: 0, kept: 0, refused: None }
                }
                Err(Ungrowable::Resume(why)) => {
                    self.unlearned(Some(owner), &Unlearned::KeptUnreadable(why));
                    Growth::Unreadable
                }
                Err(why) => {
                    let next = if rank > 1 { shrink + 1 } else { shrink };
                    continuum_base::probe!(class = "learning.in_work.ungrown", persona = %owner.0, reason = %why, rank, next_rank = halved(policy.rank, next),
                        "DEFECT: her shadow was not grown: tried again at her next prefill, smaller while it can be");
                    Growth::Ungrown { shrink: next }
                }
            };
            self.shadows.entry(owner).or_default().now = now;
        }
        match &mut self.shadows.get_mut(&owner)?.now {
            Growth::Learning { shadow, pace, refused, .. } => {
                if refused.as_ref().is_some_and(|last| std::ptr::eq(last.as_ptr(), Arc::as_ptr(genes))) {
                    return None;
                }
                if let Err(why) = continuum_persona_llama::Learns::check_route(shadow, genes) {
                    *refused = Some(Arc::downgrade(genes));
                    self.unlearned(Some(owner), &Unlearned::Route(why));
                    return None;
                }
                *refused = None;
                pace.this_step(allowed).map(|newest| continuum_persona_llama::Learns { shadow: Arc::clone(shadow), weight: 1.0, newest })
            }
            Growth::Ungrown { .. } | Growth::Unreadable => None,
        }
    }

    /// A step of `owner`'s was served and did not learn: said once here, by its reason.
    pub(super) fn unlearned(&self, owner: Option<PersonaId>, why: &Unlearned) {
        continuum_base::probe!(class = "learning.in_work.unlearned", persona = ?owner.map(|her| her.0), stream = ?self.engine.active().map(|her| her.0), reason = %why,
            "a step of her work was served and did not learn");
    }

    /// A prefill step of `stream` (a stream of `owner`'s) of `rows` rows, `labelled` of them learning, took `took`: her
    /// pace follows it, and the steps her shadow committed are said when they moved.
    pub(super) fn in_work_stepped(&mut self, hers: continuum_base::mind_room::Stream, rows: u32, labelled: Option<NonZeroU32>, took: Duration) {
        let (stream, owner) = (PersonaId(hers.id()), PersonaId(hers.owner()));
        let Some(epoch) = self.engine.active_mut().filter(|her| her.id() == stream).map(|her| her.epoch()) else { return };
        let mind = MindId { persona: stream, epoch };
        let Some(InWork { now: Growth::Learning { shadow, pace, said, .. }, .. }) = self.shadows.get_mut(&owner) else { return };
        let Some(labelled) = labelled else {
            pace.served(rows, took);
            return;
        };
        // what learning adds to a step of hers is her own turn's, held to her pace: never charged to the learning jobs' share,
        // which a mind who learns as she serves would otherwise spend for good
        pace.learned(rows, labelled.get().min(rows), took);
        let (shadow, said_before) = (Arc::clone(shadow), *said);
        match self.engine.shadow_committed(mind, &shadow) {
            Ok(steps) if steps > said_before => {
                if let Some(InWork { now: Growth::Learning { said, .. }, .. }) = self.shadows.get_mut(&owner) {
                    *said = steps;
                }
                continuum_base::probe!(class = "learning.in_work.committed", persona = %owner.0, stream = %stream.0, steps, rows, labelled = labelled.get(),
                    took_ms = took.as_millis() as u64, "her prefill committed optimizer steps into her shadow as she served");
                self.keep_at_commit(owner, &shadow, steps);
            }
            // a lesson commits at the step that carries its rows, unless its update was not finite and was put back
            Ok(steps) => self.unlearned(Some(owner), &Unlearned::Undone { steps }),
            Err(refusal) => self.unlearned(Some(owner), &Unlearned::Unread(refusal)),
        }
    }

    /// Her optimizer's block while this core runs: in its live directory, reclaimed with it.
    fn block_path(&self, persona: PersonaId) -> std::path::PathBuf {
        self.live.join(format!("{}.in-work.opt", persona.0))
    }

    /// Her shadow, retained on the context: grown from the pair of her last commit when she has one (her weights read
    /// from it, her block copied from it and restored), fresh only if the record is absent. An unreadable record or pair
    /// must never authorize a new generation over the existing one.
    fn grow(&mut self, policy: &InWorkPolicy, rank: u32, persona: PersonaId) -> Result<Arc<Shadow>, Ungrowable> {
        let block = self.block_path(persona);
        let saved = self.kept.last(persona.0).map_err(|why| Ungrowable::Resume(Unresumable::Record(why)))?;
        let (adapter, gene) = match saved {
            Some(pair) => self.resume_kept(persona, &block, pair).map_err(Ungrowable::Resume)?,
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

    /// Her shadow from the pair of her last commit: her weights loaded, her moments copied into her block and restored.
    fn resume_kept(&self, persona: PersonaId, block: &std::path::Path, pair: kept::PairPaths) -> Result<(llama::LoraAdapter, continuum_persona_llama::GeneBlock), Unresumable> {
        let kept::PairPaths { weights, moments } = pair;
        let adapter = self.model.load_shadow(&weights).map_err(Unresumable::Weights)?;
        adapter.lineage().ok_or(Unresumable::MissingLineage)?;
        std::fs::copy(&moments, block).map_err(Unresumable::Moments)?;
        continuum_base::probe!(class = "learning.in_work.restored", persona = %persona.0, adapter = %weights.display(),
            "her shadow resumes from her last commit: her weights and her moments of one generation");
        Ok((adapter, continuum_persona_llama::GeneBlock::restore(block)))
    }

    /// At a stop: for every mind, the steps her last commit's pair does not hold yet are kept. One that could not be is
    /// said, and her record names the pair it had.
    pub(super) fn keep_in_work(&self, custody: &mut Preserved) {
        for (owner, learning) in &self.shadows {
            // only a shadow that committed a step has learned anything since: one grown and never stepped has no block yet
            let Growth::Learning { shadow, said, kept, .. } = &learning.now else { continue };
            if said <= kept {
                continue;
            }
            match self.keep_pair(*owner, shadow, custody) {
                Ok(()) => continuum_base::probe!(class = "learning.in_work.kept", persona = %owner.0, steps = said, "her shadow was kept at her stop: her next start resumes it"),
                Err(why) => continuum_base::probe!(class = "learning.in_work.unkept", persona = %owner.0, steps = said, kept_steps = kept, why = %why,
                    "her shadow's pair was not kept at this stop: her next start resumes the one before"),
            }
        }
    }

    /// At a commit: her pair is kept at once, so a core that ends without a stop loses only the steps since (Codex,
    /// 2026-12-14). One that could not be is said, and her next commit or her stop keeps it.
    fn keep_at_commit(&mut self, persona: PersonaId, shadow: &Shadow, steps: u64) {
        let Some(mut custody) = self.store.take() else { return }; // stopping: her stop keeps it
        let started = std::time::Instant::now();
        let written = self.keep_pair(persona, shadow, &mut custody);
        self.store = Some(custody);
        match written {
            Ok(()) => {
                if let Some(InWork { now: Growth::Learning { kept, .. }, .. }) = self.shadows.get_mut(&persona) {
                    *kept = steps;
                }
                continuum_base::probe!(class = "learning.in_work.commit_kept", persona = %persona.0, steps, took_ms = started.elapsed().as_millis() as u64,
                    "her pair was kept at this commit: a crash resumes these steps");
            }
            Err(why) => continuum_base::probe!(class = "learning.in_work.commit_unkept", persona = %persona.0, steps, why = %why, "her pair was not kept at this commit: her next one, or her stop, keeps it"),
        }
    }

    /// Her shadow as it is now, kept as her record's pair, under her custody: a core that does not hold her never
    /// replaces what she learned in the one that does.
    fn keep_pair(&self, persona: PersonaId, shadow: &Shadow, custody: &mut Preserved) -> Result<(), kept::Unkept> {
        custody.take_custody(persona.0).map_err(kept::Unkept::Custody)?;
        self.kept.keep(persona.0, &self.block_path(persona), || flushed(shadow), |weights| shadow.adapter.save(weights))
    }

    /// The most rows a step of hers labels: one ubatch, the engine's own step. Never memory: her pace sets the share.
    fn ceiling(&self) -> NonZeroU32 {
        self.batch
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
