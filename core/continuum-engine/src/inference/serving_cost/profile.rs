//! The measured profile of one serving key: per stratum and width, the independent windows its
//! decode-only steps fell into. A window is a fixed span of the engine's frames; within it each
//! step adds to the bucket of its stratum and width, once per batch (never once per member), and a
//! stratum change does not close it. A closed window is one [`WindowStat`] per bucket it held.

use std::collections::BTreeMap;
use std::num::{NonZeroU16, NonZeroU64};

use super::observation::{BatchObservation, ObservationRefused, Stratum};
use crate::inference::stream_cost::Geometry;

/// Per-row service time, as a power-of-two histogram of nanoseconds: the tail of a window without
/// keeping its steps. Bucket `b` counts rows whose step took `[2^(b-1), 2^b)` ns per row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RowTimes {
    counts: [u32; 64],
}

impl Default for RowTimes {
    fn default() -> Self {
        Self { counts: [0; 64] }
    }
}

impl RowTimes {
    fn add(&mut self, per_row_ns: u64, rows: u32) {
        let b = (u64::BITS - per_row_ns.leading_zeros()).min(63) as usize; // at most 63: an index of 64 buckets
        self.counts[b] = self.counts[b].saturating_add(rows);
    }

    /// The upper edge, in ns, of the bucket holding the `permille` quantile of rows; `None` when empty.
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

/// One bucket of one closed window: what `width` minds decoded at one stratum in that window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WindowStat {
    /// The window's first frame: windows are independent by frame span.
    pub from_frame: u64,
    pub steps: u32,
    pub decoded: u64,
    pub service_ns: u64,
    pub row_times: RowTimes,
}

impl WindowStat {
    /// Total successful decoded rows over summed service time, in rows per second.
    pub fn rate(&self) -> Option<f64> {
        (self.service_ns > 0 && self.decoded > 0).then(|| self.decoded as f64 * 1e9 / self.service_ns as f64)
    }
}

/// The open window's buckets. Its storage is kept across windows, so steady stepping allocates
/// nothing once the strata it sees have appeared.
#[derive(Debug)]
pub struct WindowAccumulator {
    frames: NonZeroU64,
    from_frame: u64,
    open: Vec<((Stratum, NonZeroU16), WindowStat)>,
}

impl WindowAccumulator {
    /// Windows of `frames` engine frames each, the first starting at `from_frame`.
    pub fn new(frames: NonZeroU64, from_frame: u64) -> Self {
        Self { frames, from_frame, open: Vec::new() }
    }

    /// Fold one admitted step at `frame` into `profile`: closing the open window first when `frame`
    /// is past its span.
    pub fn fold(&mut self, profile: &mut Profile, frame: u64, step: &BatchObservation) -> Result<(), ObservationRefused> {
        if step.geometry != profile.geometry {
            return Err(ObservationRefused::UnmatchedGeometry { measured: profile.geometry, stepped: step.geometry });
        }
        if frame >= self.from_frame.saturating_add(self.frames.get()) {
            self.close(profile);
            self.from_frame = frame - (frame - self.from_frame) % self.frames.get();
        }
        let key = (step.stratum, step.width);
        let at = match self.open.iter().position(|(k, _)| *k == key) {
            Some(at) => at,
            None => {
                self.open.push((key, WindowStat { from_frame: self.from_frame, steps: 0, decoded: 0, service_ns: 0, row_times: RowTimes::default() }));
                self.open.len() - 1
            }
        };
        let stat = &mut self.open[at].1;
        stat.steps = stat.steps.saturating_add(1);
        stat.decoded = stat.decoded.saturating_add(u64::from(step.decoded.get()));
        stat.service_ns = stat.service_ns.saturating_add(step.service_ns.get());
        stat.row_times.add(step.service_ns.get() / u64::from(step.decoded.get()), step.decoded.get());
        Ok(())
    }

    /// Close the open window into `profile`, keeping the storage.
    pub fn close(&mut self, profile: &mut Profile) {
        for ((stratum, width), stat) in self.open.drain(..) {
            profile.windows.entry((stratum, width)).or_default().push(stat);
        }
    }
}

