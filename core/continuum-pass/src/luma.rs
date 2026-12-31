//! A frame's luma plane reduced to a small upright full-range plane: what a camera's low-rate ring holds.
//!
//! Existing owners used, none copied: the tables are [`crate::resample::Taps`] with the box filter, and a
//! turned plane is read through [`crate::fit::frame::upright`] exactly as the fit reads one, forwards through
//! its bytes. This file is the new root for one thing only: the two integer passes over a single plane with
//! bytes out, which the fit (three channels, floats out) does not make.
//!
//! [`LumaPlan`] is made once per pair of geometries and reused every tick; [`reduce`] writes where the
//! caller's destination lies and allocates nothing.

use std::num::NonZeroU32;

use continuum_frame::{Range, Rotation};

use crate::fit::frame::upright;
use crate::fit::planes::level;
use crate::resample::{Filter, Lattice, Taps, PRECISION_BITS};

/// The luma plane as the decoder holds it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LumaFrom {
    /// Width and height in samples, as stored.
    pub size: (NonZeroU32, NonZeroU32),
    /// Bytes from one stored row's start to the next.
    pub stride: NonZeroU32,
    /// How the stored plane must be turned to be upright.
    pub turn: Rotation,
    pub range: Range,
}

/// Why a reduction was refused. Nothing was read or written.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LumaRefused {
    /// The stride is shorter than a row.
    StrideShort { stride: u32, width: u32 },
    /// The plane given holds fewer bytes than the plan reads.
    YShort { holds: usize, reads: usize },
    /// The destination is not exactly the reduced plane.
    IntoLen { holds: usize, writes: usize },
    /// The geometry does not fit the address space.
    TooLarge,
}

impl std::fmt::Display for LumaRefused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::StrideShort { stride, width } => write!(f, "a luma row of {width} samples does not fit its stride of {stride} bytes"),
            Self::YShort { holds, reads } => write!(f, "the luma plane holds {holds} bytes and the reduction reads {reads}"),
            Self::IntoLen { holds, writes } => write!(f, "the destination holds {holds} bytes and the reduced plane is {writes}"),
            Self::TooLarge => f.write_str("the luma geometry does not fit the address space"),
        }
    }
}

impl std::error::Error for LumaRefused {}

/// One pair of geometries, reduced the same way every tick.
#[derive(Clone, Debug)]
pub struct LumaPlan {
    /// The reduced plane: upright width and height.
    to: (usize, usize),
    /// The pass along the upright picture's rows, and the one down its columns.
    across: Taps,
    down: Taps,
    /// Bytes from one sample to the next along the across pass, from one of its lines to the next, and how
    /// many lines there are.
    along: usize,
    next: usize,
    lines: usize,
    /// One byte per line per reduced column: the across pass's result, read by the down pass.
    working: Vec<u8>,
    /// A sample's full-range value.
    level: [u8; 256],
    reads: usize,
}

impl LumaPlan {
    /// The plan that reduces `from` to an upright plane `to` wide and tall.
    pub fn new(from: LumaFrom, to: (NonZeroU32, NonZeroU32)) -> Result<Self, LumaRefused> {
        let (wide, tall) = from.size;
        if from.stride < wide {
            return Err(LumaRefused::StrideShort { stride: from.stride.get(), width: wide.get() });
        }
        let (across, down) = upright(from.turn, Lattice::whole(wide), Lattice::whole(tall));
        let taps = |reading: crate::fit::frame::Reading, to: NonZeroU32| {
            let taps = Taps::over(reading.lattice, to, Filter::Box);
            if reading.backwards { taps.backwards(reading.lattice.samples) } else { taps }
        };
        let size = |n: NonZeroU32| usize::try_from(n.get()).map_err(|_| LumaRefused::TooLarge);
        let (stride, wide_bytes, tall_rows) = (size(from.stride)?, size(wide)?, size(tall)?);
        // unturned or upside down the across pass runs along stored rows; a quarter turn runs it down columns
        let (along, next, lines) = match from.turn {
            Rotation::R0 | Rotation::R180 => (1, stride, tall_rows),
            Rotation::R90 | Rotation::R270 => (stride, 1, wide_bytes),
        };
        let to = (size(to.0)?, size(to.1)?);
        let reads = (tall_rows - 1).checked_mul(stride).and_then(|rows| rows.checked_add(wide_bytes)).ok_or(LumaRefused::TooLarge)?;
        let working = lines.checked_mul(to.0).ok_or(LumaRefused::TooLarge)?;
        to.0.checked_mul(to.1).ok_or(LumaRefused::TooLarge)?;
        Ok(Self { to, across: taps(across, to_axis(to.0)?), down: taps(down, to_axis(to.1)?), along, next, lines, working: vec![0; working], level: level(from.range), reads })
    }

    /// The bytes of the plane a reduction reads, and the bytes it writes.
    pub fn reads(&self) -> usize {
        self.reads
    }

    pub fn writes(&self) -> usize {
        self.to.0 * self.to.1
    }
}

fn to_axis(samples: usize) -> Result<NonZeroU32, LumaRefused> {
    u32::try_from(samples).ok().and_then(NonZeroU32::new).ok_or(LumaRefused::TooLarge)
}

