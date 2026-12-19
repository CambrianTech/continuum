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

pub(super) mod kept;
mod pace;

/// A mind's learning this run: her shadow's growth, one for every stream of hers, held by the driver under her id
/// (`Driver::shadows`), never in a stream's unit. What she learned before is her own record's (`kept.rs`), read when
/// her shadow grows, never her saved context's.
#[derive(Default)]
pub(crate) struct InWork {
    now: Growth,
}

/// Her shadow this run.
enum Growth {
    /// Not grown yet: grown at her next prefill on the Core when the engine has a policy, at the policy's rank halved
    /// `shrink` times (never below 1). A growth that fails is said and tried again at her next prefill one step smaller:
    /// her learning fits what the engine can hold, and is never switched off.
    Ungrown { shrink: u32 },
    /// Her record holds something that is not a pair this build can resume. It is kept as it is, and she does not
    /// learn this run: a fresh shadow kept over it would replace what she learned (said once, when found).
    Withheld,
    /// Her shadow, her pace within its row bound, the optimizer steps last said, the steps her kept pair holds
    /// (written at a commit, so a stop writes a pair only for steps since), and where her lineage's steps came from.
    Learning { shadow: Arc<Shadow>, pace: pace::LearnPace, said: u64, kept: u64, lineage: Lineage },
}

/// Where her shadow's steps came from, as she learns: her lineage's provenance (kept with every pair, `kept.rs`), and
/// whether a private row has been labelled since her last commit. Gradients accumulate across steps and across her
/// streams until the optimizer commits, so a commit that lands on an open stream may carry private rows from before it:
/// the mark holds until a commit takes it, and an update that is undone leaves it standing (nothing confirms the
/// accumulation was discarded).
struct Lineage {
    provenance: kept::Provenance,
    private_pending: bool,
    /// Her optimizer's step count at the last commit counted. `None` only for a pair moved from a record that never
    /// held it whose restored count could not be read either: her first commit sets it and adds nothing, because how
    /// many steps that interval held is not known (her lineage is already marked incomplete, so its counts are those
    /// known since).
    counted: Option<u64>,
}

impl Lineage {
    fn resumed(provenance: kept::Provenance, steps: Option<u64>) -> Self {
        Self { provenance, private_pending: false, counted: steps }
    }

    /// A step of hers labelled rows on a stream that is `private` or not.
    fn labelled(&mut self, private: bool) {
        self.private_pending |= private;
    }

    /// Her optimizer's count stands at `steps` after a commit: the steps since the last counted are hers from the
    /// streams labelled since. Its own count, never rows or calls.
    fn committed(&mut self, steps: u64) {
        let added = match self.counted {
            Some(counted) => steps.saturating_sub(counted),
            None => 0,
        };
        self.counted = Some(steps);
        self.provenance.stepped(added, std::mem::take(&mut self.private_pending));
    }
}

/// A shadow grown or resumed, with the provenance its lineage carries.
struct Grown {
    shadow: Arc<Shadow>,
    provenance: kept::Provenance,
    /// Her optimizer's step count as resumed: 0 for a fresh shadow, `None` when her record never held it.
    steps: Option<u64>,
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
    /// The context already holds a shadow under her adapter's key.
    Retained,
    /// What she learned before is there and cannot be resumed.
    Kept(Unresumable),
}

