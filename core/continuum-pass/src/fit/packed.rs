//! A part of a frame on its own: what a view of it needs, and nothing else of the frame. For a frame that leaves its
//! node, where every byte is sent and every pixel outside the view is somebody's.
//!
//! The part's own stored pixels, row after row with no padding. Chroma is half size, so a part that starts on an odd
//! pixel keeps the place of the pixel before it, sent as zero and never read: the fit of what is packed is the fit of
//! the frame, to the bit. A view asked for at half the part's size or less is averaged over whole squares of pixels
//! first, so what is sent is under twice what was asked for along the tighter side.

use std::num::NonZeroU32;

use continuum_frame::{Edges, PlaneSpan, Pixels, Region, Rotation, Siting, SurfaceDesc, Yuv};

use super::{FitRefused, Framed, Plane};

/// What was packed: the surface it is now, where its planes lie in the bytes written, and the part of it to fit.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Packed {
    pub surface: SurfaceDesc,
    pub part: Region,
    spans: [PlaneSpan; 3],
}

impl Packed {
    pub fn spans(&self) -> &[PlaneSpan] {
        &self.spans[..self.surface.pixels.planes()]
    }
}

/// One axis of the part as it is packed.
#[derive(Clone, Copy)]
struct Axis {
    /// The first stored pixel taken: even, so that chroma's cells stay whole.
    from: u32,
    /// How many pixels are taken, and how many of those are only a place.
    length: u32,
    place: u32,
}

impl Axis {
    fn of(from: u32, length: NonZeroU32, square: u32) -> Self {
        let odd = from % 2;
        match square {
            1 => Self { from: from - odd, length: length.get() + odd, place: odd },
            // a part this much larger than its view gives up its odd first pixel
            _ => Self { from: from + odd, length: length.get() - odd, place: 0 },
        }
    }
}

/// One plane's part, in its own samples of `bytes` bytes each.
struct Samples {
    plane: Plane,
    bytes: usize,
    across: Axis,
    down: Axis,
}

impl Samples {
    /// Append this part, one value for each `square` x `square` of samples, and say where it lies in `out` past `start`.
    fn pack(&self, frame: &[u8], square: u32, start: usize, out: &mut Vec<u8>) -> Result<PlaneSpan, FitRefused> {
        let (wide, rows) = (self.across.length.div_ceil(square), self.down.length.div_ceil(square));
        let stride = wide.checked_mul(self.bytes as u32).ok_or(FitRefused::TooLarge)?;
        let span = PlaneSpan { offset: (out.len() - start) as u64, stride, rows };
        out.reserve(stride as usize * rows as usize);
        let mut sums = vec![0u64; if square == 1 { 0 } else { stride as usize }]; // one row, for every row
        for row in 0..rows {
            if square == 1 {
                let place = self.across.place as usize * self.bytes;
                out.resize(out.len() + place, 0);
                if row < self.down.place {
                    out.resize(out.len() + stride as usize - place, 0);
                } else {
                    out.extend_from_slice(self.row(frame, row)?.get(place..).ok_or(FitRefused::TooLarge)?);
                }
                continue;
            }
            let first = row * square;
            let last = (first + square).min(self.down.length);
            sums.fill(0);
            for line in first..last {
                for (at, sample) in self.row(frame, line)?.chunks_exact(self.bytes).enumerate() {
                    let into = at / square as usize * self.bytes;
                    sums[into..].iter_mut().zip(sample).for_each(|(sum, value)| *sum += u64::from(*value));
                }
            }
            for (at, sum) in sums.iter().enumerate() {
                let across = (self.across.length - (at / self.bytes) as u32 * square).min(square);
                let count = u64::from(across) * u64::from(last - first);
                out.push(((sum + count / 2) / count) as u8); // the mean of bytes is a byte
            }
        }
        Ok(span)
    }

    fn row<'f>(&self, frame: &'f [u8], line: u32) -> Result<&'f [u8], FitRefused> {
        let line = self.down.from as usize + line as usize;
        let from = self.plane.offset as usize + line * self.plane.stride.get() as usize + self.across.from as usize * self.bytes;
        frame.get(from..from + self.across.length as usize * self.bytes).ok_or(FitRefused::TooLarge)
    }
}

impl Axis {
    /// The half-size samples of the same pixels: the first pixel is even, so they start together. A place is a chroma
    /// sample's own pixel as much as its neighbour's, so chroma has none.
    fn halved(self) -> Self {
        Self { from: self.from / 2, length: self.length.div_ceil(2), place: 0 }
    }
}

