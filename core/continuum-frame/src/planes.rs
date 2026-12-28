//! Planes a producer already holds in host memory (a software decoder's output): spans of ONE shared mapped
//! block, as the decoder laid them out. The producer writes the block once and the consumer maps it; nothing is
//! repacked to a common format, so a stride is the decoder's own and may exceed the row.
//!
//! Every number here arrives from another process. [`HostPlanes::new`] is the only way to get one, and it checks
//! each span against the mapped length with checked arithmetic before any reader computes an address from it.

use crate::{CaptureTime, Pixels, SurfaceDesc};

/// Where one plane lies in the block. Offsets and strides are in BYTES, never samples.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct PlaneSpan {
    /// The first byte of the plane's first row, from the start of the block.
    pub offset: u64,
    /// Bytes from one row's first byte to the next row's. At least the row's own bytes.
    pub stride: u32,
    pub rows: u32,
}

/// What a plane of a layout must hold: the bytes of one row that are pixels, and how many rows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PlaneShape {
    pub row_bytes: u64,
    pub rows: u32,
}

impl Pixels {
    /// The shape of plane `index` for a luma (or only) plane of `width` by `height`; `None` past the last plane.
    /// A half-size chroma plane of an odd dimension rounds up: the last column and row have chroma too.
    pub fn plane_shape(self, index: usize, (width, height): (u32, u32)) -> Option<PlaneShape> {
        let (w, h) = (u64::from(width), height);
        let (half_w, half_h) = (w.div_ceil(2), h.div_ceil(2));
        let (row_bytes, rows) = match (self, index) {
            (Pixels::Rgba8 | Pixels::Bgra8, 0) => (4 * w, h),
            (Pixels::Nv12(_) | Pixels::I420(_), 0) => (w, h),
            (Pixels::Nv12(_), 1) => (2 * half_w, half_h),
            (Pixels::I420(_), 1 | 2) => (half_w, half_h),
            _ => return None,
        };
        Some(PlaneShape { row_bytes, rows })
    }
}

/// Why a set of spans is not a frame's planes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum PlanesError {
    #[error("the layout has {expected} planes, {given} spans were given")]
    Count { expected: usize, given: usize },
    #[error("plane {plane}: a stride of {stride} bytes is shorter than its {needs}-byte row")]
    Stride { plane: usize, stride: u32, needs: u64 },
    #[error("plane {plane}: {rows} rows, the layout has {expected}")]
    Rows { plane: usize, rows: u32, expected: u32 },
    #[error("plane {plane}: its last row's end does not fit in 64 bits")]
    Overflow { plane: usize },
    #[error("plane {plane}: its last row ends at byte {end} of a {mapped}-byte block")]
    PastEnd { plane: usize, end: u64, mapped: u64 },
    #[error("planes {first} and {second} overlap")]
    Overlap { first: usize, second: usize },
}

/// A frame's planes in one mapped block, every span proven to lie inside it and apart from the others.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HostPlanes {
    spans: [PlaneSpan; 3],
    count: usize,
}

impl HostPlanes {
    /// The planes of `desc` at `spans` in a block of `mapped_len` bytes, or why they are not.
    pub fn new(desc: &SurfaceDesc, spans: &[PlaneSpan], mapped_len: u64) -> Result<Self, PlanesError> {
        let expected = desc.pixels.planes();
        if spans.len() != expected {
            return Err(PlanesError::Count { expected, given: spans.len() });
        }
        let size = (desc.size.0.get(), desc.size.1.get());
        let mut kept = [PlaneSpan { offset: 0, stride: 0, rows: 0 }; 3];
        let mut ends = [0u64; 3];
        for (plane, (span, slot)) in spans.iter().zip(kept.iter_mut()).enumerate() {
            let Some(shape) = desc.pixels.plane_shape(plane, size) else {
                return Err(PlanesError::Count { expected, given: spans.len() });
            };
            if u64::from(span.stride) < shape.row_bytes {
                return Err(PlanesError::Stride { plane, stride: span.stride, needs: shape.row_bytes });
            }
            if span.rows != shape.rows {
                return Err(PlanesError::Rows { plane, rows: span.rows, expected: shape.rows });
            }
            // the last row is only its pixels long: a block may end before that row's padding would
            let end = u64::from(span.rows.saturating_sub(1))
                .checked_mul(u64::from(span.stride))
                .and_then(|rows_before| rows_before.checked_add(shape.row_bytes))
                .and_then(|bytes| span.offset.checked_add(bytes))
                .ok_or(PlanesError::Overflow { plane })?;
            if end > mapped_len {
                return Err(PlanesError::PastEnd { plane, end, mapped: mapped_len });
            }
            for (first, earlier) in spans.iter().enumerate().take(plane) {
                if span.offset < ends[first] && earlier.offset < end {
                    return Err(PlanesError::Overlap { first, second: plane });
                }
            }
            ends[plane] = end;
            *slot = *span;
        }
        Ok(HostPlanes { spans: kept, count: expected })
    }

    /// The spans, in plane order.
    pub fn spans(&self) -> &[PlaneSpan] {
        &self.spans[..self.count]
    }
}

