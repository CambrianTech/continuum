//! Borrow immutable textures on the projector stream. Only the CUDA adapter
//! translates the shared surface description into a native view.
use crate::{sys, FrameWriter};
pub use continuum_frame as frame;
use frame::{Pixels, Rotation, Siting, SurfaceDesc};
use std::{ffi::c_void, ptr::NonNull};

/// One submission owns the working region. Textures and immutable axis tables
/// can be shared across any number of concurrent submissions.
///
/// # Safety
/// The lease keeps its descriptor, producer event and texture handles
/// stable through every use, including pending device reads. Planes must
/// match the descriptor and use normalized u8 reads, normalized coordinates,
/// linear filtering and clamp addressing. The fit must describe the same
/// crop as the view. Its Q22 coefficient tables must be valid for every
/// span and its working region disjoint and exclusively writable through
/// completion. All pointers belong to the surface device. The readiness
/// event covers every pending write to these resources.
pub unsafe trait TextureLease: Send {
    fn descriptor(&self) -> crate::FrameView;
    fn fit(&mut self) -> sys::ggml_cuda_frame_fit;
    fn planes(&self) -> [u64; 3];
    fn ready_event(&self) -> Option<NonNull<c_void>>;
}

#[derive(Debug, PartialEq, thiserror::Error)]
pub enum FrameError {
    #[error("device ordinal exceeds CUDA range")]
    Device,
    #[error("texture handles disagree with the surface layout")]
    Planes,
}

fn validate(surface: SurfaceDesc, planes: [u64; 3]) -> Result<i32, FrameError> {
    let device = i32::try_from(surface.device.0).map_err(|_| FrameError::Device)?;
    if planes
        .iter()
        .enumerate()
        .any(|(i, h)| (*h != 0) != (i < surface.pixels.planes()))
    {
        return Err(FrameError::Planes);
    }
    Ok(device)
}

/// A crop and requested resolution are per view. All views may borrow
/// the same texture allocation through independent leases.
pub struct CudaFrame<L: TextureLease> {
    lease: L,
    device: i32,
}

impl<L: TextureLease> CudaFrame<L> {
    pub fn new(lease: L) -> Result<Self, FrameError> {
        let device = validate(lease.descriptor().surface, lease.planes())?;
        Ok(Self { lease, device })
    }

    fn view(&self) -> sys::ggml_cuda_frame_view {
        fit_view(
            self.lease.descriptor().surface,
            self.device,
            self.lease.planes(),
            self.lease.ready_event(),
        )
    }
}

fn fit_view(
    surface: SurfaceDesc,
    device: i32,
    planes: [u64; 3],
    ready: Option<NonNull<c_void>>,
) -> sys::ggml_cuda_frame_view {
    let pixels = surface.pixels;
    sys::ggml_cuda_frame_view {
        layout: match pixels {
            Pixels::Rgba8 => sys::ggml_cuda_frame_layout_GGML_CUDA_FRAME_RGBA,
            Pixels::Bgra8 => sys::ggml_cuda_frame_layout_GGML_CUDA_FRAME_BGRA,
            Pixels::Nv12(_) => sys::ggml_cuda_frame_layout_GGML_CUDA_FRAME_NV12,
            Pixels::I420(_) => sys::ggml_cuda_frame_layout_GGML_CUDA_FRAME_I420,
        },
        device,
        planes,
        quarter_turns: match surface.rotation {
            Rotation::R0 => 0,
            Rotation::R90 => 1,
            Rotation::R180 => 2,
            Rotation::R270 => 3,
        },
        chroma_siting: match pixels.yuv().map(|y| y.siting) {
            None | Some(Siting::Center) => 0,
            Some(Siting::Left) => 1,
            Some(Siting::TopLeft) => 2,
        },
        width: surface.size.0.get(),
        height: surface.size.1.get(),
        yuv: pixels.yuv().map(|y| y.to_rgb()).unwrap_or_default(),
        ready_event: ready.map_or(std::ptr::null_mut(), NonNull::as_ptr),
    }
}
// SAFETY: the lease owns the texture lifetime. The native call verifies
// device and layout and queues the producer wait before the kernel.
unsafe impl<L: TextureLease> FrameWriter for CudaFrame<L> {
    fn descriptor(&self) -> crate::FrameView {
        self.lease.descriptor()
    }

