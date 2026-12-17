//! What the Core's streams cost, as its own engines reported it, kept across core restarts through the one saved-state
//! contract (`state/stream-cost.state`).
//!
//! The launch decides how many minds the Core binds at once (`host_fit::WholeWindows::that_fit`) BEFORE an engine runs,
//! but only a running engine knows how it holds its minds' KV and what its streams cost: whether each mind's KV is a block
//! over her own mapped file the device views in place (`KvHolding::PerMind`, unified memory) or device memory copied in
//! (`Shared`, the 5090: `buffer_from_host_ptr` false, 122 resident copy-ins; Codex 2026-12-16), and the context and
//! compute bytes its streams took. The serving daemon learned the holding only after a launch and a core restart forgot
//! it, so every boot priced a PerMind stream as a whole window of resident KV and the M5 served one stream.
//!
//! Each engine reports at its launch and at every turn's end (its compute reserve grows with the rows minds reach); the
//! record keeps, per model, the holding and the most context-plus-compute seen at each stream count, under the geometry
//! it ran (micro-batch, window). A changed geometry or holding replaces the model's record; a changed backend, KV type or
//! paged layout ([`PAGED_LAYOUT`]) is a new world, loaded `Diverged`.

use std::collections::BTreeMap;
use std::sync::LazyLock;

use continuum_saved_state::{positional, Contract, Encoded, OwnedFile, Positional, Rebuildable, Retention, SavedState, Singleton, Store, Undecodable, Unencodable};

use crate::inference::kv_cache_plan::ServingBackend;
use crate::inference::weight_residency::KvHolding;

/// The fork's paged-context layout: raised whenever what a stream reserves changes shape (sage b42af9ac9: the reserve
/// follows the rows minds reach, the QSA indexer's pools with it), so a cost measured under an older layout stands for none.
pub const PAGED_LAYOUT: u32 = 1;

/// What a stream's cost holds under, node-wide.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct CostContract {
    pub backend: ServingBackend,
    /// The resolved KV cache type (`f16`, `q8_0`, `q4_0`).
    pub cache_type: String,
    pub layout: u32,
}

/// Written by position; a load names the first field that differs.
impl Encoded for CostContract {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), Unencodable> {
        positional::encode(self, out)
    }
    fn decode(bytes: &[u8]) -> Result<Self, Undecodable> {
        positional::decode(bytes)
    }
}

impl Contract for CostContract {
    fn diverged(&self, saved: &Self) -> Option<&'static str> {
        if self.backend != saved.backend {
            Some("backend")
        } else if self.cache_type != saved.cache_type {
            Some("cache_type")
        } else if self.layout != saved.layout {
            Some("layout")
        } else {
            None
        }
    }
}

impl CostContract {
    /// The contract this node serves under now.
    pub fn live() -> Self {
        let kv = crate::inference::kv_cache_plan::resolve();
        CostContract { backend: kv.backend, cache_type: kv.cache_type, layout: PAGED_LAYOUT }
    }
}

/// The geometry a model's engine ran: a cost measured under another stands for none.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Geometry {
    pub n_ubatch: u32,
    /// One stream's window, in tokens.
    pub window: u32,
}

/// One model's measured stream cost, keyed by its model file (the scheduler's `SchedulerConfig::model`).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct StreamCost {
    pub geometry: Geometry,
    pub holding: KvHolding,
    /// The most context-plus-compute device bytes an engine of this many streams reported.
    pub fixed: BTreeMap<u32, u64>,
}

impl StreamCost {
    /// What `streams` streams take beyond the weights: the line between the measured counts on either side of it, past
    /// the largest the whole record's bytes per added stream, below the smallest that count's own bytes. From one count
    /// alone, its bytes per stream, an upper bound until a second count runs. `None` when none.
    ///
    /// A reading also grows with the rows its minds had reached, so a count that ran only shallow reads low. More
    /// streams never take less, so the price runs over the readings that stand ([`Self::in_order`]). The M5, 2026-12-17: 9.4 / 17.9 / 10.3 /
    /// 25.8 GB at 1 / 3 / 4 / 5 streams; the 15.4 GB between 4 and 5 priced two streams above three, and the Core
    /// stepped one mind at a time.
    pub fn bytes_for(&self, streams: u32) -> Option<u64> {
        let points = self.in_order();
        let (&(first, least), &(last, most)) = (points.first()?, points.last()?);
        let per_added = |from: (u32, u64), to: (u32, u64)| (to.1 - from.1) / u64::from(to.0 - from.0);
        if streams <= first {
            return Some(least);
        }
        if streams > last {
            let marginal = match first == last {
                true => most / u64::from(last.max(1)),
                false => per_added((first, least), (last, most)),
            };
            return Some(most.saturating_add(u64::from(streams - last).saturating_mul(marginal)));
        }
        points.windows(2).find(|pair| streams <= pair[1].0).map(|pair| match streams == pair[1].0 {
            true => pair[1].1,
            false => pair[0].1 + u64::from(streams - pair[0].0) * per_added(pair[0], pair[1]),
        })
    }

