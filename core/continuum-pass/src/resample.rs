//! [`Taps`]: for each output sample along one axis, which input samples it reads and with what weight.
//!
//! This is the resampling the engine's own preprocessing applies before a vision projector reads an image
//! (the fork's `tools/mtmd/mtmd-image.cpp`, `resize_pillow`: Pillow's separable resampling in 22-bit fixed
//! point), reproduced so a frame fitted on the device is the same bytes the engine would have made on the CPU.
//! A table is a few kilobytes, made once per pair of sizes; the device applies it to every frame.

/// The fraction bits of a weight: 32 - 8 (a sample) - 2 (headroom while accumulating).
pub const PRECISION_BITS: u32 = 22;

/// The resampling filter. Each widens when the axis shrinks, so no input sample is skipped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Filter {
    Bilinear,
    /// Catmull-Rom (a = -0.5), as Pillow and the reference image processors.
    Bicubic,
    /// The mean of the input samples an output sample covers (Pillow's box): at a whole ratio, exactly those.
    Box,
}

impl Filter {
    fn support(self) -> f64 {
        match self {
            Self::Bilinear => 1.0,
            Self::Bicubic => 2.0,
            Self::Box => 0.5,
        }
    }

    /// Its weight at distance `x` from the output sample's center, in output samples.
    fn weight(self, x: f64) -> f64 {
        if self == Self::Box {
            // half open, as the reference: a sample on the boundary belongs to one output sample, not two
            return if x > -0.5 && x <= 0.5 { 1.0 } else { 0.0 };
        }
        let x = x.abs();
        match self {
            Self::Bilinear if x < 1.0 => 1.0 - x,
            Self::Bilinear => 0.0,
            Self::Bicubic if x < 1.0 => ((A + 2.0) * x - (A + 3.0)) * x * x + 1.0,
            Self::Bicubic if x < 2.0 => (((x - 5.0) * x + 8.0) * x - 4.0) * A,
            Self::Bicubic | Self::Box => 0.0,
        }
    }
}

const A: f64 = -0.5;

/// An axis resized from `from` samples to `to`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Axis {
    pub from: std::num::NonZeroU32,
    pub to: std::num::NonZeroU32,
}

/// The samples one axis of a plane offers a fitting, and where the part to fit lies among them. A plane at the
/// fitted axis's own rate is [`Lattice::whole`]; a half-size chroma plane offers half as many samples, the part
/// may start halfway into the first, and its samples may sit off their cells' centres.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Lattice {
    /// How many samples the fitting may read.
    pub samples: std::num::NonZeroU32,
    /// Where the part starts and how long it is, in samples from the first.
    pub start: f64,
    pub length: f64,
    /// A sample's centre from the centre of its own cell, in samples.
    pub shift: f64,
}

impl Lattice {
    /// A part that is exactly `samples` samples, each at its cell's centre.
    pub fn whole(samples: std::num::NonZeroU32) -> Self {
        Self { samples, start: 0.0, length: f64::from(samples.get()), shift: 0.0 }
    }

    /// The same part seen from the other end, the last sample first: an axis of a turned surface as the
    /// upright picture sees it. [`Taps::backwards`] then reads it in the order its bytes lie.
    pub fn flipped(self) -> Self {
        Self { start: f64::from(self.samples.get()) - (self.start + self.length), shift: -self.shift, ..self }
    }
}

/// One axis's table: `reach` weights per output sample, and per output sample the first input sample it
/// reads and how many.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Taps {
    /// Weights stored per output sample (the widest any needs; the rest are zero).
    pub reach: u32,
    /// `[first, count]` per output sample.
    pub spans: Vec<[i32; 2]>,
    /// `reach` fixed-point weights per output sample.
    pub weights: Vec<i32>,
}

impl Taps {
    pub fn new(axis: Axis, filter: Filter) -> Self {
        Self::over(Lattice::whole(axis.from), axis.to, filter)
    }

    /// The table that makes `to` samples of the part `lattice` describes. For a whole lattice every step is the
    /// reference's own, in its order: adding a start of zero or taking away a shift of zero changes no bit.
    pub fn over(lattice: Lattice, to: std::num::NonZeroU32, filter: Filter) -> Self {
        let (from, to) = (lattice.samples.get(), to.get());
        let scale = lattice.length / f64::from(to);
        // shrinking widens the filter so it covers every input sample; growing keeps it sharp
        let stretch = scale.max(1.0);
        let support = filter.support() * stretch;
        let reach = support.ceil() as usize * 2 + 1; // f64 to usize: a small positive whole number
        let fixed = f64::from(1u32 << PRECISION_BITS);
        let squeeze = 1.0 / stretch; // multiplied, as the reference does: a divide here differs in the last place
        let mut spans = Vec::with_capacity(to as usize);
        let mut weights = vec![0i32; to as usize * reach];
        let mut row = vec![0f64; reach];
        for (out, stored) in weights.chunks_exact_mut(reach).enumerate() {
            // where the output sample lies among the input samples' centres
            let center = lattice.start + (out as f64 + 0.5) * scale - lattice.shift;
            // f64 to i32 truncates toward zero, as the reference's casts do
            let first = ((center - support + 0.5) as i32).max(0);
            let count = ((center + support + 0.5) as i32).min(from as i32) - first; // from <= 65_536 in practice; a larger axis is refused by its caller's region length
            let taken = &mut row[..count.max(0) as usize];
            for (tap, weight) in taken.iter_mut().enumerate() {
                *weight = filter.weight((f64::from(tap as i32 + first) - center + 0.5) * squeeze);
            }
            let sum: f64 = taken.iter().sum();
            for (weight, stored) in taken.iter().zip(stored.iter_mut()) {
                let unit = if sum != 0.0 { weight / sum } else { *weight };
                // half away from zero, then truncate: Pillow's rounding, not `round`
                *stored = (unit * fixed + if unit < 0.0 { -0.5 } else { 0.5 }) as i32;
            }
            spans.push([first, count.max(0)]);
        }
        Self { reach: reach as u32, spans, weights } // reach: at most 2 * ceil(2 * 65_536) + 1
    }

