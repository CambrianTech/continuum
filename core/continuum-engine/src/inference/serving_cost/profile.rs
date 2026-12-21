//! The measured profile of one serving key: the independent windows its decode-only batches fell
//! into. A window is a fixed span of physical batch ids; each batch folds once, in id order, into
//! the bucket of its stratum and width, and a stratum change does not close the window. Widths are
//! compared only inside the windows that ran them all (`verdict`), so two widths that ran in
//! different epochs are never compared.

use std::collections::VecDeque;
use std::num::{NonZeroU16, NonZeroU64, NonZeroUsize};

use super::key::ServingKey;
use super::observation::{BatchObservation, ObservationRefused, Stratum};
use crate::inference::stream_cost::Geometry;

/// A power-of-two histogram of nanoseconds: bucket `b` counts samples in `[2^(b-1), 2^b)` ns.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Nanos {
    counts: [u32; 64],
}

impl Default for Nanos {
    fn default() -> Self {
        Self { counts: [0; 64] }
    }
}

impl Nanos {
    fn add(&mut self, ns: u64, times: u32) {
        let b = (u64::BITS - ns.leading_zeros()).min(63) as usize; // at most 63: an index of 64 buckets
        self.counts[b] = self.counts[b].saturating_add(times);
    }

    /// The upper edge, in ns, of the bucket holding the `permille` quantile; `None` when empty.
    pub fn quantile_ns(&self, permille: u16) -> Option<u64> {
        let total: u64 = self.counts.iter().map(|&c| u64::from(c)).sum();
        let rank = total.checked_mul(u64::from(permille))?.div_ceil(1000).max(1);
        let mut seen = 0u64;
        self.counts.iter().enumerate().find_map(|(b, &c)| {
            seen += u64::from(c);
            (total > 0 && seen >= rank).then(|| 1u64 << b)
        })
    }
}

/// What `width` minds decoded at one stratum in one window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BucketStat {
    pub steps: u32,
    pub decoded: u64,
    pub service_ns: u64,
    /// Each step's elapsed time: what every participant waited for her row (per-stream latency).
    pub step_latency: Nanos,
    /// Each step's elapsed time over its rows: the amortized cost of a row, never a latency.
    pub row_cost: Nanos,
}

impl BucketStat {
    const EMPTY: Self = Self { steps: 0, decoded: 0, service_ns: 0, step_latency: Nanos { counts: [0; 64] }, row_cost: Nanos { counts: [0; 64] } };

    /// Total successful decoded rows over summed service time, in rows per second.
    pub fn rate(&self) -> Option<f64> {
        (self.service_ns > 0 && self.decoded > 0).then(|| self.decoded as f64 * 1e9 / self.service_ns as f64)
    }
}

/// One closed window: the batch ids it spans and its buckets.
#[derive(Debug, Clone, PartialEq)]
pub struct Window {
    pub from_batch: u64,
    pub buckets: Vec<((Stratum, NonZeroU16), BucketStat)>,
}

impl Window {
    /// The bucket of `width` at `stratum`, when this window ran it.
    pub fn bucket(&self, stratum: Stratum, width: NonZeroU16) -> Option<&BucketStat> {
        self.buckets.iter().find(|(k, _)| *k == (stratum, width)).map(|(_, b)| b)
    }
}

/// One serving key's profile at one geometry: its newest `retain` closed windows.
#[derive(Debug, Clone, PartialEq)]
pub struct Profile {
    pub key: ServingKey,
    pub geometry: Geometry,
    retain: NonZeroUsize,
    windows: VecDeque<Window>,
}

impl Profile {
    pub fn new(key: ServingKey, geometry: Geometry, retain: NonZeroUsize) -> Self {
        Self { key, geometry, retain, windows: VecDeque::with_capacity(retain.get()) }
    }

    /// The closed windows, oldest first.
    pub fn windows(&self) -> impl Iterator<Item = &Window> {
        self.windows.iter()
    }

