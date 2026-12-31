//! A mapped camera slot read directly into the projector graph. The caller
//! provides a shared fit plan and a unique charged workspace. The encoder
//! callback only validates the target and enqueues the prepared kernels.
mod memory;
use crate::{sys, FrameDevice, FramePermit, FrameWriter, Lent, Prepare};
use continuum_frame::FrameView;
use continuum_blocks::HeldForm;
use continuum_pass::{
    fit::{native::Passes, Plan, Target},
    Hold, Refused,
};
pub use memory::Adapter;
use std::sync::Arc;

pub struct Workspace(HeldForm<memory::Buffer>);

struct Prepared<H> {
    _source: H,
    _plan: Arc<Plan>,
    workspace: Lent<Workspace>,
    passes: Passes,
    device: i32,
    source: *const u8,
    tables: *const i32,
}

// SAFETY: the pointers alias only immutable held ranges retained by the
// source and plan. The scratch is exclusively owned until graph retirement.
unsafe impl<H: Hold> Send for Prepared<H> {}

struct CudaFrame<H: Hold> {
    descriptor: FrameView,
    target: Target,
    submission: Option<Prepared<H>>,
    queued: bool,
}

impl FrameDevice for Adapter {
    type Workspace = Workspace;

    fn workspace(&self, plan: &Plan) -> Result<Workspace, Refused> {
        self.allocate(plan.working_bytes()).map(Workspace)
    }

    fn prepare<H: Hold>(
        &self,
        fit: Prepare<H, Workspace>,
    ) -> Result<Box<dyn FrameWriter>, Refused> {
        let Prepare {
            descriptor,
            frame,
            source,
            plan,
            target,
            workspace,
        } = fit;
        let device = self;
        if !plan.is_for(&frame, &target) || !workspace.0.allocation().belongs_to(device) {
            return Err(Refused::Malformed {
                kernel: "camera fit",
            });
        }
        let view = source.view();
        let passes = plan
            .passes(continuum_pass::fit::native::Ranges {
                source: view.len(),
                working: workspace.0.claim().bytes(),
                destination: plan.fitted_bytes(),
            })
            .map_err(|_| Refused::Malformed {
                kernel: "camera fit ranges",
            })?;
        let address = view
            .registration(device)?
            .ok_or(Refused::NoDevice)?
            .address(view.offset())?;
        let tables = plan.on(device)?.allocation().address().cast();
        Ok(Box::new(CudaFrame {
            descriptor,
            target,
            queued: false,
            submission: Some(Prepared {
                _source: source,
                _plan: plan,
                workspace,
                passes,
                device: device.ordinal(),
                source: address,
                tables,
            }),
        }))
    }
}

// SAFETY: all ranges were checked before dispatch. The backend writes on
// the projector stream and drains partial submissions on launch failure.
unsafe impl<H: Hold> FrameWriter for CudaFrame<H> {
    fn descriptor(&self) -> FrameView {
        self.descriptor
    }
    fn queue(&mut self, mut permit: FramePermit) -> bool {
        if std::mem::replace(&mut self.queued, true) {
            return false;
        }
        let Some(work) = self.submission.as_ref() else {
            return false;
        };
        let job = sys::ggml_cuda_frame_job {
            device: work.device,
            frame: work.source,
            tables: work.tables,
            scratch: work.workspace.0.allocation().address().cast(),
            scratch_bytes: work.workspace.0.claim().bytes(),
            ready: std::ptr::null_mut(),
            passes: std::ptr::from_ref(&work.passes).cast(),
            passes_bytes: std::mem::size_of::<Passes>(),
        };
        unsafe {
            permit.submit(|input, target| {
                target == self.target
                    && sys::ggml_backend_cuda_fit_frame(input.backend, input.input, &job)
            })
        }
    }
    fn landed(&mut self, _: bool) {
        drop(self.submission.take());
    }
}