    /// The same table for an axis of `samples` whose samples lie in the other order: every output sample reads
    /// the samples it read, by the weights it read them by, counted from the other end. A kernel given this
    /// walks a turned surface forwards through its bytes; the sums are integer, so the order changes no bit.
    pub fn backwards(mut self, samples: std::num::NonZeroU32) -> Self {
        for (span, weights) in self.spans.iter_mut().zip(self.weights.chunks_exact_mut(self.reach as usize)) {
            let [first, count] = *span;
            weights[..count as usize].reverse(); // a count is never negative (`over`)
            span[0] = samples.get() as i32 - first - count; // as `over`: an axis is at most 65_536 samples in practice
        }
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::num::NonZeroU32;

    fn axis(from: u32, to: u32) -> Axis {
        match (NonZeroU32::new(from), NonZeroU32::new(to)) {
            (Some(from), Some(to)) => Axis { from, to },
            _ => panic!("test: a zero axis"),
        }
    }

    // what this catches: weights that do not sum to one brighten or darken every fitted frame; the rounding
    // may leave the sum a few units of the last place off, never more.
    #[test]
    fn every_output_sample_weighs_its_inputs_to_one() {
        for (from, to, filter) in [(1280, 896, Filter::Bicubic), (720, 504, Filter::Bicubic), (320, 448, Filter::Bicubic), (1280, 896, Filter::Bilinear)] {
            let taps = Taps::new(axis(from, to), filter);
            let one = 1i64 << PRECISION_BITS;
            for stored in taps.weights.chunks_exact(taps.reach as usize) {
                let sum: i64 = stored.iter().map(|w| i64::from(*w)).sum();
                assert!((sum - one).abs() <= i64::from(taps.reach), "{from}->{to} {filter:?}: weights sum to {sum}, not {one}");
            }
        }
    }

    // what this catches: a span past the axis's end reads outside the frame's rows on the device.
    #[test]
    fn no_span_leaves_the_axis() {
        for (from, to) in [(1280, 896), (7, 448), (448, 7), (1, 28), (4096, 28)] {
            let taps = Taps::new(axis(from, to), Filter::Bicubic);
            for [first, count] in &taps.spans {
                assert!(*first >= 0 && *count >= 1 && first + count <= from as i32, "{from}->{to}: span {first}+{count}");
                assert!(*count as u32 <= taps.reach, "{from}->{to}: {count} taps stored in {}", taps.reach);
            }
        }
    }

    // what this catches: a reversed table that is not the same sum over the same samples: a turned frame would
    // fit to a mirrored or shifted picture with no error. Read over the axis's bytes in the other order, the
    // reversed table must weigh every sample exactly as the table it came from, at an edge (where a span is
    // cut short and its weights are fewer than the reach) as in the middle, shrinking, growing and cropped.
    #[test]
    fn a_table_read_backwards_weighs_the_same_samples_the_same() {
        let whole = |from: u32, to: u32| Lattice::whole(axis(from, to).from);
        let part = Lattice { samples: axis(641, 1).from, start: 301.0, length: 333.0, shift: 0.25 };
        for (lattice, to, filter) in [(whole(1280, 896), 896, Filter::Bicubic), (whole(7, 448), 448, Filter::Bicubic), (whole(448, 7), 7, Filter::Bilinear), (part, 448, Filter::Bicubic)] {
            let (samples, to) = (lattice.samples, axis(1, to).to);
            let forwards = Taps::over(lattice, to, filter);
            let backwards = forwards.clone().backwards(samples);
            // every input sample's weight in one output sample, by the sample's place in the axis as stored
            let spread = |taps: &Taps, out: usize, place: fn(i32, i32) -> i32| -> Vec<(i32, i32)> {
                let [first, count] = taps.spans[out];
                let weights = &taps.weights[out * taps.reach as usize..][..count as usize];
                let mut spread: Vec<(i32, i32)> = weights.iter().enumerate().map(|(tap, weight)| (place(first + tap as i32, samples.get() as i32), *weight)).collect();
                spread.sort_unstable();
                spread
            };
            for out in 0..to.get() as usize {
                let [first, count] = backwards.spans[out];
                assert!(first >= 0 && first + count <= samples.get() as i32, "{lattice:?} output {out}: the reversed span {first}+{count} leaves the axis");
                assert_eq!(spread(&forwards, out, |at, _| at), spread(&backwards, out, |at, samples| samples - 1 - at), "{lattice:?} output {out}");
            }
            assert_eq!(backwards.backwards(samples), forwards, "{lattice:?}: reversed twice is not the table");
        }
    }

    // what this catches: an axis that does not change must come out as it went in, or a frame already at the
    // projector's size is blurred for nothing.
    #[test]
    fn an_unchanged_axis_is_the_identity() {
        let taps = Taps::new(axis(64, 64), Filter::Bicubic);
        for (out, stored) in taps.weights.chunks_exact(taps.reach as usize).enumerate() {
            let [first, count] = taps.spans[out];
            for (tap, weight) in stored.iter().take(count as usize).enumerate() {
                let expected = if first + tap as i32 == out as i32 { 1 << PRECISION_BITS } else { 0 };
                assert_eq!(*weight, expected, "output {out}, input {}", first + tap as i32);
            }
        }
    }
}
