//! Cooled rungs (card ef91d28c): a rung's bytes go to her file once, at the moment its take is kept, and the owned
//! buffer goes with the write — ~63 MiB of anonymous memory per rung on the M5's Qwen3.6-35B-A3B, 85 copies across
//! parked minds once 5.6 GB of swap. The file lies in the same tracked dir a stop hands her blocks over in (its disk
//! reporter weighs what moves there), under names no manifest claims and no stop generation reuses: one file per
//! cooling, named by the generation stamped inside it. Warming reads it back through her blocks — the fork checks
//! the whole file (owner, epoch, layout, that generation, positions her cells hold) and binds it as a take would.
//! The file leaves with the stop's publish sweep: preserve.rs counts `.ckpr` among ours, so every rung that exits
//! her ladder is reclaimed at the next stop — written once, read once.

use super::history::ColdRung;

/// Why a rung's bytes could not be written to her file: the rung stays warm exactly as before — her bytes in no
/// file until a later keep succeeds.
#[derive(Debug)]
pub(super) enum CoolRefused {
    /// The tracked persona-blocks dir is not registered on this node: nowhere for them to lie.
    NoStore,
    /// The fork refused the write — a receipt no longer holds against her blocks (uncut since at or below its
    /// position). What it said is not carried: nothing reads past the kind of the refusal, and a field never read
    /// is dead code.
    Fork,
    /// Her file was written but could not be made durable: nothing is lost, this rung stays warm as before.
    Durable,
}

/// Why a cooled rung could not be read back: nothing is lost (the file and the ladder entry stand as they were), but
/// this rewind cannot happen from it — her turn degrades as it already does for a failed rewind.
#[derive(Debug)]
pub(super) enum WarmRefused {
    /// No memory for its rows right now.
    NoMemory,
    /// The fork refused the read — another mind's or epoch's file, another stop's generation, positions her cells do
    /// not hold. What it said is not carried: nothing reads past the kind of the refusal.
    Fork,
    /// It came back holding a different position than the rung it was written for: never rewound from as one.
    Misaligned,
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
        continuum_persona_llama::HandOverRefusal::Record(_) => CoolRefused::Fork,
        continuum_persona_llama::HandOverRefusal::Io(_) => CoolRefused::Durable,
    })?;
    Ok(ColdRung { file, generation })
}

/// Warm one cooled rung back into memory through her blocks. `expected_end` is the rung's end — the position it must
/// come back holding, as a take would have (the same alignment a fresh capture is held to at its keep). The caller's
/// snapshot materializing around these bytes removes the file: read once.
pub(super) fn warm(blocks: &mut continuum_persona_llama::Blocks, file: &std::path::Path, generation: u64, expected_end: usize) -> Result<llama::PersonaCheckpoint, WarmRefused> {
    let mut taken = llama::PersonaCheckpoint::new().ok_or(WarmRefused::NoMemory)?;
    blocks.restore_checkpoint(&mut taken, file, generation).map_err(|_| WarmRefused::Fork)?;
    match taken.pos() {
        Some(pos) if pos as usize + 1 == expected_end => {
            // No probe class here on purpose: log_statements only falls, and a rung's accounting already lies
            // where the disk reporter weighs it. A refusal degrades her turn through its typed path; nothing reads
            // past that.
            Ok(taken)
        }
        _ => Err(WarmRefused::Misaligned),
    }
}