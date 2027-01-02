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
use continuum_persona_llama::{Blocks, HandOverRefusal, KeptAt, KeptBackRefusal, KeptContent, KeptSeal, KeptTake, Seal, UnifiedTier};
use llama::{PersonaCheckpoint, PersonaRefusal};

use crate::inference::backends::persona_scheduler::driver::history::{CheckpointBody};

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

/// What a stop's checkpoints cost one mind, by the way each crosses: a warm point is written whole from host memory; a
/// sealed one is its header, then its slab's sync and rename with the stream's others, then its companion record.
#[derive(Default)]
struct CrossingCost {
    warm_attempted: u64,
    warm_crossed: u64,
    warm_bytes: u64,
    warm: std::time::Duration,
    sealed_attempted: u64,
    sealed_crossed: u64,
    /// Sealed points by what this core knew of their rows as they left: hashed at this stop, known from the bytes
    /// (taken or proved at a rewind since the start), or still the claim the stop before recorded, unread.
    sealed_fresh: u64,
    sealed_known: u64,
    sealed_claimed: u64,
    sealed_headers: std::time::Duration,
    slabs: std::time::Duration,
    companions: std::time::Duration,
    /// Making every name placed for her durable, once.
    names: std::time::Duration,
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
    pub answered: Option<(continuum_types::ai::types::RequestId, usize)>,
    /// Restored claims her rewinds proved from the bytes since this core started (`History::proved`).
    pub proved: u64,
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
    #[error(transparent)]
    KeptBack(#[from] KeptBackRefusal),
    #[error("its record is not the one its stop sealed for this rung, end, basis, header and rows")]
    SealMismatch,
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

/// What a manifest entry's companion record says it is (Codex on #6502): parsed bytes that NAME THIS ENTRY — slot and
/// end compared here, before `restore_kept` could adopt another point's rows under these coordinates. A swapped or
/// mismatched companion is refused at the door; pure over its inputs, so the proofs run without a fork.
enum CompanionClass {
    Sealed(KeptAt),
    Refused(String), // cold: built only when a companion refuses its entry
}

fn classify_companion(bytes: &[u8], entry_slot: u32, entry_end: u64) -> CompanionClass {
    match companion_record(bytes) {
        None => CompanionClass::Refused("her companion record is not one of ours".to_string()), // cold: a refusal path at a restore from disk
        Some(record) if record.slot == entry_slot && record.end == entry_end => CompanionClass::Sealed(record),
        Some(_) => CompanionClass::Refused("her companion record names another point than the manifest entry does".to_string()), // cold: a refusal path at a restore from disk
    }
}

/// A stateful header whose handle holds no rows of its own is a sealed point's file with its companion gone (§548's
/// proof, Codex on #6502): it can never rewind from itself, so it does not come back as Warm via NotFound. Stateless
/// points hold no state and pass; ordinary warm takes hold their rows and pass. Pure over its inputs: the proof runs
/// without a fork.
fn sealed_header_without_rows(header_has_state: Option<bool>, handle_bytes: usize) -> bool {
    header_has_state == Some(true) && handle_bytes == 0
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
        // slab file its rows lie in, and it must NAME THIS ENTRY: slot and end are compared here, before `restore_kept`
        // could adopt another point's rows under these coordinates. A stateful header that comes back holding no rows
        // of its own is a sealed point whose companion is gone — it never serves as Warm. Verification itself stays
        // lazy (§548, Codex on #6502): each adopted point carries its proof to its first rewind; boot reads no row for
        // a digest. An interrupted pair loses its point by probe, never her blocks or history.
        let lost = |slot: u32, end: usize, why: String| {
            continuum_base::probe!(class = "persona.engine.checkpoint_not_restored", persona = %mind.persona, end = end as u64, slot = ?slot, why = %why, "a checkpoint of hers did not come back; a rewind past it re-prefills from the one below")
        }; // cold: a restore-time loss, once per point that does not come back — the ONE site every refusal names
        let mut restored: Vec<Option<RestoredCheckpoint>> = mind.checkpoints.iter().map(|_| None).collect(); // cold: sized to her entries at a restore from disk
        let mut sealed_ats: Vec<(usize, KeptAt)> = Vec::new();
        let mut inline: Vec<usize> = Vec::new(); // cold: her entries whose files hold their rows, at a restore from disk
        for (at, kept) in mind.checkpoints.iter().enumerate() {
            let end = kept.end as usize;
            match std::fs::read(self.path(&companion_name(&kept.file))) {
                Ok(bytes) => match classify_companion(&bytes, kept.slot.index(), kept.end) {
                    CompanionClass::Sealed(record) => sealed_ats.push((at, record)), // her rows are adopted below, once for the stream
                    CompanionClass::Refused(why) => lost(kept.slot.index(), end, why),
                },
                // no companion: her file holds its own rows. Read into her slab below, once the stop's slabs are back.
                Err(source) if source.kind() == io::ErrorKind::NotFound => inline.push(at),
                Err(source) => lost(kept.slot.index(), end, format!("her companion record could not be read: {source}")), // cold: a restore-time loss
            }
        }
        if !sealed_ats.is_empty() {
            let ats: Vec<KeptAt> = sealed_ats.iter().map(|(_, at)| *at).collect(); // cold: a restore from disk at engine start
            let taken = blocks.restore_kept(&ats, &self.dir, mind.generation);
            for refused in taken.lost {
                for point in refused.points {
                    lost(point.slot, point.end as usize, refused.why.to_string()); // cold: a restore-time loss — through the one site above
                }
            }
            for point in taken.points {
                let Some((entry, record)) = sealed_ats.iter().find(|(_, recorded)| recorded.slot == point.at.slot && recorded.end == point.at.end) else { continue }; // a point with no entry of hers binds to nothing — cold: never today
                let (kept, end) = (&mind.checkpoints[*entry], record.end as usize);
                // Her header file read back binds the handle to her restored cells exactly as a take would (the fork's
                // file version 3 says where the rows are). The proof travels with the point to its first rewind (§548,
                // lazy per Codex on #6502): boot reads no row for a digest here.
                let bound = self.restore_checkpoint(&mut blocks, kept, mind.generation, held.len())
                    .and_then(|handle| handle.header().map(|header| (handle, header)).ok_or(CheckpointLoss::NoHeader));
                // Her record is held only when it is whole: the outer seal of the stop she was handed over at must be
                // the one these values, this extent's length and the recorded rows digest give, so a record carrying
                // another point's values is lost here and never sealed again at a later stop (Codex, 2027-01-01). A
                // point a stop of the first layout left is read once and checked as that stop sealed it, so it is
                // known from its bytes. Nothing is written for it here, and that stop's generation stands under every
                // takeover until this core's own stop is published (`takeover.rs`).
                let content = bound.and_then(|(handle, header)| {
                    let seal = Seal { generation: mind.generation, mind: MindId { persona: PersonaId(mind.persona), epoch: Epoch(mind.epoch) }, slot: record.slot, end: record.end, basis: &mind.basis, header };
                    let content = match point.at.seal {
                        KeptSeal::Rows { .. } => point.claim(&seal).map(KeptContent::Claimed).ok_or(CheckpointLoss::SealMismatch)?,
                        KeptSeal::First(_) => point.converted(&seal).map(KeptContent::Known).ok_or(CheckpointLoss::SealMismatch)?,
                    };
                    Ok((handle, content))
                });
                match content {
                    Ok((handle, content)) => restored[*entry] = Some(RestoredCheckpoint { body: CheckpointBody::Sealed { blocks: handle, rows: point.rows, content }, end, slot: kept.slot }),
                    Err(reason) => lost(kept.slot.index(), end, reason.to_string()), // cold: a restore-time loss
                }
            }
        }
        // A point whose file holds its rows comes back sealed: the rows go from the file straight into an extent of
        // her slab and the handle holds her header alone, so it waits in file-backed pages and leaves at the next stop
        // with her slab instead of being written whole again (the M5, 2027-01-01: 158 such points, 10.5 GB and 24.6 s
        // of a stop). After the stop's own slabs are taken back, so its room is never opened under one of theirs.
        for at in inline {
            let kept = &mind.checkpoints[at];
            let end = kept.end as usize;
            match self.restore_checkpoint_kept(&mut blocks, kept, mind.generation, held.len()) {
                // a stateful header holding no rows is a sealed point's file with its companion gone: never Warm
                Ok(CheckpointBody::Warm(handle)) if sealed_header_without_rows(handle.header().map(|header| header.has_state), handle.bytes()) => lost(kept.slot.index(), end, "her sealed header came back without its companion; a stateful point with no rows cannot rewind from itself".to_owned()), // cold: a restore-time loss
                Ok(body) => restored[at] = Some(RestoredCheckpoint { body, end, slot: kept.slot }),
                Err(reason) => lost(kept.slot.index(), end, reason.to_string()), // cold: a restore-time loss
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

    /// Her checkpoint from `kept` whose file holds its rows: landed in an extent of her slab and sealed as a fresh
    /// take is (read under this core's hands, hashed once at the stop that hands it over), or as its handle alone when
    /// the file has no rows to land.
    fn restore_checkpoint_kept(&self, blocks: &mut Blocks, kept: &PreservedCheckpoint, generation: u64, held: usize) -> Result<CheckpointBody, CheckpointLoss> {
        let mut checkpoint = PersonaCheckpoint::new().ok_or(CheckpointLoss::NoMemory)?;
        let taken = blocks.restore_checkpoint_kept(&mut checkpoint, &self.path(&kept.file), generation)?;
        holds_exactly(&checkpoint, kept.end as usize, held)?;
        Ok(match taken {
            KeptTake::Rows(rows) => CheckpointBody::Sealed { blocks: checkpoint, rows, content: KeptContent::Fresh },
            KeptTake::Stateless | KeptTake::Ordinary => CheckpointBody::Warm(checkpoint),
        })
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
        let Leaving { persona, epoch, basis, genes, mut blocks, held, checkpoints, answered, proved } = her;
        self.take_custody(persona).map_err(HandOverError::Custody)?;
        let tokens = generation.tokens(persona);
        // her history's own bytes, written as they lie in memory: no per-token encode, no staging copy
        let writing = std::time::Instant::now();
        continuum_host::durable::write_replace(&self.path(&tokens), bytemuck::cast_slice(held)).map_err(HandOverError::Tokens)?;
        let tokens_took = writing.elapsed();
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
        // What each way of crossing costs this stop, apart (card 27fa2c58: one figure covered a warm point's whole write
        // and a sealed one's header, slab sync and companion, so a 164 s stop could not say which it was). Attempted
        // counts every point of that kind; crossed, the ones the manifest will name.
        let mut cost = CrossingCost::default();
        // every header and companion of hers is placed through this, and their names made durable once, below: a
        // directory sync a file was 7.5 s of a 461-point stop (the M5, 2027-01-01)
        let mut placing = continuum_host::durable::Placing::in_dir(&self.dir).map_err(HandOverRefusal::Io)?;
        let mut sealed: Vec<continuum_persona_llama::Leaving<'_>> = Vec::new();
        let mut crossed: Vec<PreservedCheckpoint> = Vec::new();
        let mut losses: Vec<(u64, u32, String)> = Vec::new(); // cold: a stop's refused points, named at the one probe below
        for LeavingCheckpoint { end, slot, body } in checkpoints {
            match body {
                CheckpointBody::Warm(warm) => {
                    let file = generation.checkpoint(persona, end, slot);
                    let writing = std::time::Instant::now();
                    cost.warm_attempted += 1;
                    let written = holds_exactly(&warm, end, held.len()).and_then(|()| blocks.hand_over_checkpoint(&warm, std::path::Path::new(&file), generation_number, &mut placing).map_err(CheckpointLoss::from));
                    cost.warm += writing.elapsed();
                    if written.is_ok() {
                        (cost.warm_crossed, cost.warm_bytes) = (cost.warm_crossed + 1, cost.warm_bytes + warm.bytes() as u64);
                    }
                    match written {
                        Ok(()) => crossed.push(PreservedCheckpoint { file, end: end as u64, slot }),
                        Err(why) => losses.push((end as u64, slot.index(), why.to_string())), // cold: a stop-time loss, collected for the one probe below
                    }
                }
                // What this core knows of her rows leaves with them: a known or claimed digest is sealed over under
                // this generation unread, and only rows never hashed are read, once, by the handover.
                CheckpointBody::Sealed { blocks: warm, rows, content } => {
                    let file = generation.checkpoint(persona, end, slot);
                    let heading = std::time::Instant::now();
                    cost.sealed_attempted += 1;
                    match content {
                        KeptContent::Fresh => cost.sealed_fresh += 1,
                        KeptContent::Known(_) => cost.sealed_known += 1,
                        KeptContent::Claimed(_) => cost.sealed_claimed += 1,
                    }
                    let written = holds_exactly(&warm, end, held.len())
                        .and_then(|()| warm.header().ok_or(CheckpointLoss::NoHeader))
                        .and_then(|header| blocks.hand_over_checkpoint(&warm, std::path::Path::new(&file), generation_number, &mut placing).map_err(CheckpointLoss::from).map(|()| header));
                    cost.sealed_headers += heading.elapsed();
                    match written {
                        Ok(header) => sealed.push(continuum_persona_llama::Leaving {
                            seal: Seal { generation: generation_number, mind: MindId { persona: PersonaId(persona), epoch: Epoch(epoch) }, slot: slot.index(), end: end as u64, basis: &basis, header },
                            rows,
                            content,
                        }),
                        // A point that would not write loses by name; its extent drops with this arm and its run
                        // returns to her slab. Her `.ckp` was never written, so no pair is interrupted here.
                        Err(why) => losses.push((end as u64, slot.index(), why.to_string())), // cold: a stop-time loss, collected for the one probe below
                    }
                }
            }
        }
        let syncing = std::time::Instant::now();
        let handed = blocks.hand_over_kept(sealed, &self.dir, generation_number); // cold: a hand-over to disk at a stop or fault
        cost.slabs = syncing.elapsed();
        let within = handed.cost;
        let pairing = std::time::Instant::now();
        for at in handed.kept {
            let Some(slot) = CheckpointSlot::from_index(at.slot) else { continue }; // a number we did not issue is not ours — cold: never today
            let file = generation.checkpoint(persona, at.end as usize, slot);
            let Some(record) = companion_bytes(&at) else { continue }; // a handover seals in this layout alone — cold: never today
            match placing.write_replace(std::path::Path::new(&companion_name(&file)), &record) {
                Ok(()) => {
                    cost.sealed_crossed += 1;
                    crossed.push(PreservedCheckpoint { file, end: at.end, slot })
                }
                // The pair is interrupted: the manifest names neither file, and the header this publish's sweep
                // reclaims — one point lost by name, never her blocks.
                Err(source) => losses.push((at.end, at.slot, source.to_string())), // cold: a stop-time loss, collected for the one probe below
            }
        }
        cost.companions = pairing.elapsed();
        // until this returns Ok no name placed above is durable, so none of them is named: a failed fence loses her
        // points by name and never her blocks
        let fencing = std::time::Instant::now();
        if let Err(source) = placing.fence() {
            for unnamed in crossed.drain(..) {
                losses.push((unnamed.end, unnamed.slot.index(), source.to_string())); // cold: a stop-time loss, collected for the one probe below
            }
            (cost.warm_crossed, cost.sealed_crossed) = (0, 0);
        }
        cost.names = fencing.elapsed();
        for refused in handed.lost {
            for point in refused.points {
                losses.push((point.end, point.slot, refused.why.to_string())); // cold: a stop-time loss, collected for the one probe below
            }
        }
        for (end, slot, why) in losses {
            continuum_base::probe!(class = "persona.engine.checkpoint_not_preserved", persona = %persona, end = end, slot = ?slot, why = %why, "a checkpoint of hers was not handed over; a rewind past it after the restart re-prefills from the one below"); // cold: a stop-time loss, once per point
        }
        let checkpoints = crossed; // cold: every point the manifest will name is durable beside its header before it can
        let (record, kv) = (generation.record(persona), generation.kv(persona));
        // her blocks last (record durable, KV synced, unmapped and renamed), timed with her history's write beside her
        // checkpoints: on the M5's 00:17Z stop of 2027-01-02 these two were about 40 s of 55 s over 50 streams, unsaid
        let checkpoints_took = began.elapsed();
        let moving = std::time::Instant::now();
        let moved = blocks.hand_over(&self.path(&record), &self.path(&kv), generation.number());
        // each stage of her blocks' hand-over, absent when it was refused: that stop spent 34.7 s of 52 s here
        let (staged, ms) = (moved.as_ref().ok().copied(), |took: std::time::Duration| took.as_millis() as u64);
        let in_file = staged.and_then(|staged| staged.kv);
        continuum_base::probe!(class = "persona.engine.checkpoints_preserved", persona = %persona, count = checkpoints.len() as u64, bytes, took_ms = checkpoints_took.as_millis() as u64, tokens_ms = tokens_took.as_millis() as u64, blocks_ms = moving.elapsed().as_millis() as u64, sight_ms = staged.map(|staged| ms(staged.sight)), record_write_ms = staged.map(|staged| ms(staged.record_write)), record_fence_ms = staged.map(|staged| ms(staged.record_fence)), release_ms = staged.map(|staged| ms(staged.release)), kv_flush_ms = in_file.map(|file| ms(file.flush)), kv_unmap_ms = in_file.map(|file| ms(file.unmap)), kv_place_ms = in_file.map(|file| ms(file.place)), warm_attempted = cost.warm_attempted, warm_crossed = cost.warm_crossed, warm_bytes = cost.warm_bytes, warm_ms = cost.warm.as_millis() as u64, sealed_attempted = cost.sealed_attempted, sealed_crossed = cost.sealed_crossed, sealed_fresh = cost.sealed_fresh, sealed_known = cost.sealed_known, sealed_claimed = cost.sealed_claimed, proved_at_rewind = proved, sealed_header_ms = cost.sealed_headers.as_millis() as u64, slab_ms = cost.slabs.as_millis() as u64, slab_digest_ms = within.digested.as_millis() as u64, slab_digest_bytes = within.digested_bytes, slab_flush_ms = within.flushed.as_millis() as u64, slab_name_ms = within.named.as_millis() as u64, companion_ms = cost.companions.as_millis() as u64, names_ms = cost.names.as_millis() as u64, "her checkpoints handed over with her blocks");
        let in_kv = moved?.kv.is_some();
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
    // moving one mind's files. A core of this build is the store's one writer (`Preserved::at`), so the contender
    // here is what that cannot exclude: a core of a build from before the store's writer lock, still running and
    // holding her custody the only way it knows. This core is refused her until that one ends, and then takes her.
    #[test]
    fn a_mind_held_by_a_core_that_predates_the_store_lock_is_refused_until_it_ends() {
        let dir = tempfile::tempdir().expect("test: a temp dir"); // expect: the test's own precondition
        let her = uuid::Uuid::from_u128(9);
        let older = continuum_host::durable::lock_path(&dir.path().join(format!("{her}.custody")), false).expect("test: the older core holds her"); // expect: the test's own precondition
        let mut core = Preserved::at(dir.path().to_path_buf()).expect("test: a store"); // expect: the test's own precondition
        let refused = core.take_custody(her).expect_err("test: this core is refused her"); // expect: the test's own precondition
        assert_eq!(refused.kind(), io::ErrorKind::WouldBlock, "{refused}");
        core.take_custody(uuid::Uuid::from_u128(10)).expect("test: another mind is free"); // expect: the test's own precondition
        drop(older); // the older core ends (its process exits): the OS releases her lock
        core.take_custody(her).expect("test: then this core takes her"); // expect: the test's own precondition
        core.take_custody(her).expect("test: held already is held"); // expect: the test's own precondition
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

    // what this catches (Codex on #6502): a companion record that does not NAME its entry — swapped between two
    // points, or stamped under another manifest slot — adopted before `restore_kept` ever sees it. The comparison is
    // pure over its inputs: these proofs run without a fork.
    #[test]
    fn a_companion_that_names_another_point_is_refused_before_adoption() {
        let at = KeptAt { slot: 2, end: 40, slab: 0, slab_bytes: 128, place: continuum_blocks::slab::Place { at: 0, len: 64 }, seal: KeptSeal::Rows { rows: continuum_persona_llama::RowsDigest::recorded([7; 32]), outer: [9; 32] } };
        let Some(bytes) = companion_bytes(&at) else { panic!("test: a record of this layout is written") }; // expect: the record her stop would have written
        assert_eq!(companion_record(&bytes), Some(at), "both digests read back as written");
        // a stop of the first layout wrote one digest: it reads back as that layout's, and nothing writes it again
        let mut first = [5u8; 76];
        first[..4].copy_from_slice(&1u32.to_le_bytes());
        first[4..44].copy_from_slice(&bytes[4..44]);
        let old = companion_record(&first);
        assert_eq!(old, Some(KeptAt { seal: KeptSeal::First([5; 32]), ..at }));
        assert_eq!(old.as_ref().and_then(companion_bytes), None);
        assert_eq!(companion_record(&bytes[..76]), None, "this layout cut to the first one's length is neither");
        assert!(matches!(classify_companion(&bytes, at.slot, at.end), CompanionClass::Sealed(_)), "the entry it was written for adopts it");
        let mismatched = classify_companion(&bytes, 3, at.end); // expect: a companion stamped under another manifest slot
        assert!(matches!(&mismatched, CompanionClass::Refused(why) if why.contains("another point")), "a mismatched slot refuses: a swapped companion binds nothing");
        assert!(matches!(classify_companion(&bytes, at.slot, 80), CompanionClass::Refused(_)), "a mismatched end refuses");
        assert!(matches!(classify_companion(b"not a companion record", 2, 40), CompanionClass::Refused(_)), "foreign bytes refuse — an interrupted pair's half is a probe, never a guess");
        assert!(matches!(classify_companion(&bytes[..107], 2, 40), CompanionClass::Refused(_)), "a torn record refuses");
    }

    // what this catches (Codex on #6502): a missing `.kept` for a sealed header accepted as Warm via NotFound — the
    // point would serve a rewind that must refuse by type. A stateful header holding no rows of its own is refused;
    // a stateless point (no recurrent rows) and an ordinary warm take (rows in hand) both pass.
    #[test]
    fn a_sealed_header_without_rows_is_never_accepted_as_warm() {
        assert!(sealed_header_without_rows(Some(true), 0), "a stateful header with no rows of its own is a sealed point's file");
        assert!(!sealed_header_without_rows(Some(true), 64), "an ordinary warm take holds its rows");
        assert!(!sealed_header_without_rows(Some(false), 0), "a stateless point rewinds from no bytes and passes as Warm");
        assert!(!sealed_header_without_rows(None, 0), "nothing taken says nothing either way — the caller's own checks name it");
    }
}