impl Framed {
    /// Append to `out` the part of `frame` this fits, for a view of `asked` upright pixels.
    pub fn pack_into(&self, surface: &SurfaceDesc, frame: &[u8], asked: (NonZeroU32, NonZeroU32), out: &mut Vec<u8>) -> Result<Packed, FitRefused> {
        let part = self.covered();
        let asked = match self.rotation {
            Rotation::R0 | Rotation::R180 => asked,
            Rotation::R90 | Rotation::R270 => (asked.1, asked.0),
        };
        let square = (part.width.get() / asked.0.get()).min(part.height.get() / asked.1.get()).max(1);
        let (across, down) = (Axis::of(part.left, part.width, square), Axis::of(part.top, part.height, square));
        let colour: &[usize] = match surface.pixels {
            Pixels::Rgba8 | Pixels::Bgra8 => &[4],
            Pixels::Nv12(_) => &[1, 2],
            Pixels::I420(_) => &[1, 1, 1],
        };
        let start = out.len();
        let mut spans = [PlaneSpan { offset: 0, stride: 0, rows: 0 }; 3];
        for (index, ((span, plane), bytes)) in spans.iter_mut().zip(self.planes().into_iter().flatten()).zip(colour).enumerate() {
            let (across, down) = if index == 0 { (across, down) } else { (across.halved(), down.halved()) };
            *span = Samples { plane, bytes: *bytes, across, down }.pack(frame, square, start, out)?;
        }
        let size = |axis: Axis| NonZeroU32::new(axis.length.div_ceil(square)).ok_or(FitRefused::TooLarge);
        let size = (size(across)?, size(down)?);
        // averaged chroma lies a quarter of an old sample off its square's centre: nearer the centre than any edge
        let centred = |yuv: Yuv| if square == 1 { yuv } else { Yuv { siting: Siting::Center, ..yuv } };
        let pixels = match surface.pixels {
            Pixels::Nv12(yuv) => Pixels::Nv12(centred(yuv)),
            Pixels::I420(yuv) => Pixels::I420(centred(yuv)),
            packed => packed,
        };
        let part = upright(self.rotation, size, (across.place, down.place));
        Ok(Packed { surface: SurfaceDesc { size, pixels, ..*surface }, part, spans })
    }
}

