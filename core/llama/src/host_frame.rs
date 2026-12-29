//! A camera slot fitted in host memory and handed to the projector by the engine's own upload
//! (`mtmd_frame_upload`): the way in for every projector whose device does not read the camera's memory where it
//! lies: a card with memory of its own, the CPU, a build with no frame kernels. The fit is the reference every device
//! adapter is checked against, so the picture is the same to the bit; what differs is one transfer.
//!
//! The fit runs here, on the preparation worker, before the turn reaches the engine: the camera's slot is free again
//! once it is fitted, and the engine's thread only queues the upload.
use crate::{sys, FrameDevice, FramePermit, FrameWriter, Lent, Prepare};
use continuum_blocks::{Region, Regions};
use continuum_frame::FrameView;
use continuum_pass::{
    fit::{Fit, Fits, Plan, Rows, Target},
    Addressed, Cpu, Hold, Refused,
};
use std::sync::Arc;

pub struct Adapter {
    fit: Fit<Cpu>,
    regions: Arc<dyn Regions>,
}

impl Adapter {
    /// `regions` is the node's host memory: a frame's working rows and its fitted floats are claimed there.
    pub fn new(regions: Arc<dyn Regions>) -> Result<Self, Refused> {
        Ok(Self { fit: Cpu.fit()?, regions })
    }
}

/// One frame's intermediate rows, and its fitted floats: kept warm by the layout between frames.
pub struct Workspace {
    working: Addressed<Region>,
    fitted: Region,
}

impl FrameDevice for Adapter {
    type Workspace = Workspace;

    fn workspace(&self, plan: &Plan) -> Result<Workspace, Refused> {
        let region = |bytes| self.regions.working(bytes).map_err(|_| Refused::Failed);
        Ok(Workspace { working: Addressed::new(region(plan.working_bytes())?), fitted: region(plan.fitted_bytes())? })
    }

    fn prepare<H: Hold>(&self, asked: Prepare<H, Workspace>) -> Result<Box<dyn FrameWriter>, Refused> {
        let Prepare { descriptor, frame, source, plan, target, mut workspace } = asked;
        let malformed = Refused::Malformed { kernel: "camera fit" };
        if !plan.matches(frame, target) {
            return Err(malformed);
        }
        let Workspace { working, fitted } = &mut *workspace;
        let bytes = plan.fitted_bytes();
        let (Ok(rows), Some(into)) = (Rows::new(&plan, working), fitted.as_mut_slice().get_mut(..bytes)) else {
            return Err(malformed);
        };
        // SAFETY: the CPU's work has ended when this returns, and every range it touches is borrowed until then
        let begun = unsafe { self.fit.begin_into(&Cpu, &source, rows, into) };
        begun.map_err(|_| malformed)??;
        Ok(Box::new(HostFrame { descriptor, target, bytes, stage: Stage::Fitted(workspace) }))
    }
}

/// A writer is queued once, and holds what the upload reads until the engine reports it landed.
enum Stage {
    Fitted(Lent<Workspace>),
    Queued(Lent<Workspace>),
    Landed,
}

struct HostFrame {
    descriptor: FrameView,
    target: Target,
    bytes: usize,
    stage: Stage,
}

// SAFETY: the target is checked against the plan's before the upload; the upload is the backend's own, ordered ahead of
// the graph that reads the input, covers it whole, and reads floats held here, unwritten, through `landed`.
unsafe impl FrameWriter for HostFrame {
    fn descriptor(&self) -> FrameView {
        self.descriptor
    }

    fn queue(&mut self, mut permit: FramePermit) -> bool {
        match std::mem::replace(&mut self.stage, Stage::Landed) {
            Stage::Fitted(work) => {
                let (fits, bytes) = (self.target, self.bytes);
                let floats = work.fitted.as_slice().as_ptr();
                // SAFETY: `floats` holds `bytes` fitted bytes, kept by `work` in this writer until `landed`
                let queued = unsafe {
                    permit.submit(|input, target| target == fits && sys::mtmd_frame_upload(input, floats.cast(), bytes))
                };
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
