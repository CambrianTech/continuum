//! How a camera frame reaches this projector. Every projector has a way: read where it lies by a device that can
//! (unified Metal, CUDA), or fitted in host memory and uploaded by the engine (`host_frame`). Where the projector runs
//! decides it, once; nothing here answers whether it can see.
use crate::{host_frame, FrameFits, FrameHold, FrameWriter, HeldFrame, MediaError, MtmdContext};
use continuum_blocks::{Regions, TierKind};
use std::sync::Arc;

#[cfg(llama_cuda)]
use crate::cuda_frame as device;
#[cfg(llama_metal)]
use crate::metal_frame as device;

/// The node's regions of a tier, as the core reaches them.
pub trait Tiers: Fn(TierKind) -> Result<Arc<dyn Regions>, MediaError> {}
impl<F: Fn(TierKind) -> Result<Arc<dyn Regions>, MediaError>> Tiers for F {}

pub(crate) enum FrameRoute {
    /// The device reads the camera's memory where it lies.
    #[cfg(any(llama_cuda, llama_metal))]
    InPlace(FrameFits<device::Adapter>),
    /// Fitted in host memory, then one upload.
    Uploaded(FrameFits<host_frame::Adapter>),
}

fn failed(why: impl std::fmt::Display) -> MediaError {
    MediaError::FramePreparation(why.to_string())
}

impl FrameRoute {
    fn uploaded(host: Arc<dyn Regions>) -> Result<Self, MediaError> {
        let adapter = host_frame::Adapter::new(Arc::clone(&host)).map_err(failed)?;
        Ok(Self::Uploaded(FrameFits::new(adapter, host)))
    }

    #[cfg(llama_cuda)]
    pub(crate) fn of(projector: &MtmdContext, tiers: impl Tiers) -> Result<Self, MediaError> {
        let Some(ordinal) = projector.cuda_ordinal() else { return Self::uploaded(tiers(TierKind::Ram)?) };
        let adapter = device::Adapter::new(ordinal, tiers(TierKind::Vram)?).map_err(failed)?;
        Ok(Self::InPlace(FrameFits::new(adapter, tiers(TierKind::Ram)?)))
    }

    #[cfg(llama_metal)]
    pub(crate) fn of(projector: &MtmdContext, tiers: impl Tiers) -> Result<Self, MediaError> {
        // the device says whether it shares the host's memory; only then is there a unified tier to claim
        match continuum_pass::Metal::system() {
            Err(continuum_pass::Refused::NotUnified | continuum_pass::Refused::NoDevice) => Self::uploaded(tiers(TierKind::Ram)?),
            Err(why) => Err(failed(why)),
            Ok(_) if !projector.on_metal() => Self::uploaded(tiers(TierKind::Unified)?),
            Ok(_) => {
                let unified = tiers(TierKind::Unified)?;
                let adapter = device::Adapter::new(Arc::clone(&unified)).map_err(failed)?;
                Ok(Self::InPlace(FrameFits::new(adapter, unified)))
            }
        }
    }

    #[cfg(not(any(llama_cuda, llama_metal)))]
    pub(crate) fn of(_: &MtmdContext, tiers: impl Tiers) -> Result<Self, MediaError> {
        Self::uploaded(tiers(TierKind::Ram)?)
    }

    pub(crate) fn writer<H: FrameHold>(&self, held: HeldFrame<H>) -> Result<Box<dyn FrameWriter>, MediaError> {
        let HeldFrame { view, frame, source, target } = held;
        match self {
            #[cfg(any(llama_cuda, llama_metal))]
            Self::InPlace(fits) => fits.prepare(view, frame, source, target),
            Self::Uploaded(fits) => fits.prepare(view, frame, source, target),
        }
    }
}