    fn keep(&mut self, window: Window) {
        if self.windows.len() == self.retain.get() {
            self.windows.pop_front();
        }
        self.windows.push_back(window);
    }
}

/// The open window. Its buckets' storage is kept across windows, so steady folding allocates only
/// the closed window it hands the profile.
#[derive(Debug)]
pub struct WindowAccumulator {
    batches: NonZeroU64,
    from_batch: u64,
    last: Option<u64>,
    open: Vec<((Stratum, NonZeroU16), BucketStat)>,
}

impl WindowAccumulator {
    /// Windows of `batches` physical batch ids each, the first starting at `from_batch`.
    pub fn new(batches: NonZeroU64, from_batch: u64) -> Self {
        Self { batches, from_batch, last: None, open: Vec::new() }
    }

    /// Fold physical batch `batch` into `profile`, closing the open window first when `batch` is past
    /// its span. Ids must rise: a repeated or earlier id is refused, so a batch folds exactly once.
    pub fn fold(&mut self, profile: &mut Profile, batch: u64, step: &BatchObservation) -> Result<(), ObservationRefused> {
        if let Some(last) = self.last.filter(|&last| batch <= last) {
            return Err(ObservationRefused::OutOfOrder { last, batch });
        }
        if step.geometry != profile.geometry {
            return Err(ObservationRefused::UnmatchedGeometry { measured: profile.geometry, stepped: step.geometry });
        }
        self.last = Some(batch);
        if batch >= self.from_batch.saturating_add(self.batches.get()) {
            self.close_into(profile);
            self.from_batch = batch - (batch - self.from_batch) % self.batches.get();
        }
        let key = (step.stratum, step.width);
        let at = match self.open.iter().position(|(k, _)| *k == key) {
            Some(at) => at,
            None => {
                self.open.push((key, BucketStat::EMPTY));
                self.open.len() - 1
            }
        };
        let stat = &mut self.open[at].1;
        let elapsed = step.service_ns.get();
        stat.steps = stat.steps.saturating_add(1);
        stat.decoded = stat.decoded.saturating_add(u64::from(step.decoded.get()));
        stat.service_ns = stat.service_ns.saturating_add(elapsed);
        stat.step_latency.add(elapsed, 1);
        stat.row_cost.add(elapsed / u64::from(step.decoded.get()), step.decoded.get());
        Ok(())
    }

