//! One mind's files across a restart (UNIFIED-PAGING slice 2, custody by rename): her record, her KV file
//! and her token history, moved under her custody lock. A restore checks everything it can before her KV
//! file moves (her token history's exact length here; her record's owner, epoch, generation, layout and
//! storage bytes in the fork, read over her file mapped where it lies), then renames it into this core's
//! directory, so a refused restore leaves the last generation whole and a crash after the move leaves her
//! cold and named. A stop writes her history, then hands her blocks over: her record made durable, her
//! file synced, unmapped and renamed into the preserved directory. Only once every mind's files are
//! durable is the manifest naming them published (`Preserved::publish`). Her checkpoints (view ends, learned
//! prefixes, ladder) travel the same way, each written beside her record while it is still valid against her blocks
//! and read back into her restored blocks, so a turn after a restart rewinds near where her prompt changed instead of
//! re-prefilling it.

use std::io;
use std::path::PathBuf;

use continuum_persona_engine::persona::{Epoch, MindId, PersonaId};
use continuum_persona_engine::residency::TierRefusal;
use continuum_persona_llama::{Blocks, HandOverRefusal, UnifiedTier};
use llama::{PersonaCheckpoint, PersonaRefusal};

use super::{CheckpointSlot, Generation, Preserved, PreservedCheckpoint, PreservedMind, Tokens};

/// Bytes of one token in her history file: a raw `i32`.
const TOKEN_BYTES: usize = std::mem::size_of::<i32>();

/// Why a preserved mind did not come back. Each leaves her files where the manifest names them,
/// except a refusal after her KV file moved (none today: the move is the last step).
#[derive(Debug, thiserror::Error)]
pub(in crate::inference::backends::persona_scheduler) enum RestoreRefusal {
    #[error("another core holds her custody: {0}")]
    Custody(io::Error),
    #[error("her token history {}: {source}", path.display())]
    Tokens { path: PathBuf, source: io::Error },
    #[error("her token history {} holds {found} bytes, the manifest's {count} tokens take {expected}", path.display())]
    TokenLength { path: PathBuf, found: u64, count: u64, expected: u64 },
    /// The KV file her entry names is gone: her checkpoints hold only her recurrent rows, so nothing of her blocks
    /// can come back.
    #[error("her KV file {} is gone", path.display())]
    KvGone { path: PathBuf },
    #[error(transparent)]
    Tier(#[from] TierRefusal),
}

impl RestoreRefusal {
    /// Her token history or her KV file is gone: the entry names nothing she can come back from, so holding it
    /// protects nothing.
    pub(in crate::inference::backends::persona_scheduler) fn names_nothing(&self) -> bool {
        match self {
            Self::Tokens { source, .. } => source.kind() == io::ErrorKind::NotFound,
            Self::KvGone { .. } => true,
            Self::Custody(_) | Self::TokenLength { .. } | Self::Tier(_) => false,
        }
    }
}

/// Why a stop did not hand a mind over. Her entry from the last complete generation stands.
#[derive(Debug, thiserror::Error)]
pub(in crate::inference::backends::persona_scheduler) enum HandOverError {
    #[error("another core holds her custody: {0}")]
    Custody(io::Error),
    #[error("her token history was not written: {0}")]
    Tokens(io::Error),
    #[error(transparent)]
    Blocks(#[from] HandOverRefusal),
}

/// One mind as a stop hands her over: her identity, her blocks and her history, which travel together.
pub(in crate::inference::backends::persona_scheduler) struct Leaving<'a> {
    pub persona: uuid::Uuid,
    pub epoch: u64,
    pub basis: String,
    pub genes: &'a [crate::inference::backends::persona_scheduler::Gene],
    pub blocks: Blocks,
    pub held: &'a [i32],
    /// Every checkpoint she keeps under the genes her blocks were computed under.
    pub checkpoints: Vec<LeavingCheckpoint<'a>>,
    /// Her shadow's pair, already durable: written this stop, or the one she kept before.
    pub shadow: Option<super::PreservedShadow>,
    /// The generation her blocks end with, while they do (`History::ends_with`).
    pub answered: Option<(crate::ai::RequestId, usize)>,
}

/// One parked mind as a period commits her (driver/commit.rs): what a stop hands over, but her blocks are lent, not
/// given, and her checkpoints stay in memory (a crash between commits resumes her at her end, never her ladder).
pub(in crate::inference::backends::persona_scheduler) struct Committing<'a> {
    pub persona: uuid::Uuid,
    pub epoch: u64,
    pub basis: String,
    pub genes: &'a [crate::inference::backends::persona_scheduler::Gene],
    pub blocks: &'a mut Blocks,
    pub held: &'a [i32],
    /// Her shadow's pair her last entry named: already durable, named again so the publish keeps it.
    pub shadow: Option<super::PreservedShadow>,
    pub answered: Option<(crate::ai::RequestId, usize)>,
}

