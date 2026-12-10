//! Her shadow across a restart (MIND-PARTS §8c, "Kept with her across a restart"). A stop writes a shadow that learned
//! this run as one pair in the preserved home, her weights and her optimizer's flushed block, both named by the stop's
//! generation; her manifest entry names the pair, so the stop's one publish commits it with her blocks, and the
//! manifest's sweep removes a pair no entry names (`preserve.rs` `unreferenced`). A start grows her shadow from the pair
//! her entry names, so her weights and her moments are always of one generation (Codex, 2026-12-07).

use std::io;
use std::path::Path;

use uuid::Uuid;

use crate::inference::backends::persona_scheduler::preserve::{Generation, PreservedShadow};

/// Why her pair was not written at a stop: her entry names the pair kept before, if any.
#[derive(Debug, thiserror::Error)]
pub(in crate::inference::backends::persona_scheduler) enum Unkept {
    #[error("her optimizer's block could not be flushed: {0}")]
    Flush(io::Error),
    #[error("her shadow's weights were not written: {0}")]
    Weights(llama::LearnRefusal),
    #[error("her pair was not made durable: {0}")]
    Durable(io::Error),
}

/// A file just written, fenced through a writable handle (Windows flushes only through one: a read-only handle's sync
/// is refused with OS error 5, Codex on the 5090, 2026-12-07).
fn durable(path: &Path) -> io::Result<()> {
    let file = std::fs::OpenOptions::new().read(true).write(true).open(path)?;
    continuum_host::durable::fence(&file, path)
}

/// Write `adapter` (her shadow's weights) and the block at `block` (her optimizer's, flushed by `flush` first) as her pair
/// of `generation` in `home`, each durable. A failure removes what it wrote: no entry will name it.
pub(in crate::inference::backends::persona_scheduler) fn write(
    home: &Path,
    persona: Uuid,
    generation: Generation,
    adapter: &llama::LoraAdapter,
    block: &Path,
    flush: impl FnOnce() -> io::Result<()>,
) -> Result<PreservedShadow, Unkept> {
    let pair = PreservedShadow { adapter: generation.shadow_adapter(persona), optimizer: generation.shadow_optimizer(persona) };
    let (weights, moments) = (home.join(&pair.adapter), home.join(&pair.optimizer));
    let written = (|| {
        flush().map_err(Unkept::Flush)?;
        adapter.save(&weights).map_err(Unkept::Weights)?;
        durable(&weights).map_err(Unkept::Durable)?;
        std::fs::copy(block, &moments).map_err(Unkept::Durable)?;
        durable(&moments).map_err(Unkept::Durable)
    })();
    if let Err(unkept) = written {
        for path in [&weights, &moments] {
            match std::fs::remove_file(path) {
                Ok(()) => {}
                Err(missing) if missing.kind() == io::ErrorKind::NotFound => {}
                Err(left) => continuum_base::probe!(class = "learning.in_work.unkept_file_left", path = %path.display(), error = %left,
                    "an unwritten pair's file stays in the preserved home until the next publish sweeps it"),
            }
        }
        return Err(unkept);
    }
    Ok(pair)
}
