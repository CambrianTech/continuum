//! THE VISION DEMAND owner (card ea0cc485): what each vision model's sidecar must hold on this
//! node, from the needs its requests were measured at admission (`vision_admission`) before any
//! server saw them. The sidecar's window is this need, never a guessed constant: with no recorded
//! need no sidecar runs, a larger need relaunches it, and a later boot sizes it at once.
//!
//! Not one-way: the need is a HIGH QUANTILE (SAGE's `Fraction::P95`) over a window of the latest
//! admitted needs (SAGE's `Window`), so one outlier image does not hold the sidecar large for the
//! whole retention. A request above that quantile still fits: while its admission holds a
//! [`DemandLease`], the published need covers it, and the reconcile grows the sidecar to it.
//! A shrink never kills a serving sidecar: `vision_sidecar::ensure_sidecar` keeps any incumbent
//! whose served window holds the need, so a smaller need takes effect only when the sidecar is
//! next launched (it died, its model changed, it grew for a larger need, or the core restarted).
//!
//! Keyed latest-wins state: a `watch` the serving reconcile reads on its existing tick (no second
//! reader, no timer). The windows' samples are saved through the one saved-state contract
//! (`state/vision-demand.json`), one record per vision model, so a restart sizes from them.

use std::collections::{BTreeMap, VecDeque};
use std::num::{NonZeroU32, NonZeroUsize};
use std::sync::LazyLock;

use continuum_sage::decide::{Fraction, Window};
use continuum_saved_state::{OwnedFile, Rebuildable, Retention, SavedState, Singleton, Store};

/// What one vision request needs from the sidecar, and what the sidecar is sized to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct VisionNeed {
    /// The served window: its counted prompt plus its own `max_tokens`, plus the one token the
    /// engine keeps free (it refuses a total equal to the window, `n_tokens >= n_ctx`).
    pub window: NonZeroU32,
    /// For a non-causal projector, the most tokens one image has become: its tokens attend both
    /// ways, so they decode in ONE micro-batch that must hold them (`ubatch::largest_fitting`).
    /// `None` for a causal projector, whose image tokens split across micro-batches.
    pub ubatch_floor: Option<NonZeroU32>,
}

impl VisionNeed {
    /// The need that covers both `self` and `other`, field by field.
    fn covering(self, other: VisionNeed) -> VisionNeed {
        VisionNeed { window: self.window.max(other.window), ubatch_floor: self.ubatch_floor.max(other.ubatch_floor) }
    }
}

/// How many admitted needs a model's quantile is taken over: SAGE's own count of the finished
/// turns a mind's turn-length prediction remembers (`lane_history::Views`, "a working session's
/// worth"), so the sidecar follows the current activity's images, not every image ever seen.
fn retains() -> NonZeroUsize {
    continuum_sage::decide::cases::lane_history::Views::default().turns
}

/// One model's admitted needs and the admissions still waiting on the sidecar.
struct ModelDemand {
    windows: Window,
    /// The floors of a non-causal projector's needs; `None` for a model whose projector is causal.
    floors: Option<Window>,
    /// The same samples in arrival order: what a restart replays.
    samples: VecDeque<VisionNeed>,
    in_flight: BTreeMap<u64, VisionNeed>,
}

impl ModelDemand {
    fn new() -> Self {
        Self { windows: Window::new(retains()), floors: None, samples: VecDeque::new(), in_flight: BTreeMap::new() }
    }

    fn observe(&mut self, need: VisionNeed) {
        self.windows.observe(f64::from(need.window.get()));
        // A causal projector has no floor: its model keeps no floor window at all.
        if let Some(floor) = need.ubatch_floor {
            self.floors.get_or_insert_with(|| Window::new(retains())).observe(f64::from(floor.get()));
        }
        if self.samples.len() == self.windows.retains() {
            self.samples.pop_front();
        }
        self.samples.push_back(need);
    }

    /// The P95 of the admitted needs, covering every admission still waiting; `None` with neither.
    fn need(&self) -> Option<VisionNeed> {
        let quantile = |window: &Window| window.quantile(Fraction::P95).value().map(|v| v as u32);
        let ubatch_floor = self.floors.as_ref().and_then(quantile).and_then(NonZeroU32::new);
        let settled = quantile(&self.windows).and_then(NonZeroU32::new).map(|window| VisionNeed { window, ubatch_floor });
        self.in_flight.values().copied().chain(settled).reduce(VisionNeed::covering)
    }
}

/// A vision model's registry id, as this owner keys its demand.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct VisionModel(String);

impl VisionModel {
    fn of(model: &str) -> Self {
        Self(model.to_string())
    }
}

/// Every vision model's demand: the pure owner behind the process-wide state.
#[derive(Default)]
struct Demand {
    models: BTreeMap<VisionModel, ModelDemand>,
    next_lease: u64,
}

impl Demand {
    fn from_samples(saved: BTreeMap<String, Vec<VisionNeed>>) -> Self {
        let mut demand = Self::default();
        for (model, samples) in saved {
            let record = demand.models.entry(VisionModel(model)).or_insert_with(ModelDemand::new);
            samples.into_iter().for_each(|need| record.observe(need));
        }
        demand
    }

    fn samples(&self) -> BTreeMap<String, Vec<VisionNeed>> {
        self.models.iter().map(|(model, record)| (model.0.clone(), record.samples.iter().copied().collect())).collect()
    }

    /// Record an admitted need and hold it in flight until its lease is released.
    fn admit(&mut self, model: &str, need: VisionNeed) -> u64 {
        let lease = self.next_lease;
        self.next_lease += 1;
        let record = self.models.entry(VisionModel::of(model)).or_insert_with(ModelDemand::new);
        record.observe(need);
        record.in_flight.insert(lease, need);
        lease
    }

