//! Which width serves a stratum best, and only when matched windows prove it. Widths are compared
//! inside the windows that ran every one of them at the stratum (matched epochs: the same box, the
//! same hour, interleaved), by the paired difference of their rates. A leader wins only when its
//! paired lead over every other width is above zero by the stated bound, and the newest matched
//! window lands where the earlier ones predicted. Widths that ran in different epochs are never
//! compared, a width nobody ran is never promoted, and no curve is fitted.

use std::num::NonZeroU16;

use super::observation::Stratum;
use super::profile::{Profile, Window};

/// The confidence the bounds are drawn at, in standard errors: about 95% two-sided under a normal
/// spread. A policy stated here once, not a measured quantity.
pub const BOUND_SE: f64 = 2.0;

/// Matched windows a comparison needs: two give a spread, and one more is held out to test the
/// prediction the first two make. Fewer cannot validate, whatever they interpolate.
pub const REPLICATES: usize = 3;

/// The leader's paired lead over one other width.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Lead {
    pub over: NonZeroU16,
    /// Mean of the leader's rate less the other's, per matched window, rows per second.
    pub mean: f64,
    pub se: f64,
    /// The newest matched window's lead less the mean of the earlier ones.
    pub held_out_error: f64,
}

/// What the matched windows support.
#[derive(Debug, Clone, PartialEq)]
pub struct Comparison {
    pub stratum: Stratum,
    pub matched_windows: usize,
    pub leader: NonZeroU16,
    pub leads: Vec<Lead>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum WidthVerdict {
    /// No closed window ran this stratum: nothing is known and nothing is borrowed.
    Unmeasured,
    /// One width ran: there is nothing to compare it with.
    Alone { width: NonZeroU16 },
    /// Too few windows ran every width.
    Insufficient { widths: Vec<NonZeroU16>, matched: usize, need: usize },
    /// Two widths ran in one order only across the matched windows (`first` always before
    /// `second`): a drift within the window cannot be told from a width effect, so no verdict.
    Unbalanced { first: NonZeroU16, second: NonZeroU16 },
    /// The newest matched window's lead falls outside what the earlier ones predicted.
    Unstable { over: NonZeroU16, held_out_error: f64, bound: f64 },
    /// Some lead's bound reaches zero: no width is proven better.
    Undecided { comparison: Comparison },
    /// `width` serves the most rows per second, ahead of every other width by its bound.
    Measured { width: NonZeroU16, comparison: Comparison },
}

/// Mean and standard error of `xs`; `None` for fewer than two.
fn spread(xs: &[f64]) -> Option<(f64, f64)> {
    let n = xs.len();
    if n < 2 {
        return None;
    }
    let mean = xs.iter().sum::<f64>() / n as f64;
    let var = xs.iter().map(|x| (x - mean).powi(2)).sum::<f64>() / (n - 1) as f64;
    Some((mean, (var / n as f64).sqrt()))
}

/// Each width's rate and mean offset in `window` at `stratum`, when the window ran all of `widths`.
fn matched(window: &Window, stratum: Stratum, widths: &[NonZeroU16]) -> Option<Vec<(f64, f64)>> {
    widths.iter().map(|&w| window.bucket(stratum, w).and_then(|b| b.rate().zip(b.mean_offset()))).collect()
}

/// The first pair of widths that ran in one order only across `rows`, if any.
fn one_order(rows: &[Vec<(f64, f64)>], widths: &[NonZeroU16]) -> Option<(NonZeroU16, NonZeroU16)> {
    for a in 0..widths.len() {
        for b in a + 1..widths.len() {
            let before = rows.iter().filter(|r| r[a].1 < r[b].1).count();
            let after = rows.iter().filter(|r| r[a].1 > r[b].1).count();
            match (before, after) {
                (0, 0) => return Some((widths[a], widths[b])), // interleaved to the same mean: no order evidence either way
                (_, 0) => return Some((widths[a], widths[b])),
                (0, _) => return Some((widths[b], widths[a])),
                _ => {}
            }
        }
    }
    None
}

/// The verdict for `stratum` in `profile`.
pub fn verdict(profile: &Profile, stratum: Stratum) -> WidthVerdict {
    let mut widths: Vec<NonZeroU16> = profile
        .windows()
        .flat_map(|w| w.buckets.iter().filter(|((s, _), _)| *s == stratum).map(|((_, width), _)| *width))
        .collect();
    widths.sort_unstable();
    widths.dedup();
    match widths.as_slice() {
        [] => return WidthVerdict::Unmeasured,
        [width] => return WidthVerdict::Alone { width: *width },
        _ => {}
    }
    let rows: Vec<Vec<(f64, f64)>> = profile.windows().filter_map(|w| matched(w, stratum, &widths)).collect();
    if rows.len() < REPLICATES {
        return WidthVerdict::Insufficient { widths, matched: rows.len(), need: REPLICATES };
    }
    if let Some((first, second)) = one_order(&rows, &widths) {
        return WidthVerdict::Unbalanced { first, second };
    }
    // the leader is chosen on the earlier windows only, so the newest is truly held out
    let earlier_rows = &rows[..rows.len() - 1];
    let mean_of = |i: usize| earlier_rows.iter().map(|r| r[i].0).sum::<f64>() / earlier_rows.len() as f64;
    let leader = (0..widths.len()).max_by(|&a, &b| mean_of(a).total_cmp(&mean_of(b))).unwrap_or(0); // unwrap_or: two or more widths by the match above
    let mut leads = Vec::with_capacity(widths.len() - 1);
    for other in (0..widths.len()).filter(|&i| i != leader) {
        let diffs: Vec<f64> = rows.iter().map(|r| r[leader].0 - r[other].0).collect();
        let (earlier, newest) = diffs.split_at(diffs.len() - 1);
        let (Some((earlier_mean, earlier_se)), Some((mean, se))) = (spread(earlier), spread(&diffs)) else {
            return WidthVerdict::Insufficient { widths, matched: rows.len(), need: REPLICATES };
        };
        let held_out_error = newest[0] - earlier_mean;
        // the newest window against the spread of one window predicted from the earlier ones
        let bound = BOUND_SE * earlier_se * (earlier.len() as f64 + 1.0).sqrt();
        if held_out_error.abs() > bound {
            return WidthVerdict::Unstable { over: widths[other], held_out_error, bound };
        }
        leads.push(Lead { over: widths[other], mean, se, held_out_error });
    }
    let proven = leads.iter().all(|l| l.mean - BOUND_SE * l.se > 0.0);
    let comparison = Comparison { stratum, matched_windows: rows.len(), leader: widths[leader], leads };
    if proven {
        WidthVerdict::Measured { width: comparison.leader, comparison }
    } else {
        WidthVerdict::Undecided { comparison }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::inference::serving_cost::profile::tests::{obs, profile, STRATUM};

    fn w(n: u16) -> NonZeroU16 {
        NonZeroU16::new(n).expect("test: nonzero width")
    }

    /// A profile with one closed window per entry of `windows`; each entry lists (width, step ms) batches.
    fn ran(windows: &[&[(u16, u64)]]) -> Profile {
        let mut p = profile(100, 64);
        for (i, batches) in windows.iter().enumerate() {
            for (j, &(width, ms)) in batches.iter().enumerate() {
                p.fold(i as u64 * 100 + j as u64, &obs(width, STRATUM, ms * 1_000_000)).expect("test: admitted");
            }
        }
        // a batch past the last span closes it; its own window stays open and is never counted
        p.fold(windows.len() as u64 * 100, &obs(1, STRATUM, 1)).expect("test: admitted");
        p
    }

    // what this catches: an unmeasured stratum answered with a number (the decode knee's
    // cross-model borrow), one width promoted over nothing, and fewer matched windows than validate.
    #[test]
    fn nothing_measured_is_unmeasured_one_width_is_alone_and_two_windows_cannot_promote() {
        assert_eq!(verdict(&profile(100, 4), STRATUM), WidthVerdict::Unmeasured);
        assert_eq!(verdict(&ran(&[&[(2, 50)], &[(2, 50)], &[(2, 50)]]), STRATUM), WidthVerdict::Alone { width: w(2) });
        assert_eq!(
            verdict(&ran(&[&[(1, 40), (2, 50)], &[(2, 50), (1, 40)]]), STRATUM),
            WidthVerdict::Insufficient { widths: vec![w(1), w(2)], matched: 2, need: REPLICATES }
        );
    }

    // what this catches (Codex's review of 0357bf64ef, case 4): widths that only ever ran in
    // different epochs compared as if matched; a constant 20 ms step read as a decided winner.
    #[test]
    fn widths_from_different_epochs_are_never_compared() {
        let p = ran(&[&[(1, 20)], &[(1, 20)], &[(1, 20)], &[(2, 20)], &[(2, 20)], &[(2, 20)]]);
        assert_eq!(verdict(&p, STRATUM), WidthVerdict::Insufficient { widths: vec![w(1), w(2)], matched: 0, need: REPLICATES });
    }

    // what this catches (Codex's review of c26fb95c41, within_window_order_drift): the box speeding
    // up across each window while width 1 always runs first reads as width 2 winning, and the
    // reverse order as width 1 winning; with no width effect, one order only is no verdict.
    #[test]
    fn widths_that_ran_in_one_order_only_get_no_verdict() {
        // the same per-row time for both widths: 2 rows at 2 x 9 ms equals 1 row at 9 ms
        let drift = |a: u16, b: u16| ran(&[&[(a, 10 * u64::from(a)), (b, 9 * u64::from(b))], &[(a, 10 * u64::from(a)), (b, 9 * u64::from(b))], &[(a, 10 * u64::from(a)), (b, 9 * u64::from(b))]]);
        assert_eq!(verdict(&drift(1, 2), STRATUM), WidthVerdict::Unbalanced { first: w(1), second: w(2) });
        assert_eq!(verdict(&drift(2, 1), STRATUM), WidthVerdict::Unbalanced { first: w(2), second: w(1) });
    }

    // what this catches: a winner picked on overlapping leads, and a lead whose newest matched
    // window contradicts the earlier ones.
    #[test]
    fn a_width_wins_only_on_a_bounded_paired_lead_its_held_out_window_predicted() {
        // width 2: 2 rows in 50 ms = 40 rows/s against width 1's 25 rows/s at 40 ms
        let lead = ran(&[&[(1, 40), (2, 50)], &[(2, 49), (1, 39)], &[(1, 40), (2, 51)], &[(2, 50), (1, 41)]]);
        assert!(matches!(verdict(&lead, STRATUM), WidthVerdict::Measured { width, .. } if width == w(2)), "{:?}", verdict(&lead, STRATUM));

        let overlap = ran(&[&[(1, 40), (2, 80)], &[(2, 60), (1, 80)], &[(1, 50), (2, 90)], &[(2, 70), (1, 70)]]);
        assert!(matches!(verdict(&overlap, STRATUM), WidthVerdict::Undecided { .. }), "{:?}", verdict(&overlap, STRATUM));

        let jumped = ran(&[&[(1, 40), (2, 50)], &[(2, 50), (1, 40)], &[(1, 41), (2, 50)], &[(2, 20), (1, 40)]]);
        assert!(matches!(verdict(&jumped, STRATUM), WidthVerdict::Unstable { over, .. } if over == w(1)), "{:?}", verdict(&jumped, STRATUM));
    }
}