/// One serving key's profile at one geometry.
#[derive(Debug, Clone, PartialEq)]
pub struct Profile {
    pub geometry: Geometry,
    pub windows: BTreeMap<(Stratum, NonZeroU16), Vec<WindowStat>>,
}

impl Profile {
    pub fn new(geometry: Geometry) -> Self {
        Self { geometry, windows: BTreeMap::new() }
    }

    /// Each width's closed windows at `stratum`.
    pub fn at(&self, stratum: Stratum) -> impl Iterator<Item = (NonZeroU16, &[WindowStat])> {
        self.windows.iter().filter(move |((s, _), _)| *s == stratum).map(|((_, w), v)| (*w, v.as_slice()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::inference::serving_cost::observation::{ActiveKind, DepthSpan};
    use std::num::NonZeroU32;

    const GEOMETRY: Geometry = Geometry { n_ubatch: 512, window: 1_048_576 };
    const STRATUM: Stratum = Stratum { depth: DepthSpan { shallowest: 17, deepest: 18 }, active: ActiveKind::Plain };
    const OTHER: Stratum = Stratum { depth: DepthSpan { shallowest: 10, deepest: 10 }, active: ActiveKind::Plain };

    fn obs(width: u16, stratum: Stratum, decoded: u32, service_ns: u64) -> BatchObservation {
        BatchObservation {
            width: NonZeroU16::new(width).expect("test: nonzero width"),
            stratum,
            geometry: GEOMETRY,
            decoded: NonZeroU32::new(decoded).expect("test: nonzero rows"),
            service_ns: NonZeroU64::new(service_ns).expect("test: nonzero time"),
        }
    }

    // what this catches: windows that are not independent or not fixed (a stratum change flushing a
    // stream of one-step windows, a batch counted once per member), and a step under another
    // geometry entering this profile.
    #[test]
    fn a_window_is_a_fixed_frame_span_bucketed_by_stratum_and_width() {
        let mut profile = Profile::new(GEOMETRY);
        let mut acc = WindowAccumulator::new(NonZeroU64::new(10).expect("test: nonzero"), 0);
        for frame in 0..10 {
            let stratum = if frame % 2 == 0 { STRATUM } else { OTHER };
            acc.fold(&mut profile, frame, &obs(2, stratum, 2, 40_000_000)).expect("test: admitted");
        }
        assert!(profile.windows.is_empty(), "a stratum change inside the span closes nothing");
        acc.fold(&mut profile, 25, &obs(3, STRATUM, 3, 45_000_000)).expect("test: admitted");
        let two = NonZeroU16::new(2).expect("test: nonzero");
        let first = &profile.windows[&(STRATUM, two)];
        assert_eq!((first.len(), first[0].from_frame, first[0].steps, first[0].decoded), (1, 0, 5, 10), "one window, five batches of two rows");
        assert_eq!(first[0].rate(), Some(50.0), "10 rows over 0.2 s");
        assert_eq!(profile.windows[&(OTHER, two)][0].steps, 5);
        acc.close(&mut profile);
        let three = NonZeroU16::new(3).expect("test: nonzero");
        assert_eq!(profile.windows[&(STRATUM, three)][0].from_frame, 20, "the window holding frame 25 starts on its span");

        let mut elsewhere = obs(2, STRATUM, 2, 1);
        elsewhere.geometry = Geometry { n_ubatch: 256, window: 1_048_576 };
        assert_eq!(acc.fold(&mut profile, 26, &elsewhere), Err(ObservationRefused::UnmatchedGeometry { measured: GEOMETRY, stepped: elsewhere.geometry }));
    }

    // what this catches: a tail read from a mean (a window's slow steps hidden in its rate).
    #[test]
    fn the_row_time_tail_is_kept_per_window() {
        let mut t = RowTimes::default();
        t.add(1_000, 98);
        t.add(1_000_000, 2);
        assert_eq!(t.quantile_ns(500), Some(1024));
        assert_eq!(t.quantile_ns(990), Some(1 << 20));
        assert_eq!(RowTimes::default().quantile_ns(990), None);
    }
}
