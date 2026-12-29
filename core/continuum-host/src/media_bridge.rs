//! The media bridge beside a core: where it is, and how it travels with the core through a slot.
//!
//! A core starts the bridge program beside itself and speaks one protocol version to it, so the two
//! are one build. Whatever puts a core into a slot puts that build's bridge beside it, and whatever
//! puts the previous core back puts its bridge back. A slot never holds a bridge of another build:
//! where the build made none, the slot's is moved aside and the core runs with no media, which it
//! reports itself (card 24875ab7: a stage that carried only the core left the slot's older bridge beside it).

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

/// The slot code that stages and restores a core (`launchd`) reports its failures as text to callers
/// this crate does not own. This is the one place a refusal here becomes that text; a caller with a
/// typed error of its own matches [`CarryError`] instead.
impl From<CarryError> for String {
    fn from(refused: CarryError) -> String {
        refused.to_string()
    }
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

/// The build's bridge copied beside a slot under its arriving name, with nothing in place changed yet.
/// The copy is the step a full disk refuses, so a stage takes it before it moves the core
/// (Cormac's review of #6724: a refused copy after the core was placed left the new core beside the old bridge).
#[derive(Debug)]
pub struct Arriving {
    made: bool,
    arriving: PathBuf,
    placed: PathBuf,
}

/// Copy the bridge built beside `artifact` to its arriving name beside `slot`. Call it when the core at
/// `artifact` is about to be staged into `slot`, never when the two are one file.
pub fn arrive(artifact: &Path, slot: &Path) -> Result<Arriving, CarryError> {
    let (built, placed) = (beside(artifact), beside(slot));
    // The copy lands under another name first, so the slot never holds half a bridge.
    let arriving = placed.with_extension("new");
    let made = match std::fs::copy(&built, &arriving) {
        Ok(_) => true,
        Err(none) if none.kind() == std::io::ErrorKind::NotFound => false,
        Err(source) => return Err(CarryError::Copy { from: built, to: arriving, source }),
    };
    Ok(Arriving { made, arriving, placed })
}

impl Arriving {
    /// The core is in the slot: put its bridge beside it, the slot's own moved aside as its previous one.
    /// Renames only.
    pub fn place(self) -> Result<Carried, CarryError> {
        let Arriving { made, arriving, placed } = self;
        let kept = previous(&placed);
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
        /// A stage's two bridge steps, as `launchd::live::stage` takes them around the core.
        fn stage(&self) -> Carried {
            let Ok(arriving) = arrive(&self.artifact(), &self.slot()) else { panic!("the bridge did not arrive") };
            let Ok(carried) = arriving.place() else { panic!("the bridge was not placed") };
            carried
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
        assert_eq!(at.stage(), Carried::Placed);
        assert_eq!(at.placed().as_deref(), Some("protocol 3"));

        at.build(Some("protocol 4"));
        assert_eq!(at.stage(), Carried::Placed);
        assert_eq!(at.placed().as_deref(), Some("protocol 4"), "the slot's bridge is the staged build's");

        restore_previous(&at.slot()).expect("rollback");
        assert_eq!(at.placed().as_deref(), Some("protocol 3"), "the previous core gets its own bridge back");
    }

    // what this catches (Cormac's review of #6724): a bridge copy refused after the core was placed left the
    // new core beside the old build's bridge. The copy comes first, and a refused one changes nothing in place.
    #[test]
    fn a_bridge_that_cannot_arrive_leaves_the_slots_pair_as_it_stood() {
        let at = Slot::new();
        at.build(Some("protocol 3"));
        assert_eq!(at.stage(), Carried::Placed);
        at.build(Some("protocol 4"));
        // the arriving name is taken by a directory: the copy is refused as a full disk would refuse it
        std::fs::create_dir(beside(&at.slot()).with_extension("new")).expect("a blocked arriving name");
        let refused = arrive(&at.artifact(), &at.slot());
        assert!(matches!(refused, Err(CarryError::Copy { .. })), "{refused:?}");
        assert_eq!(at.placed().as_deref(), Some("protocol 3"), "the slot's bridge is untouched");
    }

    // what this catches: a build that made no bridge must not leave an older one beside the new core, and
    // rolling back from it, or from a first stage, must not invent or keep a bridge the previous core never had.
    #[test]
    fn a_build_without_a_bridge_leaves_none_beside_the_core_and_rollback_restores_exactly_what_stood() {
        let at = Slot::new();
        at.build(None);
        assert_eq!(at.stage(), Carried::Absent);

        at.build(Some("protocol 3"));
        assert_eq!(at.stage(), Carried::Placed);
        restore_previous(&at.slot()).expect("rollback to a core that had none");
        assert_eq!(at.placed(), None, "the previous core had no bridge: it gets none");

        assert_eq!(at.stage(), Carried::Placed);
        at.build(None);
        assert_eq!(at.stage(), Carried::Withdrawn);
        assert_eq!(at.placed(), None, "no bridge of another build stays beside the staged core");
        restore_previous(&at.slot()).expect("rollback");
        assert_eq!(at.placed().as_deref(), Some("protocol 3"));
    }
}