    /// The readings that stand, by count: one below a smaller count's ran only shallow, and says nothing of its own.
    fn in_order(&self) -> Vec<(u32, u64)> {
        let mut most = 0;
        self.fixed
            .iter()
            .map(|(&count, &bytes)| (count, bytes))
            .filter(|&(_, bytes)| {
                let stands = bytes >= most;
                most = bytes.max(most);
                stands
            })
            .collect()
    }
}

/// Every model's stream cost under one contract.
#[derive(Debug, Clone, PartialEq)]
struct Costs {
    contract: CostContract,
    models: BTreeMap<String, StreamCost>,
}

impl Costs {
    fn of(&self, model: &str, contract: &CostContract, geometry: Geometry) -> Option<&StreamCost> {
        (&self.contract == contract).then(|| self.models.get(model)).flatten().filter(|cost| cost.geometry == geometry)
    }

    /// `fixed` bytes reported by an engine of `streams` streams; `true` when the record changed.
    fn observe(&mut self, model: &str, contract: &CostContract, geometry: Geometry, holding: KvHolding, streams: u32, fixed: u64) -> bool {
        if self.contract != *contract {
            *self = Costs { contract: contract.clone(), models: BTreeMap::new() };
        }
        let fresh = || StreamCost { geometry, holding, fixed: BTreeMap::new() };
        let cost = self.models.entry(model.to_string()).or_insert_with(fresh);
        let replaced = cost.geometry != geometry || cost.holding != holding;
        if replaced {
            *cost = fresh();
        }
        let held = cost.fixed.entry(streams).or_insert(0);
        let raised = fixed > *held;
        *held = (*held).max(fixed);
        replaced || raised
    }
}

struct StreamCosts;
impl SavedState for StreamCosts {
    const KIND: &'static str = "stream-cost";
    const FORMAT: u32 = 1;
    const RETENTION: Retention = Retention::PerKey { bound: "one file per node, one record per model the Core has served" };
    type Key = Singleton;
    type Contract = CostContract;
    type Value = Positional<BTreeMap<String, StreamCost>>;
    type Medium = OwnedFile;
}
/// A cost is re-measured by the next launch: a node with none prices from nothing.
impl Rebuildable for StreamCosts {}

static STORE: LazyLock<Store<StreamCosts>> = LazyLock::new(crate::inference::node_state::store);

static COSTS: LazyLock<parking_lot::Mutex<Costs>> = LazyLock::new(|| {
    let contract = CostContract::live();
    let models = std::sync::Arc::unwrap_or_clone(STORE.load_rebuildable(&Singleton, &contract)).0;
    parking_lot::Mutex::new(Costs { contract, models })
});

/// A running engine, as the record knows it: what it reports is keyed by these.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Engine {
    pub geometry: Geometry,
    pub holding: KvHolding,
    pub streams: u32,
}

impl Engine {
    /// Its device said `context` and `compute` bytes (at its launch, or a turn's end as the reserve grows).
    pub fn reported(&self, model: &str, context: u64, compute: u64) {
        observe(model, self.geometry, self.holding, self.streams, context.saturating_add(compute));
    }
}

/// `model`'s measured stream cost at `geometry` under the contract the next launch serves on; `None` before any report.
pub fn measured(model: &str, geometry: Geometry) -> Option<StreamCost> {
    COSTS.lock().of(model, &CostContract::live(), geometry).cloned()
}