    unsafe fn write(
        &mut self,
        backend: NonNull<sys::ggml_backend>,
        target: NonNull<sys::ggml_tensor>,
        mean: [f32; 3],
        stddev: [f32; 3],
    ) -> bool {
        let fit = self.lease.fit();
        // Read readiness after the lease supplies its working region.
        let view = self.view();
        unsafe {
            sys::ggml_backend_cuda_resample_frame(
                backend.as_ptr(),
                target.as_ptr(),
                &view,
                &fit,
                mean.as_ptr(),
                stddev.as_ptr(),
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use frame::{
        CaptureSeq, CaptureTime, Device, FrameId, Generation, Matrix, Range, SourceId, Stated, Yuv,
    };
    use std::num::NonZeroU32;
    fn surface(pixels: Pixels) -> SurfaceDesc {
        SurfaceDesc {
            id: FrameId {
                source: SourceId(2),
                generation: Generation(8),
                seq: CaptureSeq(11),
            },
            captured_at: CaptureTime(17),
            size: (NonZeroU32::new(32).expect("valid CUDA descriptor fixture"), NonZeroU32::new(24).expect("valid CUDA descriptor fixture")),
            rotation: Rotation::R0,
            device: Device(3),
            pixels,
        }
    }
    const YUV: Yuv = Yuv {
        matrix: Matrix::Bt709,
        range: Range::Limited,
        siting: Siting::Center,
        stated: Stated::Reported,
    };
    #[test]
    fn descriptor_drives_layout_colour_and_extent() {
        for (pixels, planes, layout) in [
            (
                Pixels::Rgba8,
                [9, 0, 0],
                sys::ggml_cuda_frame_layout_GGML_CUDA_FRAME_RGBA,
            ),
            (
                Pixels::Bgra8,
                [9, 0, 0],
                sys::ggml_cuda_frame_layout_GGML_CUDA_FRAME_BGRA,
            ),
            (
                Pixels::Nv12(YUV),
                [9, 8, 0],
                sys::ggml_cuda_frame_layout_GGML_CUDA_FRAME_NV12,
            ),
            (
                Pixels::I420(YUV),
                [9, 8, 7],
                sys::ggml_cuda_frame_layout_GGML_CUDA_FRAME_I420,
            ),
        ] {
            let device = validate(surface(pixels), planes).expect("valid CUDA descriptor fixture");
            let v = fit_view(surface(pixels), device, planes, None);
            assert_eq!((v.layout, v.device, v.planes), (layout, 3, planes));
            assert_eq!((v.width, v.height), (32, 24));
            if pixels.yuv().is_some() {
                assert_eq!(v.yuv, YUV.to_rgb())
            }
        }
    }
    #[test]
    fn unsupported_views_fail_before_native_access() {
        let mut s = surface(Pixels::Nv12(YUV));
        assert_eq!(validate(s, [3, 0, 0]), Err(FrameError::Planes));
        assert_eq!(validate(s, [3, 4, 5]), Err(FrameError::Planes));
        s.rotation = Rotation::R90;
        assert_eq!(fit_view(s, 3, [3, 4, 0], None).quarter_turns, 1);
        s = surface(Pixels::Nv12(Yuv {
            siting: Siting::Left,
            ..YUV
        }));
        assert_eq!(fit_view(s, 3, [3, 4, 0], None).chroma_siting, 1);
        s = surface(Pixels::Bgra8);
        s.device = Device(u32::MAX);
        assert_eq!(validate(s, [1, 0, 0]), Err(FrameError::Device));
    }
}