/// When the frame reached this node, in microseconds on this node's monotonic clock. Never the same fact as
/// [`CaptureTime`], which is the source's clock: staleness is judged on this one, order and pacing on that one.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ArrivalTime(pub u64);

/// What crosses from a producer process to the core for one frame held in host memory: which frame, when it
/// arrived, and where its planes are in the block. No pixel and no text.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HostFrame {
    pub desc: SurfaceDesc,
    pub arrived_at: ArrivalTime,
    pub planes: HostPlanes,
}

impl HostFrame {
    pub fn captured_at(&self) -> CaptureTime {
        self.desc.captured_at
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{CaptureSeq, Device, FrameId, Generation, Matrix, Range, Rotation, Siting, SourceId, Stated, Yuv};
    use std::num::NonZeroU32;

    fn desc(pixels: Pixels, width: u32, height: u32) -> SurfaceDesc {
        SurfaceDesc {
            id: FrameId { source: SourceId(1), generation: Generation(0), seq: CaptureSeq(7) },
            captured_at: CaptureTime(1_000),
            size: (NonZeroU32::new(width).unwrap(), NonZeroU32::new(height).unwrap()),
            rotation: Rotation::R0,
            device: Device(0),
            pixels,
        }
    }

    fn yuv() -> Yuv {
        Yuv { matrix: Matrix::Bt709, range: Range::Limited, siting: Siting::Left, stated: Stated::Reported }
    }

    // what this catches: an odd-sized NV12 frame's chroma plane is sized by rounding UP (5x3 luma has 3 chroma
    // columns and 2 rows, 6 bytes a row), the decoder's padded strides are kept as given, and the last row needs
    // only its pixels: a block that ends at the last pixel is whole, one byte shorter is refused. The stride
    // over-read Codex found in #6556 is a reader assuming the last row is a full stride long.
    #[test]
    fn odd_nv12_planes_fit_exactly_and_one_byte_short_is_refused() {
        let frame = desc(Pixels::Nv12(yuv()), 5, 3);
        let spans = [PlaneSpan { offset: 0, stride: 8, rows: 3 }, PlaneSpan { offset: 24, stride: 8, rows: 2 }];
        let end = 24 + 8 + 6;
        assert_eq!(HostPlanes::new(&frame, &spans, end).unwrap().spans(), &spans);
        assert_eq!(HostPlanes::new(&frame, &spans, end - 1), Err(PlanesError::PastEnd { plane: 1, end, mapped: end - 1 }));
    }

    // what this catches: every way a span from another process can be wrong is refused before a reader turns it
    // into an address: the wrong number of planes, a stride shorter than the row, a wrong row count, an offset
    // that wraps 64 bits, and two planes sharing bytes.
    #[test]
    fn a_span_that_is_not_the_layouts_is_refused_with_its_reason() {
        let frame = desc(Pixels::I420(yuv()), 4, 4);
        let good = [
            PlaneSpan { offset: 0, stride: 4, rows: 4 },
            PlaneSpan { offset: 16, stride: 2, rows: 2 },
            PlaneSpan { offset: 20, stride: 2, rows: 2 },
        ];
        assert!(HostPlanes::new(&frame, &good, 24).is_ok());
        assert_eq!(HostPlanes::new(&frame, &good[..2], 24), Err(PlanesError::Count { expected: 3, given: 2 }));

        let with = |plane: usize, span: PlaneSpan| {
            let mut spans = good;
            spans[plane] = span;
            HostPlanes::new(&frame, &spans, 24)
        };
        assert_eq!(
            with(0, PlaneSpan { offset: 0, stride: 3, rows: 4 }),
            Err(PlanesError::Stride { plane: 0, stride: 3, needs: 4 })
        );
        assert_eq!(with(1, PlaneSpan { offset: 16, stride: 2, rows: 3 }), Err(PlanesError::Rows { plane: 1, rows: 3, expected: 2 }));
        assert_eq!(with(2, PlaneSpan { offset: u64::MAX - 2, stride: 2, rows: 2 }), Err(PlanesError::Overflow { plane: 2 }));
        assert_eq!(with(2, PlaneSpan { offset: 18, stride: 2, rows: 2 }), Err(PlanesError::Overlap { first: 1, second: 2 }));
        assert_eq!(with(1, PlaneSpan { offset: 14, stride: 2, rows: 2 }), Err(PlanesError::Overlap { first: 0, second: 1 }));
    }

    // what this catches: a packed layout is one plane of four bytes a pixel, and no layout has a plane past its last.
    #[test]
    fn each_layout_has_its_own_planes() {
        assert_eq!(Pixels::Bgra8.plane_shape(0, (3, 2)), Some(PlaneShape { row_bytes: 12, rows: 2 }));
        assert_eq!(Pixels::Bgra8.plane_shape(1, (3, 2)), None);
        assert_eq!(Pixels::Nv12(yuv()).plane_shape(2, (4, 4)), None);
        assert_eq!(Pixels::I420(yuv()).plane_shape(2, (5, 5)), Some(PlaneShape { row_bytes: 3, rows: 3 }));
    }
}
