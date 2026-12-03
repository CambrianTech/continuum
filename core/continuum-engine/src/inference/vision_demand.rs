//! THE VISION DEMAND owner (card ea0cc485): the largest request each vision model has been asked
//! to serve on this node, measured at admission (`vision_admission`) before any server sees it.
//! The vision sidecar's window is this need, never a guessed constant: with no recorded need no
//! sidecar runs, a larger need relaunches it at the new window, and a later boot sizes it at once.
//!
//! Keyed latest-wins state: a `watch` the serving reconcile reads on its existing tick (no second
//! reader, no timer), saved through the one saved-state contract (`state/vision-demand.json`),
//! one record per vision model, so it never grows past the models the node has served.

use std::collections::BTreeMap;
use std::num::NonZeroU32;
use std::sync::LazyLock;

use continuum_saved_state::{OwnedFile, Rebuildable, Retention, SavedState, Singleton, Store};

/// What one vision model has been asked to hold: the most any one request needed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct VisionNeed {
    /// The served window the largest request needs: its counted prompt plus its own
    /// `max_tokens`, plus the one token the engine keeps free (it refuses a total equal to the
    /// window, `n_tokens >= n_ctx`).
    pub window: NonZeroU32,
    /// For a non-causal projector, the most tokens one image has become: its tokens attend both
    /// ways, so they decode in ONE micro-batch that must hold them (`ubatch::largest_fitting`).
    /// `None` for a causal projector, whose image tokens split across micro-batches.
    pub ubatch_floor: Option<NonZeroU32>,
}

impl VisionNeed {
    /// The need that covers both `self` and `seen`, when `seen` asks for more of either; `None`
    /// when the recorded need already holds it (nothing to publish, nothing to relaunch).
    pub fn grown_by(self, seen: VisionNeed) -> Option<VisionNeed> {
        let covered = VisionNeed {
            window: self.window.max(seen.window),
            ubatch_floor: self.ubatch_floor.max(seen.ubatch_floor),
        };
        (covered != self).then_some(covered)
    }
}

/// The need a model's record becomes after `seen`; `None` when it does not change.
fn merged(recorded: Option<VisionNeed>, seen: VisionNeed) -> Option<VisionNeed> {
    match recorded {
        Some(recorded) => recorded.grown_by(seen),
        None => Some(seen),
    }
}

static NEEDS: LazyLock<tokio::sync::watch::Sender<BTreeMap<String, VisionNeed>>> =
    LazyLock::new(|| tokio::sync::watch::Sender::new(STORE.load_rebuildable(&Singleton, &())));

/// A request for `model` was counted at `seen`. Records and publishes it when it asks for more
/// than the recorded need, and says whether it did (the reconcile then sizes the sidecar to it).
pub fn observe(model: &str, seen: VisionNeed) -> bool {
    let mut snapshot = None;
    NEEDS.send_if_modified(|needs| match merged(needs.get(model).copied(), seen) {
        Some(grown) => {
            needs.insert(model.to_string(), grown);
            snapshot = Some(needs.clone());
            true
        }
        None => false,
    });
    let Some(snapshot) = snapshot else { return false };
    continuum_base::probe!(
        class = "vision.demand.grew",
        model = model,
        window = seen.window.get(),
        ubatch_floor = ?seen.ubatch_floor,
        "a vision request needs more than the recorded need: the reconcile sizes the sidecar to it"
    );
    STORE.save_rebuildable(&Singleton, &(), &snapshot);
    true
}

/// The largest need recorded for `model`, this boot or an earlier one; `None` = never asked.
pub fn need_for(model: &str) -> Option<VisionNeed> {
    NEEDS.borrow().get(model).copied()
}

/// This node's vision needs per model, saved through the one saved-state contract.
struct Needs;
impl SavedState for Needs {
    const KIND: &'static str = "vision-demand";
    const FORMAT: u32 = 1;
    const RETENTION: Retention = Retention::PerKey { bound: "one file per node, one record per vision model it has been asked to serve" };
    type Key = Singleton;
    type Contract = ();
    type Value = BTreeMap<String, VisionNeed>;
    type Medium = OwnedFile;
}
impl Rebuildable for Needs {}

static STORE: LazyLock<Store<Needs>> = LazyLock::new(crate::inference::node_state::store);

#[cfg(test)]
mod tests {
    use super::*;

    fn need(window: u32, floor: Option<u32>) -> VisionNeed {
        VisionNeed {
            window: NonZeroU32::new(window).expect("test window is nonzero"),
            ubatch_floor: floor.and_then(NonZeroU32::new),
        }
    }

    // what this catches: a sidecar sized to the LATEST request instead of the largest (a small
    // describe after a large one would shrink the window and relaunch into the next large one's
    // overflow), and a no-op observation republishing (a relaunch nobody needed).
    #[test]
    fn the_need_only_grows_and_an_unchanged_need_publishes_nothing() {
        assert_eq!(merged(None, need(900, None)), Some(need(900, None)), "the first request is the need");
        let recorded = need(1_400, Some(866));
        assert_eq!(merged(Some(recorded), need(900, Some(300))), None, "a smaller request changes nothing");
        assert_eq!(merged(Some(recorded), recorded), None, "the same request changes nothing");
        assert_eq!(merged(Some(recorded), need(2_000, Some(300))), Some(need(2_000, Some(866))), "each field keeps its largest");
        assert_eq!(merged(Some(need(2_000, None)), need(900, Some(866))), Some(need(2_000, Some(866))), "a floor first seen grows the need");
    }

    // what this catches: a restarted core forgetting the need it measured, so its sidecar waits
    // for the first image again (or a malformed file read as a need): every outcome of the
    // saved-state contract, for this kind.
    #[test]
    fn the_need_survives_a_reboot() -> std::io::Result<()> {
        let dir = tempfile::tempdir()?;
        let needs = BTreeMap::from([("smolvlm".to_string(), need(1_403, Some(866)))]);
        continuum_saved_state::round_trip::every_outcome::<Needs>(dir.path(), Singleton, (), None, needs);
        Ok(())
    }
}
