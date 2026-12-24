//! A decoded frame's luma and chroma planes read where the decoder left them, on macOS.
//!
//! New root, and why no owner fits: the decoder's frame here is a `CVPixelBuffer` behind WebRTC's opaque
//! native buffer, and until now the only way to its samples was `to_i420`, which copies and converts every
//! plane (three planes at full size per sampled frame). Nothing in the tree reads a pixel buffer's planes in
//! place. The colour facts it reports are `continuum_frame`'s own types, not a second description.
//!
//! [`planes`] locks the buffer read-only for the life of the caller's closure and unlocks it on return; the
//! slices it lends cannot outlive the lock. A buffer that is not a two-plane 4:2:0 pixel buffer is refused by
//! name, and the caller keeps its existing path for it.

use std::ffi::c_void;

use continuum_frame::{Matrix, Range, Siting, Stated, Yuv};
use livekit::webrtc::video_frame::VideoBuffer;

/// Why a buffer's planes were not lent. Nothing was read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlanesRefused {
    /// The buffer is not backed by a pixel buffer: the caller's own path for decoded planes applies.
    NotNative,
    /// A pixel buffer in a format other than two-plane 4:2:0 at 8 bits (its four-character code).
    Format(u32),
    /// The pixel buffer would not lock for reading; CoreVideo's own status.
    Lock(i32),
    /// A locked buffer that states no address or a row shorter than its width for a plane.
    Plane { plane: usize },
}

impl std::fmt::Display for PlanesRefused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotNative => f.write_str("the frame is not backed by a pixel buffer"),
            Self::Format(code) => write!(f, "the pixel buffer's format {:?} is not two-plane 4:2:0", code.to_be_bytes().map(char::from)),
            Self::Lock(status) => write!(f, "the pixel buffer would not lock for reading (CoreVideo status {status})"),
            Self::Plane { plane } => write!(f, "the locked pixel buffer states no usable rows for plane {plane}"),
        }
    }
}

impl std::error::Error for PlanesRefused {}

/// The two planes of one frame, lent for the life of the lock.
#[derive(Clone, Copy, Debug)]
pub struct Planes<'a> {
    /// The frame's width and height in luma samples, as stored.
    pub size: (u32, u32),
    pub yuv: Yuv,
    /// Luma: `size.1` rows of `y_stride` bytes, the last cut at its `size.0` samples.
    pub y: &'a [u8],
    pub y_stride: usize,
    /// Interleaved Cb and Cr at half size each way, rounded up.
    pub cbcr: &'a [u8],
    pub cbcr_stride: usize,
}

