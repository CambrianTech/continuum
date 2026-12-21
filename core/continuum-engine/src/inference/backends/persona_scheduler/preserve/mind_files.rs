//! One mind's files across a restart (UNIFIED-PAGING slice 2): her record, her KV file and her token history,
//! under her custody lock. A restore runs her on a clone of her KV file in this core's directory, checked first
//! (her token history's exact length here; her record's owner, epoch, generation, layout and storage bytes in the
//! fork), so the last generation stays whole through a refused restore and through a core that dies: she comes back
//! as the last stop left her. A filesystem that clones no files has her one copy renamed instead, after the checks,
//! and there a crash starts her cold. A stop writes her history, then hands her blocks over: her record made durable, her
//! file synced, unmapped and renamed into the preserved directory. Only once every mind's files are
//! durable is the manifest naming them published (`Preserved::publish`). Her checkpoints (view ends, learned
//! prefixes, ladder) travel the same way, each written beside her record while it is still valid against her blocks
//! and read back into her restored blocks, so a turn after a restart rewinds near where her prompt changed instead of
//! re-prefilling it.

use std::io;
use std::path::PathBuf;

use continuum_persona_engine::persona::{Epoch, MindId, PersonaId};
use continuum_persona_engine::residency::TierRefusal;
use continuum_persona_llama::{Blocks, HandOverRefusal, KeptAt, Seal, UnifiedTier};
use llama::{PersonaCheckpoint, PersonaRefusal};

use crate::inference::backends::persona_scheduler::driver::history::CheckpointBody;

use super::{companion_bytes, companion_name, companion_record, CheckpointSlot, Generation, Preserved, PreservedCheckpoint, PreservedMind, Tokens};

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
    pub checkpoints: Vec<LeavingCheckpoint>,
    /// The generation her blocks end with, while they do (`History::ends_with`).
    pub answered: Option<(crate::ai::RequestId, usize)>,
}

/// Her checkpoint as a stop hands it over: its body — a warm handle with rows of its own, or her header plus the
/// committed extent her taken rows lie in (card ef91d28c) — the tokens it holds through (exclusive end), and its place.
pub(in crate::inference::backends::persona_scheduler) struct LeavingCheckpoint {
    pub end: usize,
    pub slot: CheckpointSlot,
    pub body: CheckpointBody,
}

/// What a restore brings back: her blocks, her token history, and each of her checkpoints that came back too.
pub(in crate::inference::backends::persona_scheduler) struct Restored {
    pub blocks: Blocks,
    pub held: Vec<i32>,
    pub checkpoints: Vec<RestoredCheckpoint>,
}