/// A running engine of `streams` streams at `geometry` reported `fixed` context-plus-compute bytes and its holding.
pub fn observe(model: &str, geometry: Geometry, holding: KvHolding, streams: u32, fixed: u64) {
    let saved = {
        let mut costs = COSTS.lock();
        costs.observe(model, &CostContract::live(), geometry, holding, streams, fixed).then(|| Costs::clone(&costs))
    };
    if let Some(costs) = saved {
        // Written outside the lock; a failed save is the trunk's to probe and retry on the next change.
        STORE.save_rebuildable(&Singleton, &costs.contract, &Positional(costs.models));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIB: u64 = 1 << 20;

    fn contract(layout: u32) -> CostContract {
        CostContract { backend: ServingBackend::Metal, cache_type: "q4_0".into(), layout }
    }

    fn geometry() -> Geometry {
        Geometry { n_ubatch: 2048, window: 1_048_576 }
    }

    // what this catches: a core restart forgetting how its engine holds KV (every boot priced a PerMind stream as a
    // whole window and the M5 served one), and a cost from another backend, KV type or paged layout loading as this one.
    #[test]
    fn a_stream_cost_survives_a_restart_and_no_other_contract_inherits_it() {
        let Ok(dir) = tempfile::tempdir() else { panic!("a temp dir") };
        let cost = StreamCost { geometry: geometry(), holding: KvHolding::PerMind, fixed: BTreeMap::from([(1, 2_229 * MIB)]) };
        continuum_saved_state::round_trip::every_outcome::<StreamCosts>(
            dir.path(),
            Singleton,
            contract(PAGED_LAYOUT),
            Some(contract(PAGED_LAYOUT + 1)),
            Positional(BTreeMap::from([("m".to_string(), cost)])),
        );
    }

    // what this catches: a price that is not the measurement where one exists, one count's bytes not read as an upper
    // bound per stream, and a record that survives a changed geometry or holding
    // (the 5090 is Shared; a Metal record must never price it).
    #[test]
    fn the_price_is_the_measurement_the_line_between_and_only_under_its_geometry() {
        let mut costs = Costs { contract: contract(PAGED_LAYOUT), models: BTreeMap::new() };
        let live = contract(PAGED_LAYOUT);
        assert!(costs.observe("m", &live, geometry(), KvHolding::PerMind, 1, 2_229 * MIB));
        let one = costs.of("m", &live, geometry()).cloned();
        assert_eq!(one.as_ref().and_then(|c| c.bytes_for(1)), Some(2_229 * MIB));
        assert_eq!(one.as_ref().and_then(|c| c.bytes_for(4)), Some(4 * 2_229 * MIB), "one count: its bytes per stream");
        // the M5, sage b42af9ac9: 1 / 2 / 4 streams = 2,229 / 2,293 / 2,549 MiB of context plus compute
        costs.observe("m", &live, geometry(), KvHolding::PerMind, 2, 2_293 * MIB);
        costs.observe("m", &live, geometry(), KvHolding::PerMind, 4, 2_549 * MIB);
        assert!(!costs.observe("m", &live, geometry(), KvHolding::PerMind, 2, 2_200 * MIB), "a smaller reading never lowers it");
        let three = costs.of("m", &live, geometry()).cloned();
        assert_eq!(three.as_ref().and_then(|c| c.bytes_for(4)), Some(2_549 * MIB));
        assert_eq!(three.as_ref().and_then(|c| c.bytes_for(3)), Some(2_421 * MIB), "between two counts: the line between them");
        assert_eq!(three.as_ref().and_then(|c| c.bytes_for(7)), Some(2_549 * MIB + 3 * (320 * MIB / 3)), "past the counts: the record's bytes per added stream");
        assert_eq!(costs.of("m", &live, Geometry { n_ubatch: 512, ..geometry() }), None, "another geometry inherits nothing");
        assert!(costs.observe("m", &live, geometry(), KvHolding::Shared, 1, 9_000 * MIB));
        assert_eq!(costs.of("m", &live, geometry()).map(|c| (c.holding, c.fixed.len())), Some((KvHolding::Shared, 1)), "a changed holding replaces the record");
        assert_eq!(costs.of("m", &contract(PAGED_LAYOUT + 1), geometry()), None, "another layout inherits nothing");
    }

    // what this catches: the M5's own record (2026-12-17), where 4 streams had run only shallow: two streams priced
    // above what three measured, so every launch bound one mind and no step ever carried two.
    #[test]
    fn a_count_that_ran_shallow_never_prices_fewer_streams_above_more() {
        let cost = StreamCost {
            geometry: geometry(),
            holding: KvHolding::PerMind,
            fixed: BTreeMap::from([(1, 9_417_912_384), (3, 17_857_402_368), (4, 10_325_855_840), (5, 25_757_252_000)]),
        };
        let prices: Vec<u64> = (1..=6).filter_map(|streams| cost.bytes_for(streams)).collect();
        assert!(prices.windows(2).all(|pair| pair[0] <= pair[1]), "more streams never take less: {prices:?}");
        assert_eq!(prices[1], (prices[0] + prices[2]) / 2, "two lie halfway between one and three");
        assert_eq!(prices[3], prices[2] + (prices[4] - prices[2]) / 2, "the shallow count is priced between its neighbours, not at three's");
    }
}
