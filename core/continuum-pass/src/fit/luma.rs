//! A frame's luma alone, as a small upright full-range byte plane: what a peripheral look, a motion check or a
//! filter reads, made on the device in the same submission as the frame's fits.
//!
//! No new pass across: the luma plane is a one-byte-pixel plane, and [`super::Across`] already resamples one
//! where it lies (a part of the frame is an origin, a turned surface is which axis the pass runs along), with
//! the plane's pitch and byte offset in its parameters. The pass down is [`super::planes::DownLuma`]: the working
//! rows summed into one byte a pixel, through the 256 levels that make a limited-range sample full range. This
//! file is the plan that joins them.
//!
//! The bits are the CPU reduction's that a camera's ring was first filled by (`luma::reduce`): the same box taps,
//! the same two rounded integer passes, the same levels (checked in that module's tests).

use std::num::NonZeroU32;

use continuum_blocks::Regions;

use super::frame::{upright, Layout, Reads};
use super::planes::LumaParams;
use super::{FitRefused, Framed, Makes, Plan, Steps, Words};
use crate::resample::{Filter, Lattice};

impl Plan {
    /// The plan that makes `framed`'s luma an upright full-range plane `to` wide and tall. Refused for a packed
    /// colour surface, which has no luma plane.
    pub fn luma(regions: &dyn Regions, framed: Framed, to: (NonZeroU32, NonZeroU32)) -> Result<Self, FitRefused> {
        let Layout::Planar { luma, yuv, .. } = framed.layout else {
            return Err(FitRefused::LumaOfPacked);
        };
        let (part, turn) = (framed.covered(), framed.rotation);
        let (along, down) = upright(turn, Lattice::whole(part.width), Lattice::whole(part.height));
        let (wide, tall) = (to.0.get(), to.1.get());
        let mut words = Words::default();
        let rows = u64::from(down.lattice.samples.get());
        let across = words.taps(along, to.0, Filter::Box)?;
        let down = LumaParams { wide, tall, down: words.taps(down, to.1, Filter::Box)?, level: words.place(super::planes::level(yuv.range).map(i32::from))? };
        let plane = Reads { plane: luma, turn, left: part.left, top: part.top, pixel: 1, order: [0; 3], samples: part.width, rows: part.height };
        let bytes = |count: u64| usize::try_from(count).map_err(|_| FitRefused::TooLarge);
        Ok(Self {
            framed,
            makes: Makes::Luma(to.0, to.1),
            steps: Steps::Luma(plane.across(across, wide, 0)?, down),
            tables: words.stored(regions)?,
            working_bytes: bytes(u64::from(wide) * rows * 4)?,
            reads: bytes(plane.until())?,
            writes: bytes(u64::from(wide) * u64::from(tall))?,
        })
    }

    /// Whether this is the plan of `framed`'s luma at `to`.
    pub fn is_luma_for(&self, framed: &Framed, to: (NonZeroU32, NonZeroU32)) -> bool {
        self.framed == *framed && self.makes == Makes::Luma(to.0, to.1)
    }
}
