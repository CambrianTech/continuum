//! Her shadow across a restart (MIND-PARTS §8c, "Next": her shadow suspends and resumes with her unit). A stop keeps her
//! shadow's weights and her optimizer's block as one pair in the preserved home, both named by the stop's generation,
//! and then points her pointer at that generation: the pointer is replaced whole, so a start reads the weights and the
//! moments of one generation or none, never fresh weights beside old moments (Codex, 2026-12-07). A start grows her
//! shadow from the pair her pointer names. Older generations' pairs of hers go once the pointer names the new one.

use std::io;
use std::path::{Path, PathBuf};

use uuid::Uuid;

/// Her kept pair: her shadow's weights and her optimizer's block, of one generation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::inference::backends::persona_scheduler) struct Kept {
    pub(in crate::inference::backends::persona_scheduler) adapter: PathBuf,
    pub(in crate::inference::backends::persona_scheduler) optimizer: PathBuf,
}

/// Why her pair was not kept at a stop: she resumes from the pair kept before, or grows fresh.
#[derive(Debug, thiserror::Error)]
pub(in crate::inference::backends::persona_scheduler) enum Unkept {
    #[error("her optimizer's block could not be flushed: {0}")]
    Flush(io::Error),
    #[error("her shadow's weights were not written: {0}")]
    Weights(llama::LearnRefusal),
    #[error("her optimizer's block was not copied: {0}")]
    Block(io::Error),
    #[error("her pointer was not replaced: {0}")]
    Pointer(io::Error),
}

fn adapter_name(persona: Uuid, generation: u64) -> String {
    format!("{persona}.{generation:016x}.iwa")
}

fn optimizer_name(persona: Uuid, generation: u64) -> String {
    format!("{persona}.{generation:016x}.iwo")
}

fn pointer(home: &Path, persona: Uuid) -> PathBuf {
    home.join(format!("{persona}.iwp"))
}

/// A file just written, fenced through a writable handle (Windows flushes only through one: a read-only handle's sync
/// is refused with OS error 5, Codex on the 5090, 2026-12-07).
fn durable(path: &Path) -> io::Result<()> {
    let file = std::fs::OpenOptions::new().read(true).write(true).open(path)?;
    continuum_host::durable::fence(&file, path)
}

/// The pair her pointer names in `home`, when she has one.
pub(in crate::inference::backends::persona_scheduler) fn kept(home: &Path, persona: Uuid) -> io::Result<Option<Kept>> {
    let bytes = match std::fs::read(pointer(home, persona)) {
        Ok(bytes) => bytes,
        Err(missing) if missing.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(failed) => return Err(failed),
    };
    let generation = <[u8; 8]>::try_from(bytes.as_slice()).map(u64::from_le_bytes).map_err(|_| io::Error::new(io::ErrorKind::InvalidData, format!("her pointer holds {} bytes, not a generation", bytes.len())))?;
    Ok(Some(Kept { adapter: home.join(adapter_name(persona, generation)), optimizer: home.join(optimizer_name(persona, generation)) }))
}

/// Keep `adapter` (her shadow's weights) and the block at `block` (her optimizer's, flushed by `flush` first) as her pair
/// of `generation` in `home`, then point her pointer at it and remove her older pairs. A failure before the pointer moves
/// leaves the pair she had.
pub(in crate::inference::backends::persona_scheduler) fn keep(
    home: &Path,
    persona: Uuid,
    generation: u64,
    adapter: &llama::LoraAdapter,
    block: &Path,
    flush: impl FnOnce() -> io::Result<()>,
) -> Result<(), Unkept> {
    flush().map_err(Unkept::Flush)?;
    let (weights, moments) = (home.join(adapter_name(persona, generation)), home.join(optimizer_name(persona, generation)));
    let written = (|| {
        adapter.save(&weights).map_err(Unkept::Weights)?;
        durable(&weights).map_err(Unkept::Block)?;
        std::fs::copy(block, &moments).map_err(Unkept::Block)?;
        durable(&moments).map_err(Unkept::Block)?;
        continuum_host::durable::write_replace(&pointer(home, persona), &generation.to_le_bytes()).map_err(Unkept::Pointer)
    })();
    if let Err(unkept) = written {
        // her pointer still names the pair she had: this generation's files of hers are no one's
        for path in [&weights, &moments] {
            if let Err(left) = std::fs::remove_file(path).or_else(|missing| if missing.kind() == io::ErrorKind::NotFound { Ok(()) } else { Err(missing) }) {
                continuum_base::probe!(class = "learning.in_work.unkept_file_left", path = %path.display(), error = %left, "an unkept pair's file stays in the preserved home");
            }
        }
        return Err(unkept);
    }
    let ours = [weights, moments];
    let prefix = format!("{persona}.");
    for entry in std::fs::read_dir(home).map_err(Unkept::Pointer)?.flatten() {
        let path = entry.path();
        let older = path.file_name().and_then(|name| name.to_str()).is_some_and(|name| name.starts_with(&prefix) && (name.ends_with(".iwa") || name.ends_with(".iwo")));
        if older && !ours.contains(&path) {
            if let Err(kept) = std::fs::remove_file(&path) {
                continuum_base::probe!(class = "learning.in_work.older_pair_kept", path = %path.display(), error = %kept, "an older pair of her shadow stays in the preserved home");
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    // what this catches (Codex, 2026-12-07): a start pairing fresh weights with old moments, or one generation's weights
    // with another's moments. The pointer names one generation; a pointer of the wrong size is refused, never read as one.
    #[test]
    fn her_pointer_names_one_generations_pair_or_none() {
        let home = std::env::temp_dir().join(format!("in-work-kept-{}", std::process::id()));
        std::fs::create_dir_all(&home).expect("test: a scratch home");
        let her = Uuid::from_u128(7);
        assert_eq!(kept(&home, her).expect("test: no pointer reads"), None);
        continuum_host::durable::write_replace(&pointer(&home, her), &0x2au64.to_le_bytes()).expect("test: a pointer writes");
        let pair = kept(&home, her).expect("test: a pointer reads").expect("test: it names a pair");
        assert_eq!(pair.adapter, home.join(adapter_name(her, 0x2a)));
        assert_eq!(pair.optimizer, home.join(optimizer_name(her, 0x2a)));
        std::fs::write(pointer(&home, her), [1u8, 2, 3]).expect("test: a torn pointer writes");
        assert!(kept(&home, her).is_err(), "a pointer that is not one generation is refused");
        assert!(std::fs::remove_dir_all(&home).is_ok());
    }
}