    /// Hand the open window, if it holds any batch, to `profile` once; the next fold opens a new one.
    pub fn close_into(&mut self, profile: &mut Profile) {
        if self.open.is_empty() {
            return;
        }
        let buckets = self.open.clone();
        self.open.clear();
        profile.keep(Window { from_batch: self.from_batch, buckets });
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::inference::serving_cost::key::{DeviceKey, EngineKey};
    use crate::inference::serving_cost::observation::{ActiveKind, DepthSpan};
    use crate::inference::stream_cost::CostContract;
    use std::num::NonZeroU32;

    pub(in crate::inference::serving_cost) const GEOMETRY: Geometry = Geometry { n_ubatch: 512, window: 1_048_576 };
    pub(in crate::inference::serving_cost) const STRATUM: Stratum = Stratum { depth: DepthSpan { shallowest: 17, deepest: 18 }, active: ActiveKind::Plain };
    const OTHER: Stratum = Stratum { depth: DepthSpan { shallowest: 10, deepest: 10 }, active: ActiveKind::Plain };

    pub(in crate::inference::serving_cost) fn key() -> ServingKey {
        ServingKey {
            model: [1; 32],
            quant: "Q4_K_M".into(),
            engine: EngineKey { build: [2; 32], contract: CostContract { backend: crate::inference::kv_cache_plan::ServingBackend::Metal, cache_type: "q4_0".into(), layout: 1 } },
            device: DeviceKey { class: "test device".into(), capacity_bytes: 64 << 30 },
        }
    }

    pub(in crate::inference::serving_cost) fn obs(width: u16, stratum: Stratum, service_ns: u64) -> BatchObservation {
        BatchObservation {
            width: NonZeroU16::new(width).expect("test: nonzero width"),
            stratum,
            geometry: GEOMETRY,
            decoded: NonZeroU32::new(u32::from(width)).expect("test: nonzero rows"),
            service_ns: NonZeroU64::new(service_ns).expect("test: nonzero time"),
        }
    }

    pub(in crate::inference::serving_cost) fn profile(retain: usize) -> Profile {
        Profile::new(key(), GEOMETRY, NonZeroUsize::new(retain).expect("test: nonzero"))
    }

    fn n(v: u64) -> NonZeroU64 {
        NonZeroU64::new(v).expect("test: nonzero")
    }

    // what this catches: windows that are not fixed spans of physical batches (a stratum change
    // flushing one-step windows), a batch folded twice or out of order, and a step under another
    // geometry entering this profile.
    #[test]
    fn a_window_is_a_fixed_span_of_rising_batch_ids_bucketed_by_stratum_and_width() {
        let mut p = profile(8);
        let mut acc = WindowAccumulator::new(n(10), 0);
        for batch in 0..10 {
            let stratum = if batch % 2 == 0 { STRATUM } else { OTHER };
            acc.fold(&mut p, batch, &obs(2, stratum, 40_000_000)).expect("test: admitted");
        }
        assert_eq!(p.windows().count(), 0, "a stratum change inside the span closes nothing");
        assert_eq!(acc.fold(&mut p, 9, &obs(1, STRATUM, 1)), Err(ObservationRefused::OutOfOrder { last: 9, batch: 9 }), "a batch folds once");
        assert_eq!(acc.fold(&mut p, 3, &obs(1, STRATUM, 1)), Err(ObservationRefused::OutOfOrder { last: 9, batch: 3 }));
        acc.fold(&mut p, 25, &obs(3, STRATUM, 45_000_000)).expect("test: admitted");
        let two = NonZeroU16::new(2).expect("test: nonzero");
        let first = p.windows().next().expect("test: one window");
        let bucket = first.bucket(STRATUM, two).expect("test: width two ran");
        assert_eq!((first.from_batch, bucket.steps, bucket.decoded), (0, 5, 10), "five batches of two rows");
        assert_eq!(bucket.rate(), Some(50.0), "10 rows over 0.2 s");
        assert_eq!(bucket.step_latency.quantile_ns(500), Some(1 << 26), "each participant waited the whole 40 ms step");
        assert_eq!(bucket.row_cost.quantile_ns(500), Some(1 << 25), "a row costs half the step, amortized");
        acc.close_into(&mut p);
        acc.close_into(&mut p);
        assert_eq!(p.windows().map(|w| w.from_batch).collect::<Vec<_>>(), vec![0, 20], "the window holding batch 25 starts on its span, closed once");

        let mut elsewhere = obs(2, STRATUM, 1);
        elsewhere.geometry = Geometry { n_ubatch: 256, window: 1_048_576 };
        assert_eq!(acc.fold(&mut p, 26, &elsewhere), Err(ObservationRefused::UnmatchedGeometry { measured: GEOMETRY, stepped: elsewhere.geometry }));
    }

    // what this catches: a profile that grows without bound as windows close.
    #[test]
    fn a_profile_keeps_only_its_newest_windows() {
        let mut p = profile(2);
        let mut acc = WindowAccumulator::new(n(1), 0);
        for batch in 0..5 {
            acc.fold(&mut p, batch, &obs(1, STRATUM, 1_000)).expect("test: admitted");
        }
        acc.close_into(&mut p);
        assert_eq!(p.windows().map(|w| w.from_batch).collect::<Vec<_>>(), vec![3, 4]);
    }
}
