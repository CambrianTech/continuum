//! The node's call history (`continuum_sage::call::history`) kept across restarts, as learned state through the one
//! saved-state contract (SAVED-STATE.md), so a restarted node still knows how long each verb goes quiet and her calls
//! can stall and release her act (MIND-PARTS §8d slice 1). Restored once when cognition starts, saved at every
//! checkpoint the node already takes (periodic, explicit, final). Loading it changes only what calls are watched
//! against: no call runs because of it.

use std::sync::LazyLock;

use continuum_saved_state::{OwnedFile, Rebuildable, Retention, SavedState, Saved, Singleton, Store, SaveError};

/// The node's call history as bytes (`History::save`).
struct CallHistory;

impl SavedState for CallHistory {
    const KIND: &'static str = "call-history";
    const FORMAT: u32 = 1;
    const RETENTION: Retention = Retention::PerKey { bound: "one file per node, its verbs bounded by the commands it serves" };
    type Key = Singleton;
    type Contract = ();
    type Value = Vec<u8>;
    type Medium = OwnedFile;
}

/// Re-measured by the next calls when absent or unreadable.
impl Rebuildable for CallHistory {}

static STORE: LazyLock<Store<CallHistory>> =
    LazyLock::new(|| Store::new(crate::paths::continuum_home().ok().map(|home| home.join("state"))));

/// What restoring found.
#[derive(Debug, PartialEq, Eq)]
pub enum Restored {
    /// The node's saved history, now watched against.
    Kept,
    /// Nothing saved (a new node, or state it did not write): calls start unwatched until their verbs run.
    Nothing,
    /// Saved bytes the history did not write: refused whole, nothing loaded.
    Unreadable,
}

/// Restore the node's call history from its saved state. Once, when cognition starts, before her hands run.
pub fn restore() -> Restored {
    let bytes = STORE.load_rebuildable(&Singleton, &());
    if bytes.is_empty() {
        return Restored::Nothing;
    }
    match continuum_sage::call::history().load(&bytes) {
        Ok(()) => Restored::Kept,
        Err(continuum_sage::call::Unreadable) => Restored::Unreadable,
    }
}

/// Save the node's call history: at each checkpoint the node takes.
pub fn keep() -> Result<Saved, SaveError> {
    let mut bytes = Vec::new();
    continuum_sage::call::history().save(&mut bytes);
    STORE.save(&Singleton, &(), &bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    // what this catches: the call history's file read as something it is not (absent, corrupt, another format) and
    // half-loaded: every outcome of the saved-state contract, for this kind, through the one shared round trip.
    #[test]
    fn the_call_history_kind_keeps_every_saved_state_outcome() {
        let dir = tempfile::tempdir().unwrap(); // unwrap: test fixture
        let mut bytes = Vec::new();
        continuum_sage::call::history().save(&mut bytes);
        continuum_saved_state::round_trip::every_outcome::<CallHistory>(dir.path(), Singleton, (), None, bytes);
    }
}
