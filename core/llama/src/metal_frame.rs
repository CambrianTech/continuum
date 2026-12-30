//! A mapped camera slot fitted straight into the projector's graph input on Apple silicon. The slot, the plan's
//! tables, the working rows and the input are one memory, so nothing is copied, staged or registered here: the
//! pass crate's Metal adapter views each where it lies, and the fit is one command buffer on the engine's own
//! queue, which the engine orders its graph behind (`ggml_backend_metal_write_frame`). The CUDA twin is
//! `cuda_frame`; what differs between them is only this file.
use crate::{sys, FrameDevice, FramePermit, FrameWriter, Lent, Prepare};
use continuum_frame::FrameView;
use continuum_blocks::{Region, Regions};
use continuum_pass::{
    fit::{Fit, FitRefused, Fits, Plan, Rows, Target},
    metal::{Committed, EngineInput},
    Addressed, Hold, Metal, Refused,
};
use std::{
    ffi::c_void,
    panic::{catch_unwind, AssertUnwindSafe},
    ptr::NonNull,
    sync::Arc,
};

/// The system's Metal device and the fit's kernels, compiled for it once and shared by every frame.
struct Gpu {
    device: Metal,
    fit: Fit<Metal>,
}

pub struct Adapter {
    gpu: Arc<Gpu>,
    regions: Arc<dyn Regions>,
}

impl Adapter {
    /// `regions` is the unified tier's: a frame's working rows are claimed there. Refused where the device has
    /// memory of its own (an Intel Mac's discrete GPU), or where a kernel of the fit does not compile.
    pub fn new(regions: Arc<dyn Regions>) -> Result<Self, Refused> {
        let device = Metal::system()?;
        Ok(Self { gpu: Arc::new(Gpu { fit: device.fit()?, device }), regions })
    }
}

/// One frame's intermediate rows: a region of the unified tier, claimed once by its region and viewed by the
/// device where it lies. Kept warm by the layout between frames.
pub struct Workspace(Addressed<Region>);

impl FrameDevice for Adapter {
    type Workspace = Workspace;

    fn workspace(&self, plan: &Plan) -> Result<Workspace, Refused> {
        match self.regions.working(plan.working_bytes()) {
            Ok(rows) => Ok(Workspace(Addressed::new(rows))),
            Err(refused) => Err(refused.into()),
        }
    }

    fn prepare<H: Hold>(&self, fit: Prepare<H, Workspace>) -> Result<Box<dyn FrameWriter>, Refused> {
        let Prepare { descriptor, frame, source, plan, target, workspace } = fit;
        if !plan.is_for(&frame, &target) {
            return Err(Refused::Malformed { kernel: "camera fit" });
        }
        let work = Work { source, plan, workspace, gpu: Arc::clone(&self.gpu), committed: None };
        Ok(Box::new(MetalFrame { descriptor, target, stage: Stage::Prepared(work) }))
    }
}

/// Everything one frame's fit touches, kept from preparation until the engine says its graph has landed.
struct Work<H> {
    source: H,
    plan: Arc<Plan>,
    workspace: Lent<Workspace>,
    gpu: Arc<Gpu>,
    /// The command buffer the engine was handed: ours until the frame lands, so the pointer it took its own
    /// reference from was live when it did.
    committed: Option<Committed>,
}

impl<H: Hold> Work<H> {
    /// Offer the engine this frame's writer. True when it took a committed buffer and ordered its work behind it.
    ///
    /// # Safety
    /// `into` is the target a permit lent for this call, and this is not moved or dropped until the engine has
    /// reported the frame landed.
    unsafe fn write(&mut self, into: &sys::mtmd_frame_target) -> bool {
        unsafe extern "C" fn encode<H: Hold>(lent: *const sys::ggml_metal_frame_target, user: *mut c_void) -> *mut c_void {
            // SAFETY: the engine passes back the `user` given just below, and a target that is live for this call
            let (Some(lent), Some(work)) = (unsafe { lent.as_ref() }, unsafe { user.cast::<Work<H>>().as_mut() }) else {
                return std::ptr::null_mut();
            };
            match catch_unwind(AssertUnwindSafe(|| work.encode(lent))) {
                Ok(Ok(committed)) => committed,
                Ok(Err(refused)) => {
                    tracing::warn!(%refused, "a camera frame was not fitted into the projector input");
                    std::ptr::null_mut()
                }
                Err(_) => std::ptr::null_mut(),
            }
        }
        // SAFETY: the backend calls `encode` before it returns, with this work and its own live target
        unsafe { sys::ggml_backend_metal_write_frame(into.backend, into.input, Some(encode::<H>), std::ptr::from_mut(self).cast()) }
    }

    /// The fit, encoded on the engine's queue into the input it lent, committed, and kept.
    fn encode(&mut self, lent: &sys::ggml_metal_frame_target) -> Result<*mut c_void, FitRefused> {
        let Self { source, plan, workspace, gpu, committed } = self;
        let malformed = FitRefused::Pass(Refused::Malformed { kernel: "camera fit" });
        let (Some(buffer), Some(queue), Ok(offset)) = (NonNull::new(lent.buffer), NonNull::new(lent.queue), u64::try_from(lent.offset)) else {
            return Err(malformed);
        };
        // SAFETY: the engine lends both objects, live, for the call this runs in
        let input = unsafe { EngineInput::borrowed(buffer, offset, queue) };
        let rows = Rows::new(plan, &mut workspace.0)?;
        // SAFETY: the engine writes and reads its input only in the graph it orders behind this buffer; the frame,
        // the plan and the rows are this work's, kept where they are until the engine reports the frame landed
        let begun = unsafe { gpu.fit.begin_into(&gpu.device, source, rows, gpu.device.lends(&input, plan.fitted_bytes())?) }?;
        Ok(committed.insert(begun.commit()).handle())
    }
}

/// Where one frame is: a writer is queued once, and holds what it touched until it has landed.
enum Stage<H> {
    Prepared(Work<H>),
    Queued(Work<H>),
    Landed,
}

struct MetalFrame<H: Hold> {
    descriptor: FrameView,
    target: Target,
    stage: Stage<H>,
}

// SAFETY: the target is checked against the plan's before any device work; the fit is one command buffer on the
// engine's queue, which the engine's own fence waits, so every write is ordered before the encoder reads; and the
// frame, plan, rows and command buffer are held through `landed`, whether or not the engine took the buffer.
unsafe impl<H: Hold> FrameWriter for MetalFrame<H> {
    fn descriptor(&self) -> FrameView {
        self.descriptor
    }

    fn queue(&mut self, mut permit: FramePermit) -> bool {
        match std::mem::replace(&mut self.stage, Stage::Landed) {
            Stage::Prepared(mut work) => {
                let fits = self.target;
                // SAFETY: `work` stays in this writer, unmoved by the engine's side, until `landed`
                let queued = unsafe { permit.submit(|input, target| target == fits && work.write(input)) };
                self.stage = Stage::Queued(work);
                queued
            }
            held => {
                self.stage = held;
                false
            }
        }
    }

    fn landed(&mut self, _: bool) {
        self.stage = Stage::Landed;
    }
}
