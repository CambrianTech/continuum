//! Cooled rungs (card ef91d28c): a rung's bytes go to her file once, at the moment its take is kept, and the owned
//! buffer goes with the write — ~63 MiB of anonymous memory per rung on the M5's Qwen3.6-35B-A3B, 85 copies across
//! parked minds once 5.6 GB of swap. The file lies in the same tracked dir a stop hands her blocks over in (its disk
//! reporter weighs what moves there), under names no manifest sweep claims (.ckpr is not one of its suffixes) and no
//! stop generation reuses: one file per cooling, named by the generation stamped inside it. Warming reads it back
//! through her blocks — the fork checks the whole file (owner, epoch, layout, that generation, positions her cells
//! hold) and binds it as a take would — and the cold body's Drop removes the file: written once, read once.

use super::history::ColdRung;

/// Why a rung's bytes could not be written to her file: the rung stays warm exactly as before (probed at the seam).
#[derive(Debug)]
pub(super) enum CoolRefused {
    /// The tracked persona-blocks dir is not registered on this node: nowhere for them to lie.
    NoStore,
    /// The fork refused the write — a receipt no longer holds against her blocks (uncut since at or below its
    /// position) — named by its own refusal.
    Fork(llama::PersonaRefusal),
    /// Her file was written but could not be made durable: nothing is lost, this rung stays warm as before.
    Durable(std::io::Error),
}

/// Why a cooled rung could not be read back: nothing is lost (the file and the ladder entry stand as they were), but
/// this rewind cannot happen from it — her turn degrades as it already does for a failed rewind.
#[derive(Debug)]
pub(super) enum WarmRefused {
    /// No memory for its rows right now.
    NoMemory,
    /// The fork refused the read — another mind's or epoch's file, another stop's generation, positions her cells do
    /// not hold — named by its own refusal.
    Fork(llama::PersonaRefusal),
    /// It came back holding a different position than the rung it was written for: never rewound from as one.
    Misaligned { expected: usize, got: Option<u32> },
}

/// Cool one taken checkpoint into her file — the driver calls this where its blocks and the buffer are both hers.
/// The generation is fresh at every cooling (a stop's own are uuid-random): no two rungs alias, no stop reuses one.
pub(super) fn cool(blocks: &continuum_persona_llama::Blocks, taken: &llama::PersonaCheckpoint, persona: uuid::Uuid, end: usize) -> Result<ColdRung, CoolRefused> {
    let dir = continuum_kernel::system_resources::disk_reporters::tracked_dir("persona-blocks").ok_or(CoolRefused::NoStore)?;
    let (high, low) = uuid::Uuid::new_v4().as_u64_pair();
    let generation = high ^ low;
    let file = dir.path().join(format!("{persona}.{end}.{generation:016x}.ckpr"));
    // The same verified write the stop's checkpoint handover uses, against her live blocks — reuse of that one
    // method is why a cooling also fences; a runtime file is never read across restarts, so nothing needs more.
    blocks.hand_over_checkpoint(taken, &file, generation).map_err(|why| match why {
        continuum_persona_llama::HandOverRefusal::Record(refusal) => CoolRefused::Fork(refusal),
        continuum_persona_llama::HandOverRefusal::Io(e) => CoolRefused::Durable(e),
    })?;
    continuum_base::probe!(class = "persona.engine.rung_cooled", persona = %persona, end = end as u64, bytes = taken.bytes() as u64, "a rung's bytes lie in her file now; the owned buffer went with the write");
    Ok(ColdRung { file, generation })
}

/// Warm one cooled rung back into memory through her blocks. `expected_end` is the rung's end — the position it must
/// come back holding, as a take would have (the same alignment a fresh capture is held to at its keep). The caller's
/// snapshot materializing around these bytes removes the file: read once.
pub(super) fn warm(blocks: &mut continuum_persona_llama::Blocks, file: &std::path::Path, generation: u64, expected_end: usize) -> Result<llama::PersonaCheckpoint, WarmRefused> {
    let mut taken = llama::PersonaCheckpoint::new().ok_or(WarmRefused::NoMemory)?;
    blocks.restore_checkpoint(&mut taken, file, generation).map_err(WarmRefused::Fork)?;
    match taken.pos() {
        Some(pos) if pos as usize + 1 == expected_end => {
            continuum_base::probe!(class = "persona.engine.rung_rewarmed", path = %file.display(), generation = generation, expected_end = expected_end as u64, "a cooled rung's bytes came back through her blocks; its file went with the body");
            Ok(taken)
        }
        got => Err(WarmRefused::Misaligned { expected: expected_end, got }),
    }
}