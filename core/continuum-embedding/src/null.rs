//! An embedder's null: how its cosine scores unrelated text pairs. Consumers ask it two questions,
//! where a significance bar sits and how often an unrelated pair clears it, and never see how it
//! answers them.
//!
//! Today it holds the (mean, std) that [`EmbeddingProvider::unrelated_null`] measures and answers
//! under a normal assumption. That is a stand-in: cosines in an anisotropic space are not normal.
//! Cormac's null-calibration change replaces the inside with a counted sample over disjoint pairs,
//! measured once per embedder; every consumer keeps asking the same two questions.
//!
//! [`EmbeddingProvider::unrelated_null`]: super::EmbeddingProvider::unrelated_null

/// Where a [`Null`]'s tail rate comes from, so a consumer's receipt never presents an estimate as
/// a measurement.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TailBasis {
    /// The normal upper tail at the measured mean and std: an estimate, not calibrated on real
    /// pairs (cosines in an anisotropic space are not normal).
    NormalEstimate,
}

impl TailBasis {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NormalEstimate => "normal_estimate",
        }
    }
}

/// An embedder's measured unrelated-pair cosine distribution.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Null {
    mean: f32,
    std: f32,
}

impl Null {
    /// The null as `unrelated_null()` measures it: `None` when the embedder has not measured one, or
    /// when what it measured cannot judge significance (a non-finite mean, or a spread that is not
    /// finite and positive: z is undefined at std 0). The one validity check every consumer shares.
    pub fn measured(unrelated_null: Option<(f32, f32)>) -> Option<Self> {
        match unrelated_null {
            Some((mean, std)) if mean.is_finite() && std.is_finite() && std > 0.0 => Some(Self { mean, std }),
            _ => None,
        }
    }

    /// The measured mean and std, for a consumer that reports them.
    pub fn mean_std(&self) -> (f32, f32) {
        (self.mean, self.std)
    }

    /// The cosine `sigmas` standard deviations above the unrelated mean.
    pub fn floor(&self, sigmas: f32) -> f32 {
        self.mean + sigmas * self.std
    }

    /// Where [`Self::tail_rate`] comes from.
    pub fn tail_basis(&self) -> TailBasis {
        TailBasis::NormalEstimate
    }

    /// The share of unrelated pairs at or above [`Self::floor`] for the same `sigmas`: the normal
    /// upper tail, an estimate ([`TailBasis::NormalEstimate`]; see the module docs).
    pub fn tail_rate(&self, sigmas: f32) -> f64 {
        0.5 * erfc(f64::from(sigmas) / std::f64::consts::SQRT_2)
    }
}

/// The complementary error function, Abramowitz and Stegun 7.1.26 (absolute error under 1.5e-7):
/// a tail rate needs no more digits than the count it is multiplied into.
fn erfc(x: f64) -> f64 {
    let z = x.abs();
    let t = 1.0 / (1.0 + 0.327_591_1 * z);
    let poly = t * (0.254_829_592 + t * (-0.284_496_736 + t * (1.421_413_741 + t * (-1.453_152_027 + t * 1.061_405_429))));
    let tail = poly * (-z * z).exp();
    if x >= 0.0 {
        tail
    } else {
        2.0 - tail
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // what this catches: the stand-in's answers drifting from the normal distribution it claims:
    // the tail at 0, 1, 2 and 3 sigma within the approximation's stated bound, and the floor at
    // mean + sigmas * std. An unmeasured embedder has no null, never a zero one, and neither has
    // one whose mean or spread cannot judge significance (Codex's review of #6516).
    #[test]
    fn the_null_answers_floor_and_tail_rate() {
        let null = Null::measured(Some((0.28, 0.05))).expect("measured");
        assert!((null.floor(3.0) - 0.43).abs() < 1e-6);
        for (sigmas, tail) in [(0.0, 0.5), (1.0, 0.158_655_25), (2.0, 0.022_750_13), (3.0, 0.001_349_90)] {
            assert!((null.tail_rate(sigmas) - tail).abs() < 1.5e-7, "{sigmas} sigma: {}", null.tail_rate(sigmas));
        }
        assert_eq!(null.tail_basis(), TailBasis::NormalEstimate, "an estimate says so");
        assert_eq!(Null::measured(None), None);
        // invalid pairs are not a null; a tiny finite positive spread is (no floor on it)
        for invalid in [(0.28, 0.0), (0.28, -0.05), (0.28, f32::NAN), (0.28, f32::INFINITY), (f32::NAN, 0.05), (f32::INFINITY, 0.05)] {
            assert_eq!(Null::measured(Some(invalid)), None, "{invalid:?}");
        }
        assert!(Null::measured(Some((0.28, 1e-6))).is_some(), "a tiny finite spread is measured");
    }
}
