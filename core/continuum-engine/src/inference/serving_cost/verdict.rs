//! Which width serves a stratum best, and only when balanced matched windows prove it. Widths are
//! compared inside the windows that ran every one of them at the stratum (matched epochs: the same
//! box, the same hour), by the paired difference of their rates. A drift inside a window (the box
//! speeding up as it runs) favours whichever width ran later, so for each two widths a window that
//! ran them in one order is paired with one that ran them in the other, each with equal weight, and
//! only such pairs are evidence. A leader wins only when its balanced lead over every other width is
//! above zero by the stated bound, chosen on the earlier pairs and confirmed by the newest pair held
//! out. Widths that ran in different epochs are never compared, a width nobody ran is never
//! promoted, and no curve is fitted.

use std::num::NonZeroU16;

use super::observation::Stratum;
use super::profile::{Profile, Window};

/// The confidence the bounds are drawn at, in standard errors: about 95% two-sided under a normal
/// spread. A policy stated here once, not a measured quantity.
pub const BOUND_SE: f64 = 2.0;

/// Balanced pairs a comparison needs: two give a spread, and one more is held out to test the
/// prediction the first two make. Fewer cannot validate, whatever they interpolate.
pub const REPLICATES: usize = 3;

/// The leader's paired lead over one other width.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Lead {
    pub over: NonZeroU16,
    /// Mean of the leader's rate less the other's, per balanced pair, rows per second.
    pub mean: f64,
    pub se: f64,
    /// The newest pair's lead less the mean of the earlier ones.
    pub held_out_error: f64,
}