/// Her checkpoint as a stop hands it over: its rows, the tokens it holds through (exclusive end), and its place.
pub(in crate::inference::backends::persona_scheduler) struct LeavingCheckpoint<'a> {
    pub blocks: &'a PersonaCheckpoint,
    pub end: usize,
    pub slot: CheckpointSlot,
}

/// What a restore brings back: her blocks, her token history, and each of her checkpoints that came back too.
pub(in crate::inference::backends::persona_scheduler) struct Restored {
    pub blocks: Blocks,
    pub held: Vec<i32>,
    pub checkpoints: Vec<RestoredCheckpoint>,
}

/// Her checkpoint back from a restart, bound to her restored cells, with its place.
pub(in crate::inference::backends::persona_scheduler) struct RestoredCheckpoint {
    pub blocks: PersonaCheckpoint,
    pub end: usize,
    pub slot: CheckpointSlot,
}

/// Why her checkpoint did not cross a restart. Her blocks and history do either way; only the rewind past
/// them is lost, so her next turn re-prefills once, and the loss is a probe, never silent.
#[derive(Debug, thiserror::Error)]
enum CheckpointLoss {
    #[error("it holds through {end} tokens, she holds {held}")]
    Beyond { end: usize, held: usize },
    #[error("it holds through position {pos:?}, its end names {end} tokens")]
    Position { pos: Option<u32>, end: usize },
    #[error("no memory for its rows")]
    NoMemory,
    #[error(transparent)]
    Fork(#[from] PersonaRefusal),
    #[error(transparent)]
    HandOver(#[from] HandOverRefusal),
}

/// Her checkpoint is the one the manifest can name: it holds exactly `end` tokens, all of them hers.
fn holds_exactly(checkpoint: &PersonaCheckpoint, end: usize, held: usize) -> Result<(), CheckpointLoss> {
    if end > held {
        return Err(CheckpointLoss::Beyond { end, held });
    }
    let pos = checkpoint.pos();
    if pos.map(|pos| pos as usize + 1) != Some(end) {
        return Err(CheckpointLoss::Position { pos, end });
    }
    Ok(())
}

impl Preserved {
    /// Hold `persona`'s custody for the rest of this process: an OS lock beside her files, taken without
    /// waiting, so a core that finds it held leaves her files alone. Held already is held.
    fn take_custody(&mut self, persona: uuid::Uuid) -> io::Result<()> {
        if self.custody.contains_key(&persona) {
            return Ok(());
        }
        let lock = continuum_host::durable::lock_path(&self.dir.join(format!("{persona}.custody")), false)?;
        self.custody.insert(persona, lock);
        Ok(())
    }

    /// Her blocks and token history back from the files `mind` names, under her custody.
    pub(in crate::inference::backends::persona_scheduler) fn restore(&mut self, tier: &mut UnifiedTier<'_, '_>, mind: &PreservedMind) -> Result<Restored, RestoreRefusal> {
        self.take_custody(mind.persona).map_err(RestoreRefusal::Custody)?;
        let held = self.read_tokens(&mind.tokens.name, mind.tokens.count)?;
        let id = MindId { persona: PersonaId(mind.persona), epoch: Epoch(mind.epoch) };
        let kv = mind.kv.as_deref().map(|name| self.path(name));
        if let Some(path) = kv.as_ref().filter(|path| matches!(path.try_exists(), Ok(false))) {
            return Err(RestoreRefusal::KvGone { path: path.clone() });
        }
        let mut blocks = tier.restore(id, &self.path(&mind.record), kv.as_deref(), mind.generation)?;
        // each checkpoint alone: one that does not come back is a probe, and the rest still do
        let checkpoints = mind.checkpoints.iter().filter_map(|kept| {
            let end = kept.end as usize;
            let restored = self.restore_checkpoint(&mut blocks, kept, mind.generation, held.len());
            restored
                .inspect_err(|lost| continuum_base::probe!(class = "persona.engine.checkpoint_not_restored", persona = %mind.persona, end = end as u64, slot = ?kept.slot, why = %lost, "a checkpoint of hers did not come back; a rewind past it re-prefills from the one below"))
                .ok()
                .map(|blocks| RestoredCheckpoint { blocks, end, slot: kept.slot })
        }).collect();
        Ok(Restored { blocks, held, checkpoints })
    }

    /// Her checkpoint from `kept`, read into her restored blocks and holding exactly its end within her history.
    fn restore_checkpoint(&self, blocks: &mut Blocks, kept: &PreservedCheckpoint, generation: u64, held: usize) -> Result<PersonaCheckpoint, CheckpointLoss> {
        let mut checkpoint = PersonaCheckpoint::new().ok_or(CheckpointLoss::NoMemory)?;
        blocks.restore_checkpoint(&mut checkpoint, &self.path(&kept.file), generation)?;
        holds_exactly(&checkpoint, kept.end as usize, held)?;
        Ok(checkpoint)
    }

    /// Her history from `name`: exactly `count` raw tokens, refused by the file's length before any byte is read,
    /// then read straight into her token buffer (one read, no staging copy, no per-token decode).
    fn read_tokens(&self, name: &str, count: u64) -> Result<Vec<i32>, RestoreRefusal> {
        use std::io::Read;
        let path = self.path(name);
        let refused = |source| RestoreRefusal::Tokens { path: path.clone(), source };
        let mut file = std::fs::File::open(&path).map_err(refused)?;
        let found = file.metadata().map_err(refused)?.len();
        let expected = count.saturating_mul(TOKEN_BYTES as u64);
        if found != expected {
            return Err(RestoreRefusal::TokenLength { path, found, count, expected });
        }
        let mut held = vec![0_i32; count as usize];
        file.read_exact(bytemuck::cast_slice_mut(&mut held)).map_err(refused)?;
        Ok(held)
    }

    /// Hand one mind over in `generation`: her history, then her blocks (record durable, KV file synced,
    /// unmapped and renamed), all under her custody. Returns her manifest entry, published with the stop's.
    pub(in crate::inference::backends::persona_scheduler) fn hand_over(&mut self, her: Leaving<'_>, generation: Generation) -> Result<PreservedMind, HandOverError> {
        let Leaving { persona, epoch, basis, genes, blocks, held, checkpoints, shadow, answered } = her;
        let tokens = self.write_history(persona, held, generation)?;
        // her checkpoints before her blocks go: the fork checks each against them as they are; one that is not written
        // is a probe, and the rest still go
        let began = std::time::Instant::now();
        let bytes: u64 = checkpoints.iter().map(|kept| kept.blocks.bytes() as u64).sum();
        let checkpoints: Vec<PreservedCheckpoint> = checkpoints.into_iter().filter_map(|kept| {
            let file = generation.checkpoint(persona, kept.end);
            let written = holds_exactly(kept.blocks, kept.end, held.len()).and_then(|()| blocks.hand_over_checkpoint(kept.blocks, &self.path(&file), generation.number()).map_err(CheckpointLoss::from));
            written
                .inspect_err(|lost| continuum_base::probe!(class = "persona.engine.checkpoint_not_preserved", persona = %persona, end = kept.end as u64, slot = ?kept.slot, why = %lost, "a checkpoint of hers was not handed over; a rewind past it after the restart re-prefills from the one below"))
                .ok()
                .map(|()| PreservedCheckpoint { file, end: kept.end as u64, slot: kept.slot })
        }).collect();
        continuum_base::probe!(class = "persona.engine.checkpoints_preserved", persona = %persona, count = checkpoints.len() as u64, bytes, took_ms = began.elapsed().as_millis() as u64, "her checkpoints handed over with her blocks");
        let (record, kv) = (generation.record(persona), generation.kv(persona));
        let in_kv = blocks.hand_over(&self.path(&record), &self.path(&kv), generation.number())?;
        Ok(PreservedMind {
            persona,
            epoch,
            basis,
            genes: genes.to_vec(),
            generation: generation.number(),
            record,
            kv: in_kv.then_some(kv),
            tokens: Tokens { name: tokens, count: held.len() as u64 },
            checkpoints,
            shadow,
            answered: answered.map(|(request, end)| super::PreservedAnswer { request, end: end as u64 }),
        })
    }

    /// Commit one parked mind in `generation` and keep her: her history, her record and her KV file's clone, under her
    /// custody, the files a stop would leave and the same restore reads them. Returns her manifest entry, published by
    /// the caller with every other mind's last entry.
    pub(in crate::inference::backends::persona_scheduler) fn commit(&mut self, her: Committing<'_>, generation: Generation) -> Result<PreservedMind, HandOverError> {
        let Committing { persona, epoch, basis, genes, blocks, held, shadow, answered } = her;
        let tokens = self.write_history(persona, held, generation)?;
        let (record, kv) = (generation.record(persona), generation.kv(persona));
        let in_kv = blocks.commit(&self.path(&record), &self.path(&kv), generation.number())?;
        Ok(PreservedMind {
            persona,
            epoch,
            basis,
            genes: genes.to_vec(),
            generation: generation.number(),
            record,
            kv: in_kv.then_some(kv),
            tokens: Tokens { name: tokens, count: held.len() as u64 },
            checkpoints: Vec::new(),
            shadow,
            answered: answered.map(|(request, end)| super::PreservedAnswer { request, end: end as u64 }),
        })
    }

    /// Her history in `generation`, under her custody: its own bytes as they lie in memory (no per-token encode, no
    /// staging copy), made durable. Returns its name.
    fn write_history(&mut self, persona: uuid::Uuid, held: &[i32], generation: Generation) -> Result<String, HandOverError> {
        self.take_custody(persona).map_err(HandOverError::Custody)?;
        let tokens = generation.tokens(persona);
        continuum_host::durable::write_replace(&self.path(&tokens), bytemuck::cast_slice(held)).map_err(HandOverError::Tokens)?;
        Ok(tokens)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // what this catches (Codex, 2026-11-25: two contenders on each side of each rename): two cores both
    // moving one mind's files, a parallel copy restoring her while another runs her, or a handoff's new
    // core taking her before the old one handed her over. One holds her custody; the other is refused
    // until the holder ends, and then takes it.
    #[test]
    fn one_core_holds_a_minds_custody_and_another_is_refused_until_it_ends() {
        let dir = tempfile::tempdir().expect("test: a temp dir"); // expect: the test's own precondition
        let her = uuid::Uuid::from_u128(9);
        let mut first = Preserved::at(dir.path().to_path_buf()).expect("test: a store"); // expect: the test's own precondition
        let mut second = Preserved::at(dir.path().to_path_buf()).expect("test: a store"); // expect: the test's own precondition
        first.take_custody(her).expect("test: the first core takes her"); // expect: the test's own precondition
        first.take_custody(her).expect("test: held already is held"); // expect: the test's own precondition
        let refused = second.take_custody(her).expect_err("test: the second core is refused"); // expect: the test's own precondition
        assert_eq!(refused.kind(), io::ErrorKind::WouldBlock, "{refused}");
        second.take_custody(uuid::Uuid::from_u128(10)).expect("test: another mind is free"); // expect: the test's own precondition
        drop(first); // the holding core ends (its process exits): the OS releases her lock
        second.take_custody(her).expect("test: then the second core takes her"); // expect: the test's own precondition
    }

    // what this catches: a torn or foreign token history taken as hers. Its length must be exactly the
    // manifest's count of raw tokens, checked before her KV file moves; a whole one reads back as written.
    #[test]
    fn a_token_history_of_another_length_is_refused_and_a_whole_one_reads_back() {
        let dir = tempfile::tempdir().expect("test: a temp dir"); // expect: the test's own precondition
        let preserved = Preserved::at(dir.path().to_path_buf()).expect("test: a store"); // expect: the test's own precondition
        let held: [i32; 3] = [151_644, -1, 7];
        std::fs::write(preserved.path("her.tok"), bytemuck::cast_slice(&held)).expect("test: write"); // expect: the test's own precondition
        assert_eq!(preserved.read_tokens("her.tok", 3).expect("test: whole"), held.to_vec()); // expect: the test's own precondition
        let torn = preserved.read_tokens("her.tok", 4).expect_err("test: torn is refused"); // expect: the test's own precondition
        assert!(matches!(torn, RestoreRefusal::TokenLength { found: 12, count: 4, expected: 16, .. }), "{torn}");
        assert!(!torn.names_nothing(), "a torn history is still on disk: its entry is held");
        // regression for the M5 2026-12-12: entries naming histories deleted at 14:02Z were refused and held at every start
        let gone = preserved.read_tokens("gone.tok", 3).expect_err("test: a missing history is refused"); // expect: the test's own precondition
        assert!(gone.names_nothing(), "a history that is gone names nothing: its entry is retired, never held");
        assert!(RestoreRefusal::KvGone { path: preserved.path("gone.kv") }.names_nothing(), "a KV file that is gone names nothing either");
    }
}
