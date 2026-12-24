//! What a frame held as decoder planes ([`Lease`]) is turned into when a consumer asks for an image: the upright
//! RGB picture, and the luma fingerprint. Run at the perception buffer's warm cadence, never per arriving frame.
//!
//! The colour matrix is `continuum-frame`'s (`Yuv::to_rgb`, its one owner). Chroma is read at its nearest sample.
//! This is the CPU path until the fit pass (continuum-fit) takes thumbnails on the device the frame is on.

use continuum_frame::{Pixels, Rotation, ToRgb, Yuv};
use continuum_frame_block::Lease;
use image::{DynamicImage, GrayImage, RgbImage};

/// Why a held frame could not be read as a picture. The reader checked every span against the block when it
/// admitted the frame, so either is a defect in that check, never a short camera frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum PlaneError {
    #[error("the frame has no plane {0}")]
    Missing(usize),
    #[error("plane {0} ends before the frame's last row")]
    Short(usize),
}

/// One plane's rows, each `stride` bytes apart.
struct Rows<'a> {
    plane: usize,
    bytes: &'a [u8],
    stride: usize,
}

impl Rows<'_> {
    /// The bytes `within` row `row`.
    fn get(&self, row: usize, within: std::ops::Range<usize>) -> Option<&[u8]> {
        let start = row.checked_mul(self.stride)?;
        self.bytes.get(start.checked_add(within.start)?..start.checked_add(within.end)?)
    }

    /// The first `count` bytes of row `row`: one whole row of pixels.
    fn line(&self, row: usize, count: usize) -> Result<&[u8], PlaneError> {
        self.get(row, 0..count).ok_or(PlaneError::Short(self.plane))
    }
}

fn rows(lease: &Lease, plane: usize) -> Result<Rows<'_>, PlaneError> {
    let bytes = lease.plane(plane).ok_or(PlaneError::Missing(plane))?;
    let span = lease.frame().planes.spans().get(plane).ok_or(PlaneError::Missing(plane))?;
    Ok(Rows { plane, bytes, stride: span.stride as usize })
}

fn size(lease: &Lease) -> (u32, u32) {
    let (width, height) = lease.frame().desc.size;
    (width.get(), height.get())
}

/// One sample triple through the matrix, to 8-bit RGB.
fn rgb(matrix: &ToRgb, yuv: [u8; 3]) -> [u8; 3] {
    let sample = yuv.map(|code| f32::from(code) / 255.0);
    matrix.map(|row| {
        let value = row[0] * sample[0] + row[1] * sample[1] + row[2] * sample[2] + row[3];
        (value.clamp(0.0, 1.0) * 255.0).round() as u8 // clamped to 0..=255 before the cast
    })
}

fn turned(stored: DynamicImage, rotation: Rotation) -> DynamicImage {
    match rotation {
        Rotation::R0 => stored,
        Rotation::R90 => stored.rotate90(),
        Rotation::R180 => stored.rotate180(),
        Rotation::R270 => stored.rotate270(),
    }
}

/// Fill an RGB picture of the stored size from a luma plane and a way to read each pixel's chroma (plane 1's
/// row and column, halved).
fn from_yuv(
    lease: &Lease,
    yuv: Yuv,
    chroma: impl Fn(usize, usize) -> Option<(u8, u8)>,
) -> Result<RgbImage, PlaneError> {
    let (width, height) = size(lease);
    let luma = rows(lease, 0)?;
    let matrix = yuv.to_rgb();
    let mut picture = RgbImage::new(width, height);
    for (row, out) in picture.rows_mut().enumerate() {
        let line = luma.line(row, width as usize)?;
        for (column, (pixel, y)) in out.zip(line).enumerate() {
            let (u, v) = chroma(row / 2, column / 2).ok_or(PlaneError::Short(1))?;
            pixel.0 = rgb(&matrix, [*y, u, v]);
        }
    }
    Ok(picture)
}

/// The frame as an upright RGB picture at its own size.
pub fn upright_rgb(lease: &Lease) -> Result<DynamicImage, PlaneError> {
    let (width, height) = size(lease);
    let desc = lease.frame().desc;
    let stored = match desc.pixels {
        Pixels::I420(yuv) => {
            let (u, v) = (rows(lease, 1)?, rows(lease, 2)?);
            from_yuv(lease, yuv, |row, column| {
                Some((*u.get(row, column..column + 1)?.first()?, *v.get(row, column..column + 1)?.first()?))
            })?
        }
        Pixels::Nv12(yuv) => {
            let uv = rows(lease, 1)?;
            from_yuv(lease, yuv, |row, column| match uv.get(row, 2 * column..2 * column + 2)? {
                [u, v] => Some((*u, *v)),
                _ => None,
            })?
        }
        Pixels::Rgba8 | Pixels::Bgra8 => {
            let packed = rows(lease, 0)?;
            let blue_first = desc.pixels == Pixels::Bgra8;
            let mut picture = RgbImage::new(width, height);
            for (row, out) in picture.rows_mut().enumerate() {
                let line = packed.line(row, 4 * width as usize)?;
                for (pixel, texel) in out.zip(line.chunks_exact(4)) {
                    // chunks_exact(4) yields exactly four bytes, so one of the two patterns always matches
                    if let ([first, g, last, _], true) | ([last, g, first, _], false) = (texel, blue_first) {
                        pixel.0 = [*last, *g, *first];
                    }
                }
            }
            picture
        }
    };
    Ok(turned(DynamicImage::ImageRgb8(stored), desc.rotation))
}

/// The frame's luma as an upright greyscale picture at its own size: the change monitor's input, with no colour
/// conversion. A packed RGB frame has no luma plane and goes through [`upright_rgb`].
pub fn upright_luma(lease: &Lease) -> Result<DynamicImage, PlaneError> {
    let desc = lease.frame().desc;
    if desc.pixels.yuv().is_none() {
        return Ok(DynamicImage::ImageLuma8(upright_rgb(lease)?.to_luma8()));
    }
    let (width, height) = size(lease);
    let luma = rows(lease, 0)?;
    let mut picture = GrayImage::new(width, height);
    for (row, out) in picture.rows_mut().enumerate() {
        let line = luma.line(row, width as usize)?;
        out.zip(line).for_each(|(pixel, y)| pixel.0 = [*y]);
    }
    Ok(turned(DynamicImage::ImageLuma8(picture), desc.rotation))
}