/// Her checkpoint back from a restart, bound to her restored cells, with its place: a warm handle read from her `.ckp`
/// file as ever, or — when her stop sealed it and its companion record came back whole — her header plus the adopted
/// extent her rows lie in (card ef91d28c).
pub(in crate::inference::backends::persona_scheduler) struct RestoredCheckpoint {
    pub end: usize,
    pub slot: CheckpointSlot,
    pub body: CheckpointBody,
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
    #[error("a taken point's handle says nothing of itself")]
    NoHeader,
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
    pub(in crate::inference::backends::persona_scheduler) fn take_custody(&mut self, persona: uuid::Uuid) -> io::Result<()> {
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
            return Err(RestoreRefusal::KvGone { path: path.clone() }); // cold: refusal path of a restore
        }
        let mut blocks = tier.restore(id, &self.path(&mind.record), kv.as_deref(), mind.generation)?;
        // each checkpoint alone: one that does not come back is a probe, and the rest still do. A sealed point's
        // companion record — derived from her `.ckp` name through the one file owner (Codex's Q2 ruling) — says which
        // slab file its rows lie in; an interrupted pair (one of the two files there) loses its point by probe, never
        // her blocks or history. All sealed points are adopted by ONE `restore_kept` call: a second for a slab already
        // live is refused, and each header read back is verified against the recorded digest before any rewind could
        // read its rows — a mismatch loses that point, probed, and the rest still come back.
        let lost = |slot: CheckpointSlot, end: usize, why: String| {
            continuum_base::probe!(class = "persona.engine.checkpoint_not_restored", persona = %mind.persona, end = end as u64, slot = ?slot, why = %why, "a checkpoint of hers did not come back; a rewind past it re-prefills from the one below")
        }; // cold: a restore-time loss, once per point that does not come back
        let mut restored: Vec<Option<RestoredCheckpoint>> = mind.checkpoints.iter().map(|_| None).collect();
        let mut sealed_ats: Vec<(usize, KeptAt)> = Vec::new();
        for (at, kept) in mind.checkpoints.iter().enumerate() {
            let end = kept.end as usize;
            match std::fs::read(self.path(&companion_name(&kept.file))) {
                Ok(bytes) => match companion_record(&bytes) {
                    Some(record) => sealed_ats.push((at, record)), // her rows are adopted below, once for the stream
                    None => lost(kept.slot, end, "her companion record is not one of ours".to_string()),
                },
                Err(source) if source.kind() == io::ErrorKind::NotFound => {
                    // no companion: a warm entry, as ever — read back into her restored blocks
                    match self.restore_checkpoint(&mut blocks, kept, mind.generation, held.len()) {
                        Ok(handle) => restored[at] = Some(RestoredCheckpoint { body: CheckpointBody::Warm(handle), end, slot: kept.slot }),
                        Err(reason) => lost(kept.slot, end, reason.to_string()),
                    }
                }
                Err(source) => lost(kept.slot, end, format!("her companion record could not be read: {source}")),
            }
        }
        if !sealed_ats.is_empty() {
            let ats: Vec<KeptAt> = sealed_ats.iter().map(|(_, at)| *at).collect(); // cold: a restore from disk at engine start
            let taken = blocks.restore_kept(&ats, &self.dir, mind.generation);
            for refused in taken.lost {
                for point in refused.points {
                    continuum_base::probe!(class = "persona.engine.checkpoint_not_restored", persona = %mind.persona, end = point.end, slot = point.slot, why = %refused.why, "a checkpoint of hers did not come back; a rewind past it re-prefills from the one below"); // cold: a restore-time loss
                }
            }
            for point in taken.points {
                let Some((entry, record)) = sealed_ats.iter().find(|(_, recorded)| recorded.slot == point.at.slot && recorded.end == point.at.end) else { continue }; // a point with no entry of hers binds to nothing — cold: never today
                let (kept, end) = (&mind.checkpoints[*entry], record.end as usize);
                // Her header file read back binds the handle to her restored cells exactly as a take would (the fork's
                // file version 3 says where the rows are); the digest then proves these are the rows her stop sealed.
                let bound = self.restore_checkpoint(&mut blocks, kept, mind.generation, held.len())
                    .and_then(|handle| handle.header().map(|header| (handle, header)).ok_or(CheckpointLoss::NoHeader));
                match bound {
                    Ok((handle, header)) => {
                        let seal = Seal { generation: mind.generation, mind: MindId { persona: PersonaId(mind.persona), epoch: Epoch(mind.epoch) }, slot: record.slot, end: record.end, basis: &mind.basis, header };
                        if point.sealed_by(&seal) {
                            restored[*entry] = Some(RestoredCheckpoint { body: CheckpointBody::Sealed { blocks: handle, rows: point.rows }, end, slot: kept.slot });
                        } else {
                            lost(kept.slot, end, "her rows are not the ones her stop sealed".to_string()); // the extent drops with this arm: its run returns to her slab
                        }
                    }
                    Err(reason) => lost(kept.slot, end, reason.to_string()),
                }
            }
        }
        Ok(Restored { blocks, held, checkpoints: restored.into_iter().flatten().collect() }) // cold: a restore from disk at engine start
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
        let refused = |source| RestoreRefusal::Tokens { path: path.clone(), source }; // cold: built only when a restore is refused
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
        let Leaving { persona, epoch, basis, genes, mut blocks, held, checkpoints, answered } = her;
        self.take_custody(persona).map_err(HandOverError::Custody)?;
        let tokens = generation.tokens(persona);
        // her history's own bytes, written as they lie in memory: no per-token encode, no staging copy
        continuum_host::durable::write_replace(&self.path(&tokens), bytemuck::cast_slice(held)).map_err(HandOverError::Tokens)?;
        // her checkpoints before her blocks go: the fork checks each against them as they are; one that is not written
        // is a probe, and the rest still go
        let began = std::time::Instant::now();
        // A sealed point crosses this stop as its extent does (card ef91d28c; Codex on #6451: no new fork verb — a
        // start reads the header back and rewinds from the adopted extent's bytes). Her `.ckp` header file is written
        // first while the fork still checks it against her blocks as they are, then every surrendered extent goes to
        // `Blocks::hand_over_kept` in one call: each point ends kept or lost by name, and each kept point's companion
        // record is durable beside its header before the manifest can name them (Codex's Q2 ruling). Her warm
        // boundaries cross as ever; nothing of hers is read into memory for any handover.
        let generation_number = generation.number();
        let bytes: u64 = checkpoints.iter().map(|kept| match &kept.body { CheckpointBody::Warm(warm) => warm.bytes() as u64, CheckpointBody::Sealed { rows, .. } => rows.len() as u64 }).sum(); // cold: a stop, once per mind
        let mut sealed: Vec<continuum_persona_llama::Leaving<'_>> = Vec::new();
        let mut crossed: Vec<PreservedCheckpoint> = Vec::new();
        for LeavingCheckpoint { end, slot, body } in checkpoints {
            match body {
                CheckpointBody::Warm(warm) => {
                    let file = generation.checkpoint(persona, end);
                    let written = holds_exactly(&warm, end, held.len()).and_then(|()| blocks.hand_over_checkpoint(&warm, &self.path(&file), generation_number).map_err(CheckpointLoss::from));
                    match written {
                        Ok(()) => crossed.push(PreservedCheckpoint { file, end: end as u64, slot }),
                        Err(lost) => continuum_base::probe!(class = "persona.engine.checkpoint_not_preserved", persona = %persona, end = end as u64, slot = ?slot, why = %lost, "a checkpoint of hers was not handed over; a rewind past it after the restart re-prefills from the one below"), // cold: a stop-time loss, once per point that would not write
                    }
                }
                CheckpointBody::Sealed { blocks: warm, rows } => {
                    let file = generation.checkpoint(persona, end);
                    let written = holds_exactly(&warm, end, held.len())
                        .and_then(|()| warm.header().ok_or(CheckpointLoss::NoHeader))
                        .and_then(|header| blocks.hand_over_checkpoint(&warm, &self.path(&file), generation_number).map_err(CheckpointLoss::from).map(|()| header));
                    match written {
                        Ok(header) => sealed.push(continuum_persona_llama::Leaving {
                            seal: Seal { generation: generation_number, mind: MindId { persona: PersonaId(persona), epoch: Epoch(epoch) }, slot: slot.index(), end: end as u64, basis: &basis, header },
                            rows,
                        }),
                        // A point that would not write loses by probe; its extent drops with this arm and its run
                        // returns to her slab. Her `.ckp` was never written, so no pair is interrupted here.
                        Err(lost) => continuum_base::probe!(class = "persona.engine.checkpoint_not_preserved", persona = %persona, end = end as u64, slot = ?slot, why = %lost, "a checkpoint of hers was not handed over; a rewind past it after the restart re-prefills from the one below"), // cold: a stop-time loss, once per point that would not write
                    }
                }
            }
        }
        let handed = blocks.hand_over_kept(sealed, &self.dir, generation_number); // cold: a hand-over to disk at a stop or fault
        for at in handed.kept {
            let Some(slot) = CheckpointSlot::from_index(at.slot) else { continue }; // a number we did not issue is not ours — cold: never today
            let file = generation.checkpoint(persona, at.end as usize);
            match continuum_host::durable::write_replace(&self.path(&companion_name(&file)), &companion_bytes(&at)) {
                Ok(()) => crossed.push(PreservedCheckpoint { file, end: at.end, slot }),
                // The pair is interrupted: the manifest names neither file, and the header this publish's sweep
                // reclaims — one point lost by probe, never her blocks.
                Err(source) => continuum_base::probe!(class = "persona.engine.checkpoint_not_preserved", persona = %persona, end = at.end, slot = at.slot, why = %source, "a sealed point's companion record was not written; the point does not cross this stop"), // cold: a stop-time loss, once per refused write
            }
        }
        for refused in handed.lost {
            for point in refused.points {
                continuum_base::probe!(class = "persona.engine.checkpoint_not_preserved", persona = %persona, end = point.end, slot = point.slot, why = %refused.why, "a sealed point did not cross this stop; a rewind past it after the restart re-prefills from the one below"); // cold: a stop-time loss
            }
        }
        let checkpoints = crossed; // cold: every point the manifest will name is durable beside its header before it can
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
            answered: answered.map(|(request, end)| super::PreservedAnswer { request, end: end as u64 }),
        })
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
        assert_eq!(preserved.read_tokens("her.tok", 3).expect("test: whole"), held); // expect: the test's own precondition
        let torn = preserved.read_tokens("her.tok", 4).expect_err("test: torn is refused"); // expect: the test's own precondition
        assert!(matches!(torn, RestoreRefusal::TokenLength { found: 12, count: 4, expected: 16, .. }), "{torn}");
        assert!(!torn.names_nothing(), "a torn history is still on disk: its entry is held");
        // regression for the M5 2026-12-12: entries naming histories deleted at 14:02Z were refused and held at every start
        let gone = preserved.read_tokens("gone.tok", 3).expect_err("test: a missing history is refused"); // expect: the test's own precondition
        assert!(gone.names_nothing(), "a history that is gone names nothing: its entry is retired, never held");
        assert!(RestoreRefusal::KvGone { path: preserved.path("gone.kv") }.names_nothing(), "a KV file that is gone names nothing either");
    }
}