/// Why her kept pair could not be resumed: she grows a fresh shadow instead.
#[derive(Debug, thiserror::Error)]
enum Unresumable {
    #[error("her record is not one this build resumes: {0}")]
    Record(continuum_saved_state::Loaded<std::convert::Infallible>),
    #[error("her record names a pair file that is not there: {0}")]
    PairMissing(std::path::PathBuf),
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
            Self::Retained => f.write_str("the context already holds a shadow under her adapter's key"),
            Self::Kept(why) => write!(f, "what she learned before cannot be resumed: {why}"),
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
    pub(super) fn in_work_learns(&mut self, stream: PersonaId, owner: PersonaId) -> Option<continuum_persona_llama::Learns> {
        let policy = Arc::clone(self.in_work.as_ref()?);
        let allowed = self.lane.slack_beside(stream); // a learning step holds the Core: it fits every other mind's slack
        let epoch = self.engine.active_mut().filter(|her| her.id() == stream).map(|her| her.epoch())?;
        let ungrown = match self.shadows.entry(owner).or_default().now {
            Growth::Ungrown { shrink } => Some(shrink),
            Growth::Learning { .. } | Growth::Withheld => None,
        };
        if let Some(shrink) = ungrown {
            let rank = halved(policy.rank, shrink);
            let now = match self.grow(&policy, rank, owner) {
                Ok(Grown { shadow, provenance, steps }) => {
                    let ceiling = self.ceiling();
                    // a record that never held her optimizer's count: read it as restored, before anything accumulates
                    let steps = steps.or_else(|| self.engine.shadow_committed(MindId { persona: stream, epoch }, &shadow).ok());
                    continuum_base::probe!(class = "learning.in_work.grown", persona = %owner.0, ceiling = ceiling.get(), sealed = provenance.sealed(),
                        "her shadow learns: her prefill trains it, at most this many rows a step");
                    // said and kept start where her pair stands: a stop keeps a pair only for steps since
                    let at = steps.unwrap_or(0); // unwrap_or: unread, her first commit says her count and is kept
                    Growth::Learning { shadow, pace: pace::LearnPace::within(ceiling), said: at, kept: at, lineage: Lineage::resumed(provenance, steps) }
                }
                Err(Ungrowable::Kept(why)) => {
                    continuum_base::probe!(class = "learning.in_work.kept_unresumable", persona = %owner.0, why = %why,
                        "DEFECT: what she learned before is there and cannot be resumed: it is kept as it is and she does not learn this run, never over it");
                    Growth::Withheld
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
            Growth::Learning { shadow, pace, .. } => pace.this_step(allowed).map(|newest| continuum_persona_llama::Learns { shadow: Arc::clone(shadow), weight: 1.0, newest }),
            Growth::Ungrown { .. } | Growth::Withheld => None,
        }
    }

    /// A prefill step of `stream` (a stream of `owner`'s) of `rows` rows, `labelled` of them learning, took `took`: her
    /// pace follows it, and the steps her shadow committed are said when they moved.
    pub(super) fn in_work_stepped(&mut self, hers: continuum_base::mind_room::Stream, rows: u32, labelled: Option<NonZeroU32>, took: Duration) {
        let (stream, owner) = (PersonaId(hers.id()), PersonaId(hers.owner()));
        let Some(epoch) = self.engine.active_mut().filter(|her| her.id() == stream).map(|her| her.epoch()) else { return };
        let mind = MindId { persona: stream, epoch };
        let Some(InWork { now: Growth::Learning { shadow, pace, said, lineage, .. } }) = self.shadows.get_mut(&owner) else { return };
        let Some(labelled) = labelled else {
            pace.served(rows, took);
            return;
        };
        lineage.labelled(hers.is_private());
        let added = pace.learned(rows, labelled.get().min(rows), took);
        let (shadow, said_before) = (Arc::clone(shadow), *said);
        // learning's share of the Core is the lane's to keep (its background class): what this step added is charged there
        self.lane.learned_in_work(added);
        match self.engine.shadow_committed(mind, &shadow) {
            Ok(steps) if steps > said_before => {
                if let Some(InWork { now: Growth::Learning { said, lineage, .. } }) = self.shadows.get_mut(&owner) {
                    lineage.committed(steps);
                    *said = steps;
                }
                continuum_base::probe!(class = "learning.in_work.committed", persona = %owner.0, stream = %stream.0, steps, rows, labelled = labelled.get(),
                    took_ms = took.as_millis() as u64, "her prefill committed optimizer steps into her shadow as she served");
                self.keep_at_commit(owner, &shadow, steps);
            }
            // a lesson commits at the step that carries its rows, unless its update was not finite and was put back
            Ok(steps) => continuum_base::probe!(class = "learning.in_work.update_undone", persona = %owner.0, stream = %stream.0, steps, rows, labelled = labelled.get(),
                "her update left a value that is not finite and was undone: her shadow stands at its last commit (the engine's log names the tensor)"),
            Err(refusal) => continuum_base::probe!(class = "learning.committed_unread", persona = %owner.0, stream = %stream.0, refusal = %refusal,
                "her shadow's committed steps could not be read"),
        }
    }

    /// Her optimizer's block while this core runs: in its live directory, reclaimed with it.
    fn block_path(&self, persona: PersonaId) -> std::path::PathBuf {
        self.live.join(format!("{}.in-work.opt", persona.0))
    }

    /// Her shadow, retained on the context: grown from the pair of her last commit when she has one (her weights read
    /// from it, her block copied from it and restored), fresh otherwise. A kept pair that cannot be read is said and she
    /// grows a fresh one.
    fn grow(&mut self, policy: &InWorkPolicy, rank: u32, persona: PersonaId) -> Result<Grown, Ungrowable> {
        let block = self.block_path(persona);
        // only a record never written lets her grow fresh: anything else there is what she learned
        let resumed = match self.kept.last(persona.0) {
            kept::Last::Pair(pair) => Some(self.resume_kept(persona, &block, pair).map_err(Ungrowable::Kept)?),
            kept::Last::Nothing => None,
            kept::Last::Unread(found) => return Err(Ungrowable::Kept(Unresumable::Record(found))),
            kept::Last::PairMissing(file) => return Err(Ungrowable::Kept(Unresumable::PairMissing(file))),
        };
        let (adapter, gene, provenance, steps) = match resumed {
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
                (loaded.map_err(Ungrowable::Load)?, continuum_persona_llama::GeneBlock::fresh(&block), kept::Provenance::FRESH, Some(0))
            }
        };
        let gene: Box<dyn llama::OptimizerStorage> = Box::new(gene);
        let shadow = Arc::new(Shadow { adapter: Arc::new(adapter), optimizer: policy.optimizer, recompute: true, walk: Walk::default(), storage: Some(Box::new(std::sync::Mutex::new(gene))) });
        // the context holds her adapter while native code's optimizer names it, whatever becomes of her unit
        self.engine.retain_shadow(&shadow, Box::new(InPlace)).map_err(|_| Ungrowable::Retained)?;
        Ok(Grown { shadow, provenance, steps })
    }

    /// Her shadow from the pair of her last commit: her weights loaded, her moments copied into her block and restored.
    fn resume_kept(&self, persona: PersonaId, block: &std::path::Path, pair: kept::PairPaths) -> Result<(llama::LoraAdapter, continuum_persona_llama::GeneBlock, kept::Provenance, Option<u64>), Unresumable> {
        let kept::PairPaths { weights, moments, provenance, steps } = pair;
        std::fs::copy(&moments, block).map_err(Unresumable::Moments)?;
        let adapter = self.model.load_shadow(&weights).map_err(Unresumable::Weights)?;
        continuum_base::probe!(class = "learning.in_work.restored", persona = %persona.0, adapter = %weights.display(), sealed = provenance.sealed(),
            "her shadow resumes from her last commit: her weights, her moments and their provenance, of one generation");
        Ok((adapter, continuum_persona_llama::GeneBlock::restore(block), provenance, steps))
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
                if let Some(InWork { now: Growth::Learning { kept, .. } }) = self.shadows.get_mut(&persona) {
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
        // her lineage as counted now: a shadow that is being kept is one that is learning
        let Some(InWork { now: Growth::Learning { lineage, said, .. } }) = self.shadows.get(&persona) else { return Err(kept::Unkept::NotLearning) };
        let lived = kept::Lived { block: &self.block_path(persona), provenance: lineage.provenance, steps: *said };
        self.kept.keep(persona.0, lived, || flushed(shadow), |weights| shadow.adapter.save(weights))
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

#[cfg(test)]
mod tests {
    use super::*;

    fn counts(lineage: &Lineage) -> (kept::Provenance, bool) {
        (lineage.provenance, lineage.provenance.sealed())
    }

    // what this catches: provenance counted from calls or rows instead of her optimizer's own count, and a private row
    // lost when the commit that carries its gradient lands on an open stream. Steps are the count's delta; a private
    // row marks the next commit, whichever stream it lands on, and only that one.
    #[test]
    fn a_commit_counts_the_optimizers_steps_and_carries_a_private_row_labelled_before_it() {
        let mut lineage = Lineage::resumed(kept::Provenance::FRESH, Some(0));
        lineage.labelled(false);
        lineage.committed(3); // one commit of three steps
        assert!(!counts(&lineage).1, "open steps alone do not seal her lineage");
        lineage.labelled(true); // a row of her private stream, no commit yet
        lineage.labelled(false); // then her open stream, where the commit lands
        lineage.committed(5);
        lineage.labelled(false);
        lineage.committed(6);
        let mut expected = kept::Provenance::FRESH;
        expected.stepped(3, false);
        expected.stepped(2, true);
        expected.stepped(1, false);
        assert_eq!(counts(&lineage), (expected, true), "three open, two carrying a private row, one open after: sealed for good");
        lineage.committed(6); // her count did not move
        assert_eq!(lineage.provenance, expected, "a commit that added no step adds none");
    }

    // what this catches (Codex, 2026-12-19): a pair moved from a record without her optimizer's count counting its
    // first commit as one step. With the count read as restored, the first commit adds its true delta, many steps or
    // none; unread, that interval stays unknown and counting starts at the commit after.
    #[test]
    fn a_moved_pairs_first_commit_counts_its_true_steps_or_none() {
        let moved = kept::Provenance::FRESH.unrecorded();
        let mut read = Lineage::resumed(moved, Some(560)); // her count as restored
        read.labelled(false);
        read.committed(564);
        let mut four = moved;
        four.stepped(4, false);
        assert_eq!(read.provenance, four, "a first commit of four steps counts four");
        read.committed(564);
        assert_eq!(read.provenance, four, "and one that moved nothing counts none");

        let mut unread = Lineage::resumed(moved, None);
        unread.labelled(false);
        unread.committed(564);
        assert_eq!(unread.provenance, moved, "an interval of unknown length adds no invented step");
        unread.labelled(false);
        unread.committed(566);
        let mut two = moved;
        two.stepped(2, false);
        assert_eq!(counts(&unread), (two, true), "counting starts at the next commit; her lineage stays sealed");
    }
}