/// All of a stored surface past its first `place` pixels, as a part of it upright: [`Framed::covered`], back.
fn upright(turn: Rotation, (wide, tall): (NonZeroU32, NonZeroU32), (left, top): (u32, u32)) -> Region {
    let of = |place: u32, extent: NonZeroU32| place as f32 / extent.get() as f32;
    let (left, top) = (of(left, wide), of(top, tall));
    let edges = match turn {
        Rotation::R0 => Edges { left, top, right: 1.0, bottom: 1.0 },
        Rotation::R90 => Edges { left: 0.0, top: left, right: 1.0 - top, bottom: 1.0 },
        Rotation::R180 => Edges { left: 0.0, top: 0.0, right: 1.0 - left, bottom: 1.0 - top },
        Rotation::R270 => Edges { left: top, top: 0.0, right: 1.0, bottom: 1.0 - left },
    };
    Region::new(edges).unwrap_or(Region::WHOLE) // unwrap_or: a place is one pixel of at least two, so the edges always enclose an area
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fit::proof::{fit_of, Case, Fittable, CASES};
    use crate::Cpu;
    use continuum_blocks::{fixtures::Pages, Regions, TierKind};

    const PAGES: Pages = Pages(TierKind::Ram);

    fn packed(case: &Case, frame: &[u8], asked: [u32; 2]) -> (Packed, Vec<u8>) {
        let (framed, _) = case.layout().expect("test: a layout");
        let asked = asked.map(|side| NonZeroU32::new(side).expect("test: a size"));
        let mut out = vec![9; 5]; // what was written before it stays
        let packed = framed.pack_into(&case.surface().expect("test: a surface"), frame, (asked[0], asked[1]), &mut out).expect("test: it packs");
        assert_eq!(out.drain(..5).collect::<Vec<_>>(), [9; 5]);
        (packed, out)
    }

    fn fits(case: &Case, packed: &Packed, bytes: &[u8]) -> Vec<u32> {
        let planes: Vec<Plane> = packed.spans().iter().map(|span| Plane { offset: span.offset as u32, stride: NonZeroU32::new(span.stride).expect("test: a stride") }).collect();
        let framed = Framed::of(&packed.surface, &planes, packed.part).expect("test: a layout");
        let mut frame = PAGES.region(bytes.len()).expect("test: memory");
        frame.as_mut_slice()[..bytes.len()].copy_from_slice(bytes);
        fit_of(&Cpu, &PAGES, &Fittable { frame: &frame, framed, target: case.target().expect("test: a target") }, 1).expect("test: it fits").bits
    }

    // what this catches: a peer shown a picture that differs from what its own node would have shown her, in any
    // layout, turn or odd part; and a byte sent beyond the part, padding included.
    #[test]
    fn what_is_packed_fits_to_the_same_bits_as_the_frame() {
        for case in &CASES {
            let frame = case.frame(&PAGES).expect("test: a frame");
            let (packed, bytes) = packed(case, frame.as_slice(), [case.crop[2], case.crop[3]]);
            let (framed, target) = case.layout().expect("test: a layout");
            let whole = fit_of(&Cpu, &PAGES, &Fittable { frame: &frame, framed, target }, 1).expect("test: it fits").bits;
            assert!(fits(case, &packed, &bytes) == whole, "{}: another picture", case.name);
            let size = (packed.surface.size.0.get(), packed.surface.size.1.get());
            let tight: u64 = (0..case.pixels.planes()).filter_map(|plane| case.pixels.plane_shape(plane, size)).map(|shape| shape.row_bytes * u64::from(shape.rows)).sum();
            assert_eq!(bytes.len() as u64, tight, "{}: more than its samples", case.name);
            assert!(u64::from(size.0) * u64::from(size.1) <= u64::from(case.crop[2] + 1) * u64::from(case.crop[3] + 1), "{}: {size:?}", case.name);
        }
    }

    // what this catches: a pixel of the room she did not look at leaving its node: every byte the part does not cover
    // is changed here, and what is sent is not.
    #[test]
    fn nothing_outside_the_part_is_sent() {
        for case in CASES.iter().filter(|case| case.crop[..2] != [0, 0] || case.frame[0] <= 640) {
            let whole = case.frame(&PAGES).expect("test: a frame");
            let (framed, _) = case.layout().expect("test: a layout");
            let part = framed.covered();
            let mut other = whole.as_slice().to_vec();
            let (across, down) = ((part.left, part.left + part.width.get()), (part.top, part.top + part.height.get()));
            for (index, plane) in framed.planes().into_iter().flatten().enumerate() {
                let half = u32::from(index > 0);
                let bytes = match case.pixels { Pixels::Rgba8 | Pixels::Bgra8 => 4, Pixels::Nv12(_) if index > 0 => 2, _ => 1 };
                let rows = case.surface().expect("test: a surface").size.1.get().div_ceil(1 + half);
                for row in 0..rows {
                    let from = (plane.offset + row * plane.stride.get()) as usize;
                    let (first, last) = ((across.0 >> half) * bytes, across.1.div_ceil(1 + half) * bytes);
                    let inside = (down.0 >> half..down.1.div_ceil(1 + half)).contains(&row);
                    let end = (from + plane.stride.get() as usize).min(other.len());
                    other[from..end].iter_mut().enumerate().filter(|(at, _)| !inside || !(first..last).contains(&(*at as u32))).for_each(|(_, byte)| *byte = !*byte);
                }
            }
            for asked in [[case.crop[2], case.crop[3]], [case.crop[2] / 3, case.crop[3] / 3]] {
                assert!(packed(case, whole.as_slice(), asked) == packed(case, &other, asked), "{}: a pixel she did not ask for", case.name);
            }
        }
    }

    // what this catches: a sum that no longer fits its integer (white, 4320 x 4320 to one pixel, is past 32 bits), so a
    // bright picture arrives dark.
    #[test]
    fn a_large_white_picture_averages_to_white() {
        let side = NonZeroU32::new(4320).expect("test: a size");
        let surface = crate::fit::proof::surface((side, side), Pixels::Bgra8);
        let stride = NonZeroU32::new(4 * 4320).expect("test: a stride");
        let framed = Framed::of(&surface, &[Plane { offset: 0, stride }], Region::WHOLE).expect("test: a layout");
        let mut out = Vec::new();
        framed.pack_into(&surface, &vec![255; 4 * 4320 * 4320], (NonZeroU32::MIN, NonZeroU32::MIN), &mut out).expect("test: it packs");
        assert_eq!(out, [255; 4]);
    }

    // what this catches: a small look at a large picture sent at the picture's size, or a picture that averaging moved
    // or recoloured.
    #[test]
    fn a_small_look_at_a_large_picture_is_sent_small() {
        for case in CASES.iter().filter(|case| case.frame[0].max(case.frame[1]) >= 1280 && case.to[0] > 28) {
            let small = Case { to: [case.crop[2] / 8, case.crop[3] / 8], ..Case { name: case.name, ..*case } };
            let frame = small.frame(&PAGES).expect("test: a frame");
            let asked = [small.crop[2] / 4, small.crop[3] / 4];
            let (packed, bytes) = packed(&small, frame.as_slice(), asked);
            let upright = packed.surface.upright_size();
            assert!(upright.0.get() < 2 * asked[0] && upright.1.get() < 2 * asked[1] + 2, "{}: sent {upright:?} for {asked:?}", small.name);
            assert!(upright.0.get() + 1 >= asked[0] && upright.1.get() + 1 >= asked[1], "{}: sent {upright:?} for {asked:?}", small.name);
            let (framed, target) = small.layout().expect("test: a layout");
            let whole = fit_of(&Cpu, &PAGES, &Fittable { frame: &frame, framed, target }, 1).expect("test: it fits").bits;
            let sent = fits(&small, &packed, &bytes);
            let apart: f32 = whole.iter().zip(&sent).map(|(a, b)| (f32::from_bits(*a) - f32::from_bits(*b)).abs()).sum::<f32>() / whole.len() as f32;
            assert!(apart < 0.05, "{}: {apart} apart of a range of two", small.name);
        }
    }
}
