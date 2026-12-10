//! A node's measured SERVING RATES per model (card df58b8b8): the server-total prefill rate
//! and the clean per-stream decode rate at each concurrency, both read off `/slots` by the
//! prefill knee ([`crate::inference::prefill_knee`]) and kept per model, so the rate bar
//! ([`crate::inference::planning::service_rate`]) can judge a model this node is not serving right now.
//!
//! Neither rate comes from a generation's own timings: those count a stream's stalls behind
//! its neighbours' prefill as decode, and read the in-flight count at the stream's end
//! (Cormac on #4489: the M5's 27B decodes ~27 t/s alone, its timings-built curve read 6.7).
//! One record per model in `state/serving-rates.state`, bounded by the models on the node.

use crate::inference::planning::service_rate::ModelRates;
use crate::inference::decode_knee::DecodeCurve;
use crate::inference::prefill_rate::PrefillPoint;
use std::collections::BTreeMap;
use std::sync::LazyLock;
use continuum_saved_state::{OwnedFile, Positional, Rebuildable, Retention, SavedState, Singleton, Store};

/// One model's measured rates.
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize, PartialEq)]
pub struct ServingRates {
    /// Server-total prefill tok/s over busy windows.
    pub prefill: PrefillPoint,
    /// Clean per-stream decode tok/s by streams in flight.
    pub decode: DecodeCurve,
    /// The last prefill knee a busy window measured for this model: the lanes its prefill
    /// serves inside the turn budget (`prefill_knee`). Kept so a restarted core plans with the
    /// measurement instead of the looser decode knee until its first window: on the M5
    /// (2026-10-25) every core restart planned 6-8 lanes from the decode knee, seated 7-8 minds
    /// at once, then measured 3-4 and relaunched the engine to clamp (17:11, 17:26, 17:43,
    /// 17:47, 18:12, 19:04, 19:40, 19:56Z). `None` until a busy window measures one.
    pub prefill_knee: Option<u32>,
}

impl ServingRates {
    /// The rates as the rule reads them: every point with lifetime evidence, fresh or stale
    /// (a node's hardware does not drift overnight), nothing below it.
    pub fn as_model_rates(&self) -> ModelRates {
        let min = crate::inference::decode_knee::MIN_SAMPLES;
        ModelRates {
            prefill_tps: (self.prefill.samples >= crate::inference::prefill_rate::MIN_SAMPLES && self.prefill.tps_ema > 0.0)
                .then_some(self.prefill.tps_ema),
            decode_per_stream: self
                .decode
                .points
                .iter()
                .filter(|(_, p)| p.samples >= min && p.tps_ema > 0.0)
                .map(|(n, p)| (*n, p.tps_ema))
                .collect(),
        }
    }
}

static RATES: LazyLock<parking_lot::Mutex<BTreeMap<String, ServingRates>>> =
    LazyLock::new(|| parking_lot::Mutex::new(std::sync::Arc::unwrap_or_clone(STORE.load_rebuildable(&Singleton, &())).0));

/// A server-total prefill rate measured over one busy window for `model`.
pub fn observe_prefill(model: &str, tps: f64, now_ms: u64) {
    let snapshot = {
        let mut rates = RATES.lock();
        rates.entry(model.to_string()).or_default().prefill.observe(tps, now_ms);
        rates.clone()
    };
    STORE.save_rebuildable(&Singleton, &(), &Positional(snapshot));
}

/// A clean per-stream decode rate for `model` with `streams` in flight.
pub fn observe_decode(model: &str, streams: u32, tps: f64, now_ms: u64) {
    let snapshot = {
        let mut rates = RATES.lock();
        rates.entry(model.to_string()).or_default().decode.observe(streams, tps, now_ms);
        rates.clone()
    };
    continuum_base::probe!(
        class = "serving.rates.clean_decode",
        model = model,
        streams = u64::from(streams),
        tps,
        "a clean decode interval: the same tasks decoding at both reads, none prefilling"
    );
    // written outside the lock (Cormac on #4489); reads are serialized by the knee's
    // in-flight flag, so one writer at a time
    STORE.save_rebuildable(&Singleton, &(), &Positional(snapshot));
}

/// A prefill knee a busy window measured for `model`: kept with its rates so the next boot
/// plans with it. Written only when it moves.
pub fn observe_prefill_knee(model: &str, knee: u32) {
    let snapshot = {
        let mut rates = RATES.lock();
        let record = rates.entry(model.to_string()).or_default();
        if record.prefill_knee == Some(knee) {
            return;
        }
        record.prefill_knee = Some(knee);
        rates.clone()
    };
    STORE.save_rebuildable(&Singleton, &(), &Positional(snapshot));
}

/// The prefill knee last measured for `model` on this node, this boot or an earlier one.
pub fn prefill_knee_for(model: &str) -> Option<u32> {
    RATES.lock().get(model).and_then(|rates| rates.prefill_knee)
}

/// The measured rates of `model` on this node; empty (every verdict unmeasured) when none.
pub fn rates_for(model: &str) -> ModelRates {
    RATES.lock().get(model).map(ServingRates::as_model_rates).unwrap_or_default() // unwrap_or_default: an unmeasured model has no rates, and the rule reads that as unmeasured
}

/// This node's serving rates per model, saved through the one saved-state contract (`state/serving-rates.state`).
struct Rates;
impl SavedState for Rates {
    const KIND: &'static str = "serving-rates";
    /// 2: every field is written, the knee included when absent (format 1 left an absent knee out).
    const FORMAT: u32 = 2;
    const RETENTION: Retention = Retention::PerKey { bound: "one file per node, one record per model it has served" };
    type Key = Singleton;
    type Contract = ();
    type Value = Positional<BTreeMap<String, ServingRates>>;
    type Medium = OwnedFile;
}
impl Rebuildable for Rates {}

static STORE: LazyLock<Store<Rates>> = LazyLock::new(crate::inference::node_state::store);

#[cfg(test)]
mod tests {
    use super::*;

    // what this catches: a restarted core forgetting the prefill knee it measured and planning
    // from the looser decode knee (the M5, 2026-10-25: 6-8 lanes after every restart, then a
    // relaunch to 3-4), and any other file read as measured: every outcome of the saved-state
    // contract, for this kind.
    #[test]
    fn the_prefill_knee_survives_a_reboot() -> std::io::Result<()> {
        let dir = tempfile::tempdir()?;
        let rates = BTreeMap::from([("m".to_string(), ServingRates { prefill_knee: Some(4), ..ServingRates::default() })]);
        continuum_saved_state::round_trip::every_outcome::<Rates>(dir.path(), Singleton, (), None, Positional(rates));
        Ok(())
    }

    // what this catches: a thin or zero point read as a rate. The rule sees a prefill rate
    // only after MIN_SAMPLES windows and a decode point only after MIN_SAMPLES clean
    // intervals, stale or fresh; below that the model is unmeasured, never slow.
    #[test]
    fn the_rule_reads_only_points_with_enough_evidence() {
        let mut r = ServingRates::default();
        r.prefill.observe(300.0, 1);
        r.decode.observe(2, 25.0, 1);
        let thin = r.as_model_rates();
        assert_eq!((thin.prefill_tps, thin.decode_per_stream.len()), (None, 0));
        for t in 2..=6 {
            r.prefill.observe(300.0, t);
            r.decode.observe(2, 25.0, t);
        }
        let read = r.as_model_rates();
        assert_eq!(read.prefill_tps, Some(300.0));
        assert_eq!(read.decode_per_stream.get(&2), Some(&25.0));
    }
}
