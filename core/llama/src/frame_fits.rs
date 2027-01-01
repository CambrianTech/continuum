//! The projector owns reusable preparation, never a camera lease. Layout
//! changes replace the warm plan without revoking any in-flight submission.
use crate::{FrameWriter, MediaError};
use continuum_frame::FrameView;
use continuum_blocks::Regions;
use continuum_pass::{
    fit::{Framed, Plan, Target},
    Hold, Refused,
};
use parking_lot::Mutex;
use std::{
    ops::{Deref, DerefMut},
    sync::Arc,
};

pub trait FrameDevice: Send + Sync + 'static {
    type Workspace: Send + 'static;
    fn workspace(&self, plan: &Plan) -> Result<Self::Workspace, Refused>;
    fn prepare<H: Hold>(
        &self,
        fit: Prepare<H, Self::Workspace>,
    ) -> Result<Box<dyn FrameWriter>, Refused>;
}

pub struct Prepare<H, W> {
    pub descriptor: FrameView,
    pub frame: Framed,
    pub source: H,
    pub plan: Arc<Plan>,
    pub target: Target,
    pub workspace: Lent<W>,
}

struct Layout<W> {
    plan: Arc<Plan>,
    spare: Mutex<Option<W>>,
}

/// Exclusive until device retirement. Withdrawal and preparation failure
/// have exactly the same return path as a successful landing.
pub struct Lent<W> {
    layout: Arc<Layout<W>>,
    work: Option<W>,
}

impl<W> Deref for Lent<W> {
    type Target = W;
    fn deref(&self) -> &W {
        self.work.as_ref().expect("present until drop")
    }
}
impl<W> DerefMut for Lent<W> {
    fn deref_mut(&mut self) -> &mut W {
        self.work.as_mut().expect("present until drop")
    }
}
impl<W> Drop for Lent<W> {
    fn drop(&mut self) {
        // Never wait on a preparation worker from a completion callback.
        if let Some(mut slot) = self.layout.spare.try_lock() {
            if slot.is_none() {
                *slot = self.work.take();
            }
        }
    }
}

pub struct FrameFits<D: FrameDevice> {
    device: D,
    tables: Arc<dyn Regions>,
    warm: Mutex<Option<Arc<Layout<D::Workspace>>>>,
}

impl<D: FrameDevice> FrameFits<D> {
    pub fn new(device: D, tables: Arc<dyn Regions>) -> Self {
        Self {
            device,
            tables,
            warm: Mutex::new(None),
        }
    }

    /// Give up all idle claims. Outstanding readers retire their own layout.
    pub fn trim(&self) {
        let old = self.warm.lock().take();
        drop(old);
    }

    pub fn prepare<H: Hold>(
        &self,
        descriptor: FrameView,
        frame: Framed,
        source: H,
        target: Target,
    ) -> Result<Box<dyn FrameWriter>, MediaError> {
        let layout = self.layout(frame, target)?;
        let idle = layout.spare.lock().take();
        let work = match idle {
            Some(work) => work,
            None => self.device.workspace(&layout.plan).map_err(refusal)?,
        };
        self.device
            .prepare(Prepare {
                descriptor,
                frame,
                source,
                plan: layout.plan.clone(),
                target,
                workspace: Lent {
                    layout,
                    work: Some(work),
                },
            })
            .map_err(refusal)
    }
    fn layout(
        &self,
        frame: Framed,
        target: Target,
    ) -> Result<Arc<Layout<D::Workspace>>, MediaError> {
        let matches = |layout: &&Arc<Layout<D::Workspace>>| layout.plan.is_for(&frame, &target);
        if let Some(found) = self.warm.lock().as_ref().filter(matches) {
            return Ok(found.clone());
        }
        // No region requests, GPU work, or destruction inside the metadata lock.
        let plan = Plan::new(self.tables.as_ref(), frame, target).map_err(refusal)?;
        let fresh = Arc::new(Layout {
            plan: Arc::new(plan),
            spare: Mutex::new(None),
        });
        let mut slot = self.warm.lock();
        if let Some(found) = slot.as_ref().filter(matches) {
            return Ok(found.clone());
        }
        let old = slot.replace(Arc::clone(&fresh));
        drop(slot);
        drop(old);
        Ok(fresh)
    }
}

fn refusal(error: impl std::fmt::Display) -> MediaError {
    MediaError::FramePreparation(error.to_string())
}