/// What the matched windows support.
#[derive(Debug, Clone, PartialEq)]
pub struct Comparison {
    pub stratum: Stratum,
    /// The fewest balanced pairs any two widths had.
    pub pairs: usize,
    pub leader: NonZeroU16,
    pub leads: Vec<Lead>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum WidthVerdict {
    /// No closed window ran this stratum: nothing is known and nothing is borrowed.
    Unmeasured,
    /// One width ran: there is nothing to compare it with.
    Alone { width: NonZeroU16 },
    /// Too few balanced pairs: `windows` ran every width, but some two widths ran in one order
    /// often and the other rarely (or never), so only `pairs` cancel a drift inside the window.
    Insufficient { widths: Vec<NonZeroU16>, windows: usize, pairs: usize, need: usize },
    /// The newest pair's lead falls outside what the earlier pairs predicted.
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

/// Width `i`'s rate less width `j`'s, one value per balanced pair, oldest first: the k-th window
/// that ran `i` before `j` with the k-th that ran `j` before `i`, each weighted one half. A window
/// that ran them at the same mean offset carries no order and is left out.
fn balanced(rows: &[Vec<(f64, f64)>], i: usize, j: usize) -> Vec<f64> {
    let diff = |r: &Vec<(f64, f64)>| r[i].0 - r[j].0;
    let first = rows.iter().filter(|r| r[i].1 < r[j].1).map(diff);
    let second = rows.iter().filter(|r| r[i].1 > r[j].1).map(diff);
    first.zip(second).map(|(a, b)| (a + b) / 2.0).collect()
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
    let n = widths.len();
    // pairs[i][j]: width i less width j per balanced pair (antisymmetric, built once per two widths)
    let mut pairs: Vec<Vec<Vec<f64>>> = vec![vec![Vec::new(); n]; n];
    for i in 0..n {
        for j in i + 1..n {
            let d = balanced(&rows, i, j);
            pairs[j][i] = d.iter().map(|x| -x).collect();
            pairs[i][j] = d;
        }
    }
    let fewest = (0..n).flat_map(|i| (i + 1..n).map(move |j| (i, j))).map(|(i, j)| pairs[i][j].len()).min().unwrap_or(0); // unwrap_or: two or more widths by the match above
    if fewest < REPLICATES {
        return WidthVerdict::Insufficient { widths, windows: rows.len(), pairs: fewest, need: REPLICATES };
    }
    // the leader is chosen on the earlier pairs only, so the newest pair is truly held out
    let earlier_mean = |d: &[f64]| d[..d.len() - 1].iter().sum::<f64>() / (d.len() - 1) as f64;
    let score = |i: usize| (0..n).filter(|&j| j != i).map(|j| earlier_mean(&pairs[i][j])).fold(f64::INFINITY, f64::min);
    let leader = (0..n).max_by(|&a, &b| score(a).total_cmp(&score(b))).unwrap_or(0); // unwrap_or: two or more widths by the match above
    let mut leads = Vec::with_capacity(n - 1);
    for other in (0..n).filter(|&i| i != leader) {
        let diffs = &pairs[leader][other];
        let (earlier, newest) = diffs.split_at(diffs.len() - 1);
        let (Some((earlier_mean, earlier_se)), Some((mean, se))) = (spread(earlier), spread(diffs)) else {
            return WidthVerdict::Insufficient { widths, windows: rows.len(), pairs: fewest, need: REPLICATES };
        };
        let held_out_error = newest[0] - earlier_mean;
        // the newest pair against the spread of one pair predicted from the earlier ones
        let bound = BOUND_SE * earlier_se * (earlier.len() as f64 + 1.0).sqrt();
        if held_out_error.abs() > bound {
            return WidthVerdict::Unstable { over: widths[other], held_out_error, bound };
        }
        leads.push(Lead { over: widths[other], mean, se, held_out_error });
    }
    let proven = leads.iter().all(|l| l.mean - BOUND_SE * l.se > 0.0);
    let comparison = Comparison { stratum, pairs: fewest, leader: widths[leader], leads };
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

    /// A profile with one closed window per entry of `windows`; each entry lists (width, step µs) batches.
    fn ran(windows: &[&[(u16, u64)]]) -> Profile {
        let mut p = profile(100, 64);
        for (i, batches) in windows.iter().enumerate() {
            for (j, &(width, us)) in batches.iter().enumerate() {
                p.fold(i as u64 * 100 + j as u64, &obs(width, STRATUM, us * 1_000)).expect("test: admitted");
            }
        }
        // a batch past the last span closes it; its own window stays open and is never counted
        p.fold(windows.len() as u64 * 100, &obs(1, STRATUM, 1)).expect("test: admitted");
        p
    }

    /// `n` windows alternating the order of widths 1 and 2, their step ms from `ms(k)` for window k.
    fn alternating(n: usize, ms: impl Fn(usize) -> (u64, u64)) -> Profile {
        let windows: Vec<Vec<(u16, u64)>> = (0..n)
            .map(|k| {
                let (one, two) = ms(k);
                if k % 2 == 0 { vec![(1, one * 1_000), (2, two * 1_000)] } else { vec![(2, two * 1_000), (1, one * 1_000)] }
            })
            .collect();
        ran(&windows.iter().map(Vec::as_slice).collect::<Vec<_>>())
    }

    // what this catches: an unmeasured stratum answered with a number (the decode knee's
    // cross-model borrow), one width promoted over nothing, and too few pairs to validate.
    #[test]
    fn nothing_measured_is_unmeasured_one_width_is_alone_and_two_pairs_cannot_promote() {
        assert_eq!(verdict(&profile(100, 4), STRATUM), WidthVerdict::Unmeasured);
        assert_eq!(verdict(&ran(&[&[(2, 50_000)], &[(2, 50_000)], &[(2, 50_000)]]), STRATUM), WidthVerdict::Alone { width: w(2) });
        assert_eq!(
            verdict(&alternating(4, |_| (40, 50)), STRATUM),
            WidthVerdict::Insufficient { widths: vec![w(1), w(2)], windows: 4, pairs: 2, need: REPLICATES }
        );
    }

    // what this catches (Codex's review of 0357bf64ef, case 4): widths that only ever ran in
    // different epochs compared as if matched; a constant 20 ms step read as a decided winner.
    #[test]
    fn widths_from_different_epochs_are_never_compared() {
        let p = ran(&[&[(1, 20_000)], &[(1, 20_000)], &[(1, 20_000)], &[(2, 20_000)], &[(2, 20_000)], &[(2, 20_000)]]);
        assert_eq!(verdict(&p, STRATUM), WidthVerdict::Insufficient { widths: vec![w(1), w(2)], windows: 0, pairs: 0, need: REPLICATES });
    }

    // what this catches (Codex's reviews of c26fb95c41 and 0d405af5a1): a box speeding up inside
    // each window (10.2 ms per row early, 8.6 late) with no width effect. One order only crowned
    // whichever width ran second; nine windows in one order and one reversed still did. Only
    // balanced pairs count, and with the order counterbalanced the drift cancels to no lead.
    #[test]
    fn a_drift_inside_the_window_is_cancelled_by_balanced_order_or_gets_no_verdict() {
        // rows x per-row time: the first slot runs at 10.2 ms a row, the second at 8.6
        let window = |first: u16, second: u16| -> Vec<(u16, u64)> { vec![(first, u64::from(first) * 10_200), (second, u64::from(second) * 8_600)] };
        let mostly_one_order: Vec<Vec<(u16, u64)>> = (0..10).map(|k| if k == 3 { window(2, 1) } else { window(1, 2) }).collect();
        let p = ran(&mostly_one_order.iter().map(Vec::as_slice).collect::<Vec<_>>());
        assert_eq!(verdict(&p, STRATUM), WidthVerdict::Insufficient { widths: vec![w(1), w(2)], windows: 10, pairs: 1, need: REPLICATES });

        let balanced: Vec<Vec<(u16, u64)>> = (0..10).map(|k| if k % 2 == 0 { window(1, 2) } else { window(2, 1) }).collect();
        let p = ran(&balanced.iter().map(Vec::as_slice).collect::<Vec<_>>());
        assert!(!matches!(verdict(&p, STRATUM), WidthVerdict::Measured { .. }), "{:?}", verdict(&p, STRATUM));
    }

    // what this catches: a winner picked on overlapping leads, and a lead whose newest pair
    // contradicts the earlier ones.
    #[test]
    fn a_width_wins_only_on_a_bounded_balanced_lead_its_held_out_pair_predicted() {
        // width 2: 2 rows in 50 ms = 40 rows/s against width 1's 25 rows/s at 40 ms
        let lead = alternating(6, |k| (39 + (k as u64 % 3), 49 + (k as u64 * 2 % 3)));
        assert!(matches!(verdict(&lead, STRATUM), WidthVerdict::Measured { width, .. } if width == w(2)), "{:?}", verdict(&lead, STRATUM));

        // width 2's lead per pair: +15, -5, +3.6 rows/s: no bound clears zero
        let overlap = alternating(6, |k| (40, [50, 50, 100, 100, 70, 70][k]));
        assert!(matches!(verdict(&overlap, STRATUM), WidthVerdict::Undecided { .. }), "{:?}", verdict(&overlap, STRATUM));

        let jumped = alternating(6, |k| if k < 4 { (40 + k as u64 % 2, 50) } else { (40, 20) });
        assert!(matches!(verdict(&jumped, STRATUM), WidthVerdict::Unstable { .. }), "{:?}", verdict(&jumped, STRATUM));
    }
}
