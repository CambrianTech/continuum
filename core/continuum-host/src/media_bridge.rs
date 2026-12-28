//! The media bridge beside a core: where it is, and how it travels with the core through a slot.
//!
//! A core starts the bridge program beside itself and speaks one protocol version to it, so the two
//! are one build. Whatever puts a core into a slot puts that build's bridge beside it, and whatever
//! puts the previous core back puts its bridge back. A slot never holds a bridge of another build:
//! where the build made none, the slot's is moved aside and the core runs with no media, which it
//! reports itself (the M5, 2026-12-28: a staged protocol-4 core beside the protocol-3 bridge of the
//! build before it, because the stage carried only the core).

use std::path::{Path, PathBuf};

/// The bridge program beside `core`, as every install and build places it.
pub fn beside(core: &Path) -> PathBuf {
    core.with_file_name(format!("livekit-bridge{}", std::env::consts::EXE_SUFFIX))
}

/// What a stage left beside the slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Carried {
    /// The build's bridge is beside the slot.
    Placed,
    /// The build made no bridge: the slot's was moved aside, so the staged core has none.
    Withdrawn,
    /// The build made none and the slot had none.
    Absent,
}

#[derive(Debug, thiserror::Error)]
pub enum CarryError {
    #[error("cannot move the bridge {from} aside to {to}: {source}")]
    Aside { from: PathBuf, to: PathBuf, #[source] source: std::io::Error },
    #[error("cannot copy the bridge {from} to {to}: {source}")]
    Copy { from: PathBuf, to: PathBuf, #[source] source: std::io::Error },
    #[error("cannot put the bridge {from} in place at {to}: {source}")]
    Place { from: PathBuf, to: PathBuf, #[source] source: std::io::Error },
}

fn previous(bridge: &Path) -> PathBuf {
    bridge.with_extension("prev")
}

/// Move `bridge` to `to` when it exists. A running bridge keeps its file: it is renamed, never written over.
fn aside(bridge: &Path, to: &Path) -> Result<bool, CarryError> {
    match std::fs::rename(bridge, to) {
        Ok(()) => Ok(true),
        Err(gone) if gone.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(source) => Err(CarryError::Aside { from: bridge.to_path_buf(), to: to.to_path_buf(), source }),
    }
}

/// Carry the bridge built beside `artifact` to beside `slot`, the slot's own moved aside as its previous one.
/// Call it when the core at `artifact` is staged into `slot`, never when the two are one file.
pub fn carry(artifact: &Path, slot: &Path) -> Result<Carried, CarryError> {
    let (built, placed) = (beside(artifact), beside(slot));
    let kept = previous(&placed);
    // The copy lands under another name first, so the slot never holds half a bridge.
    let arriving = placed.with_extension("new");
    let made = match std::fs::copy(&built, &arriving) {
        Ok(_) => true,
        Err(none) if none.kind() == std::io::ErrorKind::NotFound => false,
        Err(source) => return Err(CarryError::Copy { from: built, to: arriving, source }),
    };
    // The previous stage's record ends here: what is kept from now on is this slot's bridge, or nothing.
    if let Err(source) = std::fs::remove_file(&kept) {
        if source.kind() != std::io::ErrorKind::NotFound {
            return Err(CarryError::Aside { from: kept.clone(), to: kept, source });
        }
    }
    let had = aside(&placed, &kept)?;
    if !made {
        return Ok(if had { Carried::Withdrawn } else { Carried::Absent });
    }
    std::fs::rename(&arriving, &placed).map_err(|source| CarryError::Place { from: arriving, to: placed, source })?;
    Ok(Carried::Placed)
}

/// The previous core is back in `slot`: put the bridge that stood beside it back too. The refused build's
/// bridge is not kept. Where the previous core had none, the slot is left with none.
pub fn restore_previous(slot: &Path) -> Result<(), CarryError> {
    let placed = beside(slot);
    let kept = previous(&placed);
    let refused = placed.with_extension("failed");
    aside(&placed, &refused)?;
    aside(&kept, &placed)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Slot {
        dir: tempfile::TempDir,
    }

    impl Slot {
        fn new() -> Self {
            let dir = tempfile::tempdir().expect("a scratch directory");
            for part in ["target", "bin"] {
                std::fs::create_dir(dir.path().join(part)).expect("a scratch subdirectory");
            }
            Slot { dir }
        }
        fn artifact(&self) -> PathBuf {
            self.dir.path().join("target").join("continuum-core-server")
        }
        fn slot(&self) -> PathBuf {
            self.dir.path().join("bin").join("continuum-core-server")
        }
        fn build(&self, bridge: Option<&str>) {
            match bridge {
                Some(bytes) => std::fs::write(beside(&self.artifact()), bytes).expect("a built bridge"),
                None => {
                    let _ = std::fs::remove_file(beside(&self.artifact()));
                }
            }
        }
        fn placed(&self) -> Option<String> {
            std::fs::read_to_string(beside(&self.slot())).ok()
        }
    }

    // what this catches (card 24875ab7; the M5 2026-12-28): a stage that carried only the core left the
    // bridge of the build before it beside the new core, and a rollback must bring the old pair back whole.
    #[test]
    fn a_staged_core_has_its_own_builds_bridge_beside_it_and_a_rollback_brings_the_old_one_back() {
        let at = Slot::new();
        at.build(Some("protocol 3"));
        assert_eq!(carry(&at.artifact(), &at.slot()).expect("first stage"), Carried::Placed);
        assert_eq!(at.placed().as_deref(), Some("protocol 3"));

        at.build(Some("protocol 4"));
        assert_eq!(carry(&at.artifact(), &at.slot()).expect("second stage"), Carried::Placed);
        assert_eq!(at.placed().as_deref(), Some("protocol 4"), "the slot's bridge is the staged build's");

        restore_previous(&at.slot()).expect("rollback");
        assert_eq!(at.placed().as_deref(), Some("protocol 3"), "the previous core gets its own bridge back");
    }

    // what this catches: a build that made no bridge must not leave an older one beside the new core, and
    // rolling back from it, or from a first stage, must not invent or keep a bridge the previous core never had.
    #[test]
    fn a_build_without_a_bridge_leaves_none_beside_the_core_and_rollback_restores_exactly_what_stood() {
        let at = Slot::new();
        at.build(None);
        assert_eq!(carry(&at.artifact(), &at.slot()).expect("nothing to carry"), Carried::Absent);

        at.build(Some("protocol 3"));
        assert_eq!(carry(&at.artifact(), &at.slot()).expect("stage"), Carried::Placed);
        restore_previous(&at.slot()).expect("rollback to a core that had none");
        assert_eq!(at.placed(), None, "the previous core had no bridge: it gets none");

        assert_eq!(carry(&at.artifact(), &at.slot()).expect("stage again"), Carried::Placed);
        at.build(None);
        assert_eq!(carry(&at.artifact(), &at.slot()).expect("stage a build with none"), Carried::Withdrawn);
        assert_eq!(at.placed(), None, "no bridge of another build stays beside the staged core");
        restore_previous(&at.slot()).expect("rollback");
        assert_eq!(at.placed().as_deref(), Some("protocol 3"));
    }
}