/// A weighted sum in the tables' fixed point, as a sample.
fn sample(sum: i32) -> u8 {
    ((sum + (1 << (PRECISION_BITS - 1))) >> PRECISION_BITS).clamp(0, 255) as u8
}

/// Reduce the luma plane `y` into `into`: upright, full range, tight rows of the plan's width.
pub fn reduce(plan: &mut LumaPlan, y: &[u8], into: &mut [u8]) -> Result<(), LumaRefused> {
    if y.len() < plan.reads {
        return Err(LumaRefused::YShort { holds: y.len(), reads: plan.reads });
    }
    let (wide, tall) = plan.to;
    if into.len() != wide * tall {
        return Err(LumaRefused::IntoLen { holds: into.len(), writes: wide * tall });
    }
    let (across, down, along, next) = (&plan.across, &plan.down, plan.along, plan.next);
    let reach = across.reach as usize;
    for (line, made) in plan.working.chunks_exact_mut(wide).enumerate() {
        let from = line * next;
        for ((out, span), weights) in made.iter_mut().zip(&across.spans).zip(across.weights.chunks_exact(reach)) {
            // a span lies inside its axis (`Taps::over`), so neither is negative
            let (first, count) = (span[0] as usize, span[1] as usize);
            let sum: i32 = weights[..count].iter().enumerate().map(|(tap, weight)| weight * i32::from(y[from + (first + tap) * along])).sum();
            *out = sample(sum);
        }
    }
    let reach = down.reach as usize;
    let working = &plan.working;
    debug_assert_eq!(working.len(), plan.lines * wide);
    for ((row, span), weights) in into.chunks_exact_mut(wide).zip(&down.spans).zip(down.weights.chunks_exact(reach)) {
        let (first, count) = (span[0] as usize, span[1] as usize);
        for (column, out) in row.iter_mut().enumerate() {
            let sum: i32 = weights[..count].iter().enumerate().map(|(tap, weight)| weight * i32::from(working[(first + tap) * wide + column])).sum();
            *out = plan.level[usize::from(sample(sum))];
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn n(v: u32) -> NonZeroU32 {
        NonZeroU32::new(v).unwrap_or(NonZeroU32::MIN)
    }

    /// A stored plane's shape: its samples and the bytes from one row to the next.
    #[derive(Clone, Copy)]
    struct Stored {
        wide: usize,
        tall: usize,
        stride: usize,
    }

    impl Stored {
        fn from(self, turn: Rotation, range: Range) -> LumaFrom {
            LumaFrom { size: (n(self.wide as u32), n(self.tall as u32)), stride: n(self.stride as u32), turn, range }
        }

        /// A plane with no two neighbours alike, rows padded to the stride with a value a correct read never sees.
        fn plane(self) -> Vec<u8> {
            let mut y = vec![255u8; self.tall * self.stride];
            for (row, bytes) in y.chunks_exact_mut(self.stride).enumerate() {
                for (column, sample) in bytes[..self.wide].iter_mut().enumerate() {
                    *sample = ((row * 37 + column * 11 + (row * column) % 7) % 200) as u8;
                }
            }
            y
        }
    }

    fn reduced(from: LumaFrom, to: (u32, u32), y: &[u8]) -> Vec<u8> {
        let mut plan = LumaPlan::new(from, (n(to.0), n(to.1))).unwrap_or_else(|refused| panic!("test: plan refused: {refused}"));
        let mut into = vec![0u8; plan.writes()];
        if let Err(refused) = reduce(&mut plan, y, &mut into) {
            panic!("test: reduce refused: {refused}");
        }
        into
    }

    // what this catches: a box that reads a neighbour's samples, drops one, or reads the row padding: at a whole
    // ratio every output sample must be the rounded mean of exactly its own block (rows first, then columns).
    #[test]
    fn at_a_whole_ratio_each_sample_is_the_mean_of_its_own_block() {
        let stored = Stored { wide: 64, tall: 48, stride: 80 };
        let (Stored { wide, tall, stride }, by) = (stored, 8usize);
        let y = stored.plane();
        let got = reduced(stored.from(Rotation::R0, Range::Full), (8, 6), &y);
        let mean = |sum: usize| ((sum * 2 + by) / (by * 2)) as u8;
        for row in 0..tall / by {
            for column in 0..wide / by {
                let lines: Vec<usize> = (0..by).map(|r| usize::from(mean((0..by).map(|c| usize::from(y[(row * by + r) * stride + column * by + c])).sum()))).collect();
                assert_eq!(got[row * (wide / by) + column], mean(lines.iter().sum()), "sample {column},{row}");
            }
        }
    }

    // what this catches: a turn read mirrored, transposed or from the wrong end: a stored plane that is the
    // upright picture turned must reduce to the bytes the upright picture reduces to.
    #[test]
    fn a_turned_plane_reduces_to_the_upright_pictures_bytes() {
        let (wide, tall) = (48usize, 32usize);
        let whole = Stored { wide, tall, stride: wide };
        let upright = whole.plane();
        let expected = reduced(whole.from(Rotation::R0, Range::Full), (12, 8), &upright);
        // where the upright sample (x, y) is stored, and the stored size, for each turn (fit/frame.rs)
        // (upright x, upright y) and the stored (width, height) to the stored (x, y)
        type Place = fn((usize, usize), (usize, usize)) -> (usize, usize);
        let turns: [(Rotation, bool, Place); 3] = [
            (Rotation::R90, true, |(x, y), (_, tall_stored)| (y, tall_stored - 1 - x)),
            (Rotation::R180, false, |(x, y), (wide_stored, tall_stored)| (wide_stored - 1 - x, tall_stored - 1 - y)),
            (Rotation::R270, true, |(x, y), (wide_stored, _)| (wide_stored - 1 - y, x)),
        ];
        for (turn, quarter, stored_at) in turns {
            let (wide_stored, tall_stored) = if quarter { (tall, wide) } else { (wide, tall) };
            let stride = wide_stored + 5;
            let mut stored = vec![255u8; tall_stored * stride];
            for y in 0..tall {
                for x in 0..wide {
                    let (xs, ys) = stored_at((x, y), (wide_stored, tall_stored));
                    stored[ys * stride + xs] = upright[y * wide + x];
                }
            }
            let got = reduced(Stored { wide: wide_stored, tall: tall_stored, stride }.from(turn, Range::Full), (12, 8), &stored);
            assert_eq!(got, expected, "{turn:?}");
        }
    }

    // what this catches: a level table off by one at either end, and a ratio that is not whole brightening or
    // darkening a flat picture (weights that do not sum to one).
    #[test]
    fn limited_range_spreads_to_full_and_a_flat_plane_stays_flat() {
        const FLAT: Stored = Stored { wide: 100, tall: 70, stride: 100 };
        for (stored, full) in [(16u8, 0u8), (235, 255), (0, 0), (255, 255), (126, 128)] {
            let y = vec![stored; 100 * 70];
            let got = reduced(FLAT.from(Rotation::R0, Range::Limited), (33, 20), &y);
            assert!(got.iter().all(|sample| *sample == full), "limited {stored} is full {full}, got {:?}", &got[..4]);
        }
        let got = reduced(FLAT.from(Rotation::R270, Range::Full), (20, 33), &vec![77u8; 100 * 70]);
        assert!(got.iter().all(|sample| *sample == 77));
    }

    // what this catches: a short plane or a wrong destination read or written past its end instead of refused.
    #[test]
    fn a_short_plane_and_a_wrong_destination_are_refused_by_length() {
        let padded = Stored { wide: 64, tall: 48, stride: 80 };
        let Ok(mut plan) = LumaPlan::new(padded.from(Rotation::R0, Range::Full), (n(8), n(6))) else { panic!("test: plan refused") };
        assert_eq!(plan.reads(), 47 * 80 + 64);
        let (y, mut into) = (vec![0u8; plan.reads()], vec![0u8; 48]);
        assert_eq!(reduce(&mut plan, &y[..y.len() - 1], &mut into), Err(LumaRefused::YShort { holds: y.len() - 1, reads: y.len() }));
        assert_eq!(reduce(&mut plan, &y, &mut into[..47]), Err(LumaRefused::IntoLen { holds: 47, writes: 48 }));
        assert_eq!(reduce(&mut plan, &y, &mut into), Ok(()));
        assert_eq!(LumaPlan::new(Stored { stride: 63, ..padded }.from(Rotation::R0, Range::Full), (n(8), n(6))).err(), Some(LumaRefused::StrideShort { stride: 63, width: 64 }));
    }

    // what this catches: a device's luma plane differing from this reduction, which it replaces (a tap table for
    // the wrong axis of a turned surface, a limited-range level missed, a pitch read as a width). Every planar
    // proof layout, upright and turned, limited and full range, at a thumbnail and at an odd size.
    #[test]
    fn a_devices_luma_plane_is_this_reductions_bytes() -> Result<(), Box<dyn std::error::Error>> {
        use crate::fit::proof::{luma_of, Luma, CASES};
        use continuum_blocks::{fixtures::Pages, TierKind};
        let mut planar = 0;
        for case in &CASES {
            for to in [(n(64), n(36)), (n(37), n(53))] {
                let Some(Luma { made, framed, plane, frame }) = luma_of(&crate::Cpu, &Pages(TierKind::Unified), case, to)? else { continue };
                let Some(yuv) = case.pixels.yuv() else { continue };
                let mut plan = LumaPlan::new(LumaFrom { size: framed.size, stride: plane.stride, turn: framed.rotation, range: yuv.range }, to)?;
                let mut reduced = vec![0u8; made.len()];
                reduce(&mut plan, &frame.as_slice()[plane.offset as usize..], &mut reduced)?;
                assert!(made == reduced, "{}: the device's luma at {to:?} differs from the reduction's", case.name);
                assert!(made.iter().any(|sample| *sample != made[0]), "{}: a flat plane proves nothing", case.name);
                planar += 1;
            }
        }
        assert_eq!(planar, 10, "five planar proof layouts, two sizes each");
        Ok(())
    }
}