/// Lend `buffer`'s planes to `read`, in place.
pub fn planes<R>(buffer: &dyn VideoBuffer, read: impl FnOnce(Planes<'_>) -> R) -> Result<R, PlanesRefused> {
    let native = buffer.as_native().ok_or(PlanesRefused::NotNative)?;
    // SAFETY: the native buffer keeps its pixel buffer alive while it is borrowed, which outlasts this call.
    unsafe { planes_of(native.get_cv_pixel_buffer(), read) }
}

const NV12_LIMITED: u32 = u32::from_be_bytes(*b"420v");
const NV12_FULL: u32 = u32::from_be_bytes(*b"420f");
const READ_ONLY: u64 = 1; // kCVPixelBufferLock_ReadOnly

/// # Safety
/// `pixels` is null or a valid `CVPixelBufferRef` that stays alive for the call.
unsafe fn planes_of<R>(pixels: *mut c_void, read: impl FnOnce(Planes<'_>) -> R) -> Result<R, PlanesRefused> {
    if pixels.is_null() {
        return Err(PlanesRefused::NotNative);
    }
    // SAFETY (every call below): `pixels` is a live pixel buffer by the caller's contract.
    let format = unsafe { CVPixelBufferGetPixelFormatType(pixels) };
    let range = match format {
        NV12_LIMITED => Range::Limited,
        NV12_FULL => Range::Full,
        other => return Err(PlanesRefused::Format(other)),
    };
    let status = unsafe { CVPixelBufferLockBaseAddress(pixels, READ_ONLY) };
    if status != 0 {
        return Err(PlanesRefused::Lock(status));
    }
    let locked = Locked(pixels);
    let size = unsafe { (CVPixelBufferGetWidth(pixels), CVPixelBufferGetHeight(pixels)) };
    // a plane's bytes: every row but the last whole, the last cut at its samples
    let plane = |index: usize, bytes_per_sample_column: usize| -> Result<(&[u8], usize), PlanesRefused> {
        let (base, stride, wide, tall) = unsafe {
            (CVPixelBufferGetBaseAddressOfPlane(locked.0, index), CVPixelBufferGetBytesPerRowOfPlane(locked.0, index), CVPixelBufferGetWidthOfPlane(locked.0, index), CVPixelBufferGetHeightOfPlane(locked.0, index))
        };
        let row = wide.checked_mul(bytes_per_sample_column).filter(|row| *row >= 1 && *row <= stride);
        let len = row.zip(tall.checked_sub(1)).and_then(|(row, above)| above.checked_mul(stride)?.checked_add(row));
        match (base.is_null(), len) {
            // SAFETY: the buffer is locked for reading, so its plane's rows are mapped at `base` for `len`
            // bytes until `locked` drops, which is after `read` returns.
            (false, Some(len)) => Ok((unsafe { std::slice::from_raw_parts(base.cast::<u8>(), len) }, stride)),
            _ => Err(PlanesRefused::Plane { plane: index }),
        }
    };
    let ((y, y_stride), (cbcr, cbcr_stride)) = (plane(0, 1)?, plane(1, 2)?);
    let (wide, tall) = (u32::try_from(size.0), u32::try_from(size.1));
    let (Ok(wide), Ok(tall)) = (wide, tall) else { return Err(PlanesRefused::Plane { plane: 0 }) };
    let made = read(Planes { size: (wide, tall), yuv: colour(locked.0, range), y, y_stride, cbcr, cbcr_stride });
    drop(locked);
    Ok(made)
}

/// The read lock, released when it drops: on return and on a panic in the caller's closure alike.
struct Locked(*mut c_void);

impl Drop for Locked {
    fn drop(&mut self) {
        // SAFETY: this buffer was locked with the same flag by `planes_of`.
        unsafe { CVPixelBufferUnlockBaseAddress(self.0, READ_ONLY) };
    }
}

/// The buffer's colour facts. The range is its format's. The matrix and siting are its attachments when the
/// decoder set a matrix; with none, they are what WebRTC's own conversions assume for a stream that states
/// nothing (BT.601, chroma on the left column), and are marked as the codec's default.
fn colour(pixels: *mut c_void, range: Range) -> Yuv {
    // SAFETY: the keys and values are CoreVideo's own constants; the attachment is released after comparing.
    let attached = |key: *const c_void, among: &[(*const c_void, u8)]| -> Option<u8> {
        let value = unsafe { CVBufferCopyAttachment(pixels, key, std::ptr::null_mut()) };
        if value.is_null() {
            return None;
        }
        let found = among.iter().find(|(named, _)| unsafe { CFEqual(value, *named) } != 0).map(|(_, which)| *which);
        unsafe { CFRelease(value) };
        found
    };
    let (matrix, siting) = unsafe {
        (
            attached(kCVImageBufferYCbCrMatrixKey, &[(kCVImageBufferYCbCrMatrix_ITU_R_601_4, 0), (kCVImageBufferYCbCrMatrix_ITU_R_709_2, 1), (kCVImageBufferYCbCrMatrix_ITU_R_2020, 2)]),
            attached(kCVImageBufferChromaLocationTopFieldKey, &[(kCVImageBufferChromaLocation_Left, 0), (kCVImageBufferChromaLocation_Center, 1), (kCVImageBufferChromaLocation_TopLeft, 2)]),
        )
    };
    let siting = match siting {
        Some(1) => Siting::Center,
        Some(2) => Siting::TopLeft,
        _ => Siting::Left,
    };
    match matrix {
        Some(0) => Yuv { matrix: Matrix::Bt601, range, siting, stated: Stated::Reported },
        Some(1) => Yuv { matrix: Matrix::Bt709, range, siting, stated: Stated::Reported },
        Some(_) => Yuv { matrix: Matrix::Bt2020, range, siting, stated: Stated::Reported },
        None => Yuv { matrix: Matrix::Bt601, range, siting, stated: Stated::CodecDefault },
    }
}

#[link(name = "CoreVideo", kind = "framework")]
#[allow(non_upper_case_globals)]
extern "C" {
    fn CVPixelBufferGetPixelFormatType(pixels: *mut c_void) -> u32;
    fn CVPixelBufferLockBaseAddress(pixels: *mut c_void, flags: u64) -> i32;
    fn CVPixelBufferUnlockBaseAddress(pixels: *mut c_void, flags: u64) -> i32;
    fn CVPixelBufferGetWidth(pixels: *mut c_void) -> usize;
    fn CVPixelBufferGetHeight(pixels: *mut c_void) -> usize;
    fn CVPixelBufferGetBaseAddressOfPlane(pixels: *mut c_void, plane: usize) -> *mut c_void;
    fn CVPixelBufferGetBytesPerRowOfPlane(pixels: *mut c_void, plane: usize) -> usize;
    fn CVPixelBufferGetWidthOfPlane(pixels: *mut c_void, plane: usize) -> usize;
    fn CVPixelBufferGetHeightOfPlane(pixels: *mut c_void, plane: usize) -> usize;
    fn CVBufferCopyAttachment(buffer: *mut c_void, key: *const c_void, mode: *mut u32) -> *const c_void;
    static kCVImageBufferYCbCrMatrixKey: *const c_void;
    static kCVImageBufferYCbCrMatrix_ITU_R_601_4: *const c_void;
    static kCVImageBufferYCbCrMatrix_ITU_R_709_2: *const c_void;
    static kCVImageBufferYCbCrMatrix_ITU_R_2020: *const c_void;
    static kCVImageBufferChromaLocationTopFieldKey: *const c_void;
    static kCVImageBufferChromaLocation_Left: *const c_void;
    static kCVImageBufferChromaLocation_Center: *const c_void;
    static kCVImageBufferChromaLocation_TopLeft: *const c_void;
}

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    fn CFEqual(a: *const c_void, b: *const c_void) -> u8;
    fn CFRelease(value: *const c_void);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[link(name = "CoreVideo", kind = "framework")]
    #[allow(non_upper_case_globals)]
    extern "C" {
        fn CVPixelBufferCreate(allocator: *const c_void, width: usize, height: usize, format: u32, attributes: *const c_void, out: *mut *mut c_void) -> i32;
        fn CVBufferSetAttachment(buffer: *mut c_void, key: *const c_void, value: *const c_void, mode: u32);
        static kCVPixelBufferIOSurfacePropertiesKey: *const c_void;
    }

    #[link(name = "CoreFoundation", kind = "framework")]
    #[allow(non_upper_case_globals)]
    extern "C" {
        fn CFDictionaryCreate(allocator: *const c_void, keys: *const *const c_void, values: *const *const c_void, count: isize, key_calls: *const c_void, value_calls: *const c_void) -> *const c_void;
        static kCFTypeDictionaryKeyCallBacks: c_void;
        static kCFTypeDictionaryValueCallBacks: c_void;
    }

    /// The pixel buffer a test asks for.
    #[derive(Clone, Copy)]
    struct Asked {
        wide: usize,
        tall: usize,
        format: u32,
    }

    /// One byte of a plane.
    #[derive(Clone, Copy)]
    struct At {
        plane: usize,
        row: usize,
        column: usize,
    }

    /// A real pixel buffer backed by an IOSurface, as a hardware decoder hands one over.
    fn surface(Asked { wide, tall, format }: Asked) -> *mut c_void {
        unsafe {
            let calls = (std::ptr::addr_of!(kCFTypeDictionaryKeyCallBacks).cast::<c_void>(), std::ptr::addr_of!(kCFTypeDictionaryValueCallBacks).cast::<c_void>());
            let empty = CFDictionaryCreate(std::ptr::null(), std::ptr::null(), std::ptr::null(), 0, calls.0, calls.1);
            let (keys, values) = ([kCVPixelBufferIOSurfacePropertiesKey], [empty]);
            let attributes = CFDictionaryCreate(std::ptr::null(), keys.as_ptr(), values.as_ptr(), 1, calls.0, calls.1);
            let mut pixels = std::ptr::null_mut();
            let status = CVPixelBufferCreate(std::ptr::null(), wide, tall, format, attributes, &mut pixels);
            CFRelease(attributes);
            CFRelease(empty);
            assert!(status == 0 && !pixels.is_null(), "test: CVPixelBufferCreate status {status}");
            pixels
        }
    }

    /// Write `value` of its place into every byte of both planes through a writing lock.
    fn fill(pixels: *mut c_void, value: fn(At) -> u8) {
        unsafe {
            assert_eq!(CVPixelBufferLockBaseAddress(pixels, 0), 0);
            for plane in 0..2 {
                let (base, stride) = (CVPixelBufferGetBaseAddressOfPlane(pixels, plane).cast::<u8>(), CVPixelBufferGetBytesPerRowOfPlane(pixels, plane));
                let row_bytes = CVPixelBufferGetWidthOfPlane(pixels, plane) * (plane + 1);
                for row in 0..CVPixelBufferGetHeightOfPlane(pixels, plane) {
                    for column in 0..row_bytes {
                        *base.add(row * stride + column) = value(At { plane, row, column });
                    }
                }
            }
            CVPixelBufferUnlockBaseAddress(pixels, 0);
        }
    }

    // what this catches: planes lent at the wrong address, stride or length, or with the wrong range or matrix:
    // every sample written through CoreVideo's own lock must be read back at (row * stride + column), the
    // slices must end at the last row's samples, and the facts must be the buffer's own.
    #[test]
    fn a_surface_backed_frames_planes_are_read_where_they_lie() {
        let value: fn(At) -> u8 = |At { plane, row, column }| (plane * 101 + row * 7 + column * 3) as u8;
        for (format, range) in [(NV12_LIMITED, Range::Limited), (NV12_FULL, Range::Full)] {
            let pixels = surface(Asked { wide: 322, tall: 182, format });
            fill(pixels, value);
            unsafe { CVBufferSetAttachment(pixels, kCVImageBufferYCbCrMatrixKey, kCVImageBufferYCbCrMatrix_ITU_R_709_2, 1) };
            let seen = unsafe {
                planes_of(pixels, |planes| {
                    assert_eq!(planes.size, (322, 182));
                    assert_eq!(planes.yuv, Yuv { matrix: Matrix::Bt709, range, siting: Siting::Left, stated: Stated::Reported });
                    assert!(planes.y_stride >= 322 && planes.cbcr_stride >= 322);
                    assert_eq!(planes.y.len(), 181 * planes.y_stride + 322);
                    assert_eq!(planes.cbcr.len(), 90 * planes.cbcr_stride + 322);
                    for (row, column) in [(0, 0), (0, 321), (91, 160), (181, 0), (181, 321)] {
                        assert_eq!(planes.y[row * planes.y_stride + column], value(At { plane: 0, row, column }), "luma {row},{column}");
                    }
                    for (row, column) in [(0, 0), (0, 321), (45, 160), (90, 321)] {
                        assert_eq!(planes.cbcr[row * planes.cbcr_stride + column], value(At { plane: 1, row, column }), "chroma {row},{column}");
                    }
                    planes.y.len()
                })
            };
            assert_eq!(seen.ok(), Some(181 * unsafe { CVPixelBufferGetBytesPerRowOfPlane(pixels, 0) } + 322));
            unsafe { CFRelease(pixels) };
        }
    }

    // what this catches: a buffer with no matrix attachment reported as if the decoder had stated one, and a
    // format this module cannot read, or no buffer at all, lent as planes instead of refused by name.
    #[test]
    fn an_unstated_matrix_is_marked_and_other_buffers_are_refused() {
        let pixels = surface(Asked { wide: 64, tall: 48, format: NV12_LIMITED });
        let yuv = unsafe { planes_of(pixels, |planes| planes.yuv) };
        assert_eq!(yuv.ok().map(|yuv| (yuv.matrix, yuv.stated)), Some((Matrix::Bt601, Stated::CodecDefault)));
        unsafe { CFRelease(pixels) };
        let bgra = surface(Asked { wide: 64, tall: 48, format: u32::from_be_bytes(*b"BGRA") });
        assert_eq!(unsafe { planes_of(bgra, |_| ()) }.err(), Some(PlanesRefused::Format(u32::from_be_bytes(*b"BGRA"))));
        unsafe { CFRelease(bgra) };
        assert_eq!(unsafe { planes_of(std::ptr::null_mut(), |_| ()) }.err(), Some(PlanesRefused::NotNative));
    }
}