    fn release(&mut self, model: &str, lease: u64) {
        if let Some(record) = self.models.get_mut(&VisionModel::of(model)) {
            record.in_flight.remove(&lease);
        }
    }

    fn needs(&self) -> BTreeMap<String, VisionNeed> {
        self.models.iter().filter_map(|(model, record)| record.need().map(|need| (model.0.clone(), need))).collect()
    }
}

static DEMAND: LazyLock<parking_lot::Mutex<Demand>> =
    LazyLock::new(|| parking_lot::Mutex::new(Demand::from_samples(STORE.load_rebuildable(&Singleton, &()))));

static NEEDS: LazyLock<tokio::sync::watch::Sender<BTreeMap<String, VisionNeed>>> =
    LazyLock::new(|| tokio::sync::watch::Sender::new(DEMAND.lock().needs()));

/// Republish the needs; returns whether they changed.
fn publish(needs: BTreeMap<String, VisionNeed>) -> bool {
    NEEDS.send_if_modified(|published| {
        let changed = *published != needs;
        *published = needs;
        changed
    })
}

/// An admitted request for one vision model, held while it waits on the sidecar: the published need
/// covers it until it is dropped.
pub struct DemandLease {
    model: String,
    lease: u64,
}

impl Drop for DemandLease {
    fn drop(&mut self) {
        let needs = {
            let mut demand = DEMAND.lock();
            demand.release(&self.model, self.lease);
            demand.needs()
        };
        publish(needs);
    }
}

/// A request for `model` was counted at `need`: record it, publish the need it leaves, and hold it
/// in flight for as long as the returned lease lives.
pub fn admit(model: &str, need: VisionNeed) -> DemandLease {
    let (lease, needs, samples) = {
        let mut demand = DEMAND.lock();
        let lease = demand.admit(model, need);
        (lease, demand.needs(), demand.samples())
    };
    if publish(needs) {
        continuum_base::probe!(
            class = "vision.demand.changed",
            model = model,
            window = need.window.get(),
            ubatch_floor = ?need.ubatch_floor,
            "an admitted vision request moved the published need: the reconcile sizes the sidecar to it"
        );
    }
    STORE.save_rebuildable(&Singleton, &(), &samples);
    DemandLease { model: model.to_string(), lease }
}

/// The need `model`'s sidecar is sized to: the P95 of its admitted needs, covering every admission
/// waiting on it; `None` = never asked.
pub fn need_for(model: &str) -> Option<VisionNeed> {
    NEEDS.borrow().get(model).copied()
}

/// This node's admitted vision needs per model, in arrival order, saved through the one
/// saved-state contract.
struct Needs;
impl SavedState for Needs {
    const KIND: &'static str = "vision-demand";
    const FORMAT: u32 = 2;
    const RETENTION: Retention = Retention::PerKey { bound: "one file per node, one record per vision model, each bounded by its window's retention" };
    type Key = Singleton;
    type Contract = ();
    type Value = BTreeMap<String, Vec<VisionNeed>>;
    type Medium = OwnedFile;
}
impl Rebuildable for Needs {}

static STORE: LazyLock<Store<Needs>> = LazyLock::new(crate::inference::node_state::store);

#[cfg(test)]
mod tests {
    use super::*;

    const VL: &str = "vl";

    fn need(window: u32, floor: Option<u32>) -> VisionNeed {
        VisionNeed {
            window: NonZeroU32::new(window).expect("test window is nonzero"),
            ubatch_floor: floor.and_then(NonZeroU32::new),
        }
    }

    // what this catches (Fable's review): a need that only grows, so one outlier image holds the
    // sidecar large for the whole retention; and the outlier itself left unserved by a quantile
    // that excludes it. While its admission waits, the published need covers it (the reconcile
    // grows to it, and admission's wait is for exactly that window); once it is served and the
    // window has moved on, the need falls back below it.
    #[test]
    fn an_outlier_is_served_then_falls_out_of_the_need() {
        let mut demand = Demand::default();
        let outlier = need(12_000, Some(3_000));
        let lease = demand.admit("vl", outlier);
        assert_eq!(demand.needs().get(VL), Some(&outlier), "the waiting outlier is covered: it is admitted, not refused");
        demand.release("vl", lease);
        for _ in 0..retains().get() - 1 {
            let small = demand.admit("vl", need(1_400, Some(800)));
            demand.release("vl", small);
        }
        let settled = demand.needs().get(VL).copied().expect("admitted needs publish one");
        assert_eq!(settled, need(1_400, Some(800)), "P95 over the window: the lone outlier no longer sizes the sidecar");
        // Another large request still fits: while it waits, the need covers it again.
        let again = demand.admit("vl", need(9_000, None));
        assert_eq!(demand.needs().get(VL).map(|n| n.window.get()), Some(9_000));
        demand.release("vl", again);
    }

    // what this catches: a restarted core forgetting the needs it measured, so its sidecar waits
    // for the first image again, or replaying them into a different quantile than it published.
    #[test]
    fn the_needs_survive_a_reboot() -> std::io::Result<()> {
        let mut before = Demand::default();
        for window in [1_400, 1_500, 1_600] {
            let lease = before.admit("smolvlm", need(window, Some(866)));
            before.release("smolvlm", lease);
        }
        let after = Demand::from_samples(before.samples());
        assert_eq!(after.needs(), before.needs(), "the replayed window publishes the same need");
        let dir = tempfile::tempdir()?;
        continuum_saved_state::round_trip::every_outcome::<Needs>(dir.path(), Singleton, (), None, before.samples());
        Ok(())
    }
}
