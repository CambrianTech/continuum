//! Which width serves a stratum best, and only when the windows prove it: every compared width has
//! replicated independent windows, the leader's lower bound clears every other width's upper bound,
//! and its newest window lands where its earlier ones predicted (out-of-sample). Directly compared
//! widths need no curve; a width nobody ran is never promoted.

use std::num::NonZeroU16;

use super::profile::{Profile, WindowStat};
use super::observation::Stratum;

/// The confidence the bounds are drawn at, in standard errors: about 95% two-sided under a normal
/// spread of window rates. A policy stated here once, not a measured quantity.
pub const BOUND_SE: f64 = 2.0;

/// Windows a width needs before it is compared: two give a spread, and one more is held out to
/// test the prediction the first two make. Fewer cannot validate, whatever they interpolate.
pub const REPLICATES: usize = 3;

/// One width's windows at the stratum, summarized.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WidthStat {
    pub width: NonZeroU16,
    pub windows: usize,
    /// The mean of the window rates, rows per second.
    pub mean: f64,
    /// The standard error of that mean.
    pub se: f64,
    /// The newest window's rate less the mean of the windows before it.
    pub held_out_error: f64,
}

impl WidthStat {
    fn lower(&self) -> f64 {
        self.mean - BOUND_SE * self.se
    }
    fn upper(&self) -> f64 {
        self.mean + BOUND_SE * self.se
    }
}

/// What the windows support.
#[derive(Debug, Clone, PartialEq)]
pub struct Comparison {
    pub stratum: Stratum,
    pub widths: Vec<WidthStat>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum WidthVerdict {
    /// No closed window at this stratum: nothing is known and nothing is borrowed.
    Unmeasured,
    /// Some width lacks the replicated windows to be compared.
    Insufficient { width: NonZeroU16, have: usize, need: usize },
    /// A width's newest window falls outside what its earlier windows predicted.
    Unstable { width: NonZeroU16, held_out_error: f64, bound: f64 },
    /// The bounds overlap: no width is proven better.
    Undecided { comparison: Comparison },
    /// `width` serves the most rows per second, its lower bound above every other's upper bound.
    Measured { width: NonZeroU16, comparison: Comparison },
}

/// Mean and standard error of `rates`; `None` for fewer than two.
fn spread(rates: &[f64]) -> Option<(f64, f64)> {
    let n = rates.len();
    if n < 2 {
        return None;
    }
    let mean = rates.iter().sum::<f64>() / n as f64;
    let var = rates.iter().map(|r| (r - mean).powi(2)).sum::<f64>() / (n - 1) as f64;
    Some((mean, (var / n as f64).sqrt()))
}

fn width_stat(width: NonZeroU16, windows: &[WindowStat]) -> Result<WidthStat, WidthVerdict> {
    let rates: Vec<f64> = windows.iter().filter_map(WindowStat::rate).collect();
    if rates.len() < REPLICATES {
        return Err(WidthVerdict::Insufficient { width, have: rates.len(), need: REPLICATES });
    }
    let (earlier, newest) = rates.split_at(rates.len() - 1);
    let (Some((earlier_mean, earlier_se)), Some((mean, se))) = (spread(earlier), spread(&rates)) else {
        return Err(WidthVerdict::Insufficient { width, have: rates.len(), need: REPLICATES });
    };
    let held_out_error = newest[0] - earlier_mean;
    // the newest window against the spread of a single window predicted from the earlier ones
    let bound = BOUND_SE * earlier_se * (earlier.len() as f64 + 1.0).sqrt();
    if held_out_error.abs() > bound {
        return Err(WidthVerdict::Unstable { width, held_out_error, bound });
    }
    Ok(WidthStat { width, windows: rates.len(), mean, se, held_out_error })
}

/// The verdict for `stratum` in `profile`.
pub fn verdict(profile: &Profile, stratum: Stratum) -> WidthVerdict {
    let mut widths = Vec::new();
    for (width, windows) in profile.at(stratum) {
        match width_stat(width, windows) {
            Ok(stat) => widths.push(stat),
            Err(refused) => return refused,
        }
    }
    let Some(leader) = widths.iter().copied().max_by(|a, b| a.mean.total_cmp(&b.mean)) else {
        return WidthVerdict::Unmeasured;
    };
    let proven = widths.iter().filter(|w| w.width != leader.width).all(|w| leader.lower() > w.upper());
    let comparison = Comparison { stratum, widths };
    if proven && comparison.widths.len() > 1 {
        WidthVerdict::Measured { width: leader.width, comparison }
    } else {
        WidthVerdict::Undecided { comparison }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::inference::serving_cost::observation::{ActiveKind, DepthSpan};
    use crate::inference::serving_cost::profile::RowTimes;
    use crate::inference::stream_cost::Geometry;

    const STRATUM: Stratum = Stratum { depth: DepthSpan { shallowest: 17, deepest: 18 }, active: ActiveKind::Plain };

    fn w(n: u16) -> NonZeroU16 {
        NonZeroU16::new(n).expect("test: nonzero width")
    }

    /// A profile whose `width` windows decoded at `rates` rows per second (one second each).
    fn profile(widths: &[(u16, &[f64])]) -> Profile {
        let mut p = Profile::new(Geometry { n_ubatch: 512, window: 1_048_576 });
        for &(width, rates) in widths {
            let stats = rates
                .iter()
                .enumerate()
                .map(|(i, &r)| WindowStat { from_frame: i as u64 * 100, steps: 1, decoded: r as u64, service_ns: 1_000_000_000, row_times: RowTimes::default() })
                .collect();
            p.windows.insert((STRATUM, w(width)), stats);
        }
        p
    }

    // what this catches: an unmeasured stratum answered with a number (the decode knee's
    // cross-model borrow), and a width promoted on fewer windows than can validate it.
    #[test]
    fn nothing_measured_is_unmeasured_and_two_windows_cannot_promote() {
        assert_eq!(verdict(&profile(&[]), STRATUM), WidthVerdict::Unmeasured);
        assert_eq!(
            verdict(&profile(&[(1, &[25.0, 26.0, 25.0]), (2, &[40.0, 41.0])]), STRATUM),
            WidthVerdict::Insufficient { width: w(2), have: 2, need: REPLICATES }
        );
    }

    // what this catches: a winner picked on means whose bounds overlap, a single width promoted
    // with nothing to compare against, and a width whose newest window contradicts its history.
    #[test]
    fn a_width_wins_only_on_separated_bounds_and_a_held_out_window_it_predicted() {
        let measured = verdict(&profile(&[(1, &[25.0, 26.0, 25.0, 25.5]), (2, &[40.0, 41.0, 40.5, 40.0])]), STRATUM);
        assert!(matches!(measured, WidthVerdict::Measured { width, .. } if width == w(2)), "{measured:?}");

        let overlapping = verdict(&profile(&[(1, &[30.0, 45.0, 35.0, 40.0]), (2, &[40.0, 28.0, 44.0, 36.0])]), STRATUM);
        assert!(matches!(overlapping, WidthVerdict::Undecided { .. }), "{overlapping:?}");

        let alone = verdict(&profile(&[(2, &[40.0, 41.0, 40.5])]), STRATUM);
        assert!(matches!(alone, WidthVerdict::Undecided { .. }), "one width is never promoted over nothing: {alone:?}");

        let jumped = verdict(&profile(&[(1, &[25.0, 25.5, 25.2, 60.0]), (2, &[40.0, 41.0, 40.5])]), STRATUM);
        assert!(matches!(jumped, WidthVerdict::Unstable { width, .. } if width == w(1)), "{jumped:?}");
    }
}
