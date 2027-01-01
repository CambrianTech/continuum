//! Ownership crosses the pass queue. Addressability never crosses a submission.
use super::{sys, FrameWriter};
use std::{
    ffi::c_void,
    panic::{catch_unwind, AssertUnwindSafe},
    ptr::NonNull,
};

use continuum_pass::{
    fit::{Channels, Norm, Target},
    resample::Filter,
};
use std::num::NonZeroU32;

fn projector_fit(shape: [i64; 4], kernel: sys::mtmd_frame_filter, norm: Norm) -> Option<Target> {
    let [width, height, 3, 1] = shape else {
        return None;
    };
    norm.validate().ok()?;
    let filter = match kernel {
        sys::mtmd_frame_filter_MTMD_FRAME_PILLOW_BILINEAR => Filter::Bilinear,
        sys::mtmd_frame_filter_MTMD_FRAME_PILLOW_BICUBIC => Filter::Bicubic,
        _ => return None,
    };
    Some(Target {
        width: NonZeroU32::new(width.try_into().ok()?)?,
        height: NonZeroU32::new(height.try_into().ok()?)?,
        channels: Channels::Planar,
        filter,
        norm,
    })
}
pub(super) fn from_profile(profile: sys::mtmd_frame_profile) -> Result<Target, super::MediaError> {
    projector_fit(
        [i64::from(profile.width), i64::from(profile.height), 3, 1],
        profile.filter,
        Norm { mean: profile.mean, std: profile.stddev },
    ).ok_or(super::MediaError::UnsupportedFrame)
}

// SAFETY: only called during the native encoder callback. The projector
// lends three means and three standard deviations for this submission.
unsafe fn target_for(raw: &sys::mtmd_frame_target) -> Option<Target> {
    if raw.backend.is_null() {
        return None;
    }
    let shape = unsafe { raw.input.as_ref()? }.ne;
    let norm = Norm {
        mean: *unsafe { raw.mean.cast::<[f32; 3]>().as_ref()? },
        std: *unsafe { raw.stddev.cast::<[f32; 3]>().as_ref()? },
    };
    projector_fit(shape, raw.filter, norm)
}
/// The right to submit into this graph input once. No device address is
/// retained here. A late submission or one on a different thread is refused.
pub struct FramePermit(NonNull<sys::mtmd_frame_permit>);

// SAFETY: the ticket has an atomic native reference count. Only the
// encoding thread can enter its target, during the original queue call.
unsafe impl Send for FramePermit {}

impl Drop for FramePermit {
    fn drop(&mut self) {
        unsafe { sys::mtmd_frame_release(self.0.as_ptr()) }
    }
}

impl FramePermit {
    /// Lend the graph input to the adapter for the duration of enqueue only.
    ///
    /// # Safety
    /// Do not retain addresses. On success, order every write before the
    /// encoder reads. Submitted work must be covered by the backend fence
    /// even on failure. Keep any ranges it touches until the writer lands.
    pub unsafe fn submit<F>(&mut self, enqueue: F) -> bool
    where
        F: FnOnce(&sys::mtmd_frame_target, Target) -> bool,
    {
        unsafe extern "C" fn call<F>(
            user: *mut c_void,
            target: *const sys::mtmd_frame_target,
        ) -> bool
        where
            F: FnOnce(&sys::mtmd_frame_target, Target) -> bool,
        {
            let (Some(slot), Some(into)) = (unsafe { user.cast::<Option<F>>().as_mut() }, unsafe {
                target.as_ref()
            }) else {
                return false;
            };
            let Some(write) = slot.take() else {
                return false;
            };
            let Some(plan) = (unsafe { target_for(into) }) else {
                return false;
            };
            catch_unwind(AssertUnwindSafe(|| write(into, plan))).unwrap_or(false)
        }
        let mut slot = Some(enqueue);
        unsafe {
            sys::mtmd_frame_submit(
                self.0.as_ptr(),
                Some(call::<F>),
                std::ptr::from_mut(&mut slot).cast(),
            )
        }
    }
}

pub(super) unsafe extern "C" fn fill(user: *mut c_void, into: *mut sys::mtmd_frame_permit) -> bool {
    let Some(permit) = NonNull::new(into).map(FramePermit) else {
        return false;
    };
    let Some(writer) = (unsafe { user.cast::<Box<dyn FrameWriter>>().as_mut() }) else {
        return false;
    };
    catch_unwind(AssertUnwindSafe(|| writer.queue(permit))).unwrap_or(false)
}

pub(super) unsafe extern "C" fn landed(user: *mut c_void, success: bool) {
    if let Some(writer) = unsafe { user.cast::<Box<dyn FrameWriter>>().as_mut() } {
        if catch_unwind(AssertUnwindSafe(|| writer.landed(success))).is_err() {
            tracing::error!(success, "frame writer panicked while settling the native permit");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_an_exact_projector_fit_reaches_the_backend() {
        let norm = Norm {
            mean: [0.5; 3],
            std: [0.25; 3],
        };
        let shape = [320, 240, 3, 1];
        for (kernel, filter) in [
            (
                sys::mtmd_frame_filter_MTMD_FRAME_PILLOW_BILINEAR,
                Filter::Bilinear,
            ),
            (
                sys::mtmd_frame_filter_MTMD_FRAME_PILLOW_BICUBIC,
                Filter::Bicubic,
            ),
        ] {
            let target = projector_fit(shape, kernel, norm).unwrap();
            assert_eq!((target.width.get(), target.height.get()), (320, 240));
            assert_eq!(
                (target.channels, target.filter, target.norm),
                (Channels::Planar, filter, norm)
            );
        }
        assert!(projector_fit(shape, 0, norm).is_none());
        let kernel = sys::mtmd_frame_filter_MTMD_FRAME_PILLOW_BICUBIC;
        for invalid in [
            [0, 1, 3, 1],
            [2, -1, 3, 1],
            [2, 2, 1, 1],
            [2, 2, 3, 2],
            [i64::MAX, 2, 3, 1],
        ] {
            assert!(projector_fit(invalid, kernel, norm).is_none());
        }
        for x in [0.0, -1.0, f32::NAN, f32::INFINITY] {
            assert!(projector_fit(
                shape,
                kernel,
                Norm {
                    std: [x; 3],
                    ..norm
                }
            )
            .is_none());
        }
    }

    #[test]
    fn missing_target_refuses_before_touching_the_writer() {
        assert!(!unsafe { super::fill(std::ptr::null_mut(), std::ptr::null_mut()) });
    }

    // What this catches: the preparation worker using the requested size
    // or a guessed normalization instead of the actual graph contract.
    #[test]
    fn fitted_profile_matches_the_graph_and_refuses_bad_metadata() -> Result<(), super::super::MediaError> {
        let mut profile = sys::mtmd_frame_profile {
            width: 448,
            height: 336,
            mean: [0.25, 0.5, 0.125],
            stddev: [0.5, 0.125, 1.0],
            filter: sys::mtmd_frame_filter_MTMD_FRAME_PILLOW_BICUBIC,
        };
        let expected = projector_fit([448, 336, 3, 1], profile.filter, Norm { mean: profile.mean, std: profile.stddev });
        assert_eq!(Some(from_profile(profile)?), expected);
        profile.width = -1;
        assert!(from_profile(profile).is_err());
        profile.width = 448;
        profile.stddev[1] = f32::NAN;
        assert!(from_profile(profile).is_err());
        Ok(())
    }
}
