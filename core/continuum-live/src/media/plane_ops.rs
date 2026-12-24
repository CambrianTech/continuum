//! What a frame held as decoder planes ([`Lease`]) is turned into when a consumer asks for an image: the upright
//! RGB picture, and the luma fingerprint. Run at the perception buffer's warm cadence, never per arriving frame.
//!
//! The colour matrix is `continuum-frame`'s (`Yuv::to_rgb`, its one owner). Chroma is read at its nearest sample.
//! This is the CPU path until the fit pass (continuum-fit) takes thumbnails on the device the frame is on.

use continuum_frame::{Pixels, Rotation, ToRgb, Yuv};
use continuum_frame_block::Lease;
use image::{DynamicImage, GrayImage, RgbImage};

/// One plane's rows, each `stride` bytes apart.
struct Rows<'a> {
    bytes: &'a [u8],
    stride: usize,
}

impl Rows<'_> {
    /// `count` bytes starting at pixel-byte `at` of row `row`.
    fn get(&self, row: usize, at: usize, count: usize) -> Option<&[u8]> {
        let start = row.checked_mul(self.stride)?.checked_add(at)?;
        self.bytes.get(start..start.checked_add(count)?)
    }
}

fn rows(lease: &Lease, plane: usize) -> Result<Rows<'_>, String> {
    let bytes = lease.plane(plane).ok_or_else(|| format!("the frame has no plane {plane}"))?;
    let span = lease.frame().planes.spans().get(plane).ok_or_else(|| format!("the frame has no plane {plane}"))?;
    Ok(Rows { bytes, stride: span.stride as usize })
}

fn size(lease: &Lease) -> (u32, u32) {
    let (width, height) = lease.frame().desc.size;
    (width.get(), height.get())
}

/// One sample triple through the matrix, to 8-bit RGB.
fn rgb(matrix: &ToRgb, y: u8, u: u8, v: u8) -> [u8; 3] {
    let sample = [f32::from(y) / 255.0, f32::from(u) / 255.0, f32::from(v) / 255.0];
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

/// Fill an RGB picture of the stored size from a luma plane and a way to read each pixel's chroma.
fn from_yuv(
    lease: &Lease,
    yuv: Yuv,
    chroma: impl Fn(usize, usize) -> Option<(u8, u8)>,
) -> Result<RgbImage, String> {
    let (width, height) = size(lease);
    let luma = rows(lease, 0)?;
    let matrix = yuv.to_rgb();
    let mut picture = RgbImage::new(width, height);
    for (row, out) in picture.rows_mut().enumerate() {
        let line = luma.get(row, 0, width as usize).ok_or("the luma plane ends before its last row")?;
        for (column, (pixel, y)) in out.zip(line).enumerate() {
            let (u, v) = chroma(row / 2, column / 2).ok_or("a chroma plane ends before its last row")?;
            pixel.0 = rgb(&matrix, *y, u, v);
        }
    }
    Ok(picture)
}

/// The frame as an upright RGB picture at its own size.
pub fn upright_rgb(lease: &Lease) -> Result<DynamicImage, String> {
    let (width, height) = size(lease);
    let desc = lease.frame().desc;
    let stored = match desc.pixels {
        Pixels::I420(yuv) => {
            let (u, v) = (rows(lease, 1)?, rows(lease, 2)?);
            from_yuv(lease, yuv, |row, column| Some((*u.get(row, column, 1)?.first()?, *v.get(row, column, 1)?.first()?)))?
        }
        Pixels::Nv12(yuv) => {
            let uv = rows(lease, 1)?;
            from_yuv(lease, yuv, |row, column| match uv.get(row, 2 * column, 2)? {
                [u, v] => Some((*u, *v)),
                _ => None,
            })?
        }
        Pixels::Rgba8 | Pixels::Bgra8 => {
            let packed = rows(lease, 0)?;
            let blue_first = desc.pixels == Pixels::Bgra8;
            let mut picture = RgbImage::new(width, height);
            for (row, out) in picture.rows_mut().enumerate() {
                let line = packed.get(row, 0, 4 * width as usize).ok_or("the plane ends before its last row")?;
                for (pixel, texel) in out.zip(line.chunks_exact(4)) {
                    pixel.0 = match (texel, blue_first) {
                        ([b, g, r, _], true) => [*r, *g, *b],
                        ([r, g, b, _], false) => [*r, *g, *b],
                        _ => return Err("a packed pixel is four bytes".into()),
                    };
                }
            }
            picture
        }
    };
    Ok(turned(DynamicImage::ImageRgb8(stored), desc.rotation))
}

/// The frame's luma as an upright greyscale picture at its own size: the change monitor's input, with no colour
/// conversion. A packed RGB frame has no luma plane and goes through [`upright_rgb`].
pub fn upright_luma(lease: &Lease) -> Result<DynamicImage, String> {
    let desc = lease.frame().desc;
    if desc.pixels.yuv().is_none() {
        return Ok(DynamicImage::ImageLuma8(upright_rgb(lease)?.to_luma8()));
    }
    let (width, height) = size(lease);
    let luma = rows(lease, 0)?;
    let mut picture = GrayImage::new(width, height);
    for (row, out) in picture.rows_mut().enumerate() {
        let line = luma.get(row, 0, width as usize).ok_or("the luma plane ends before its last row")?;
        out.zip(line).for_each(|(pixel, y)| pixel.0 = [*y]);
    }
    Ok(turned(DynamicImage::ImageLuma8(picture), desc.rotation))
}
