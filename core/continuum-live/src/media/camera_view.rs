//! Selection retains only descriptors. Acquire a native range at dispatch.
use super::{noticing::CameraSignal, openings::ChannelGrant, perception_registry, ChosenView};
use continuum_frame::FrameView;
use continuum_frame_block::{Acquired, FrameSource, Unacquired};
use uuid::Uuid;

use continuum_frame_block::delivery::Consumption;

struct CameraView {
    receipt: Consumption,
    choice: ChosenView,
    opening: CameraSignal,
    grant: ChannelGrant,
}

impl ChosenView {
    pub(super) fn into_view(
        self,
        opening: CameraSignal,
        grant: ChannelGrant,
        receipt: Consumption,
    ) -> Box<dyn FrameSource> {
        Box::new(CameraView {
            receipt,
            choice: self,
            opening,
            grant,
        })
    }
}

impl FrameSource for CameraView {
    fn acquire(&self, viewer: Uuid, room: Uuid) -> Result<Acquired, Unacquired> {
        use super::perception_registry::Refused;
        let choice = &self.choice;
        let (lease, permit) = perception_registry()
            .acquire_at(viewer, room, &choice.observation, choice.moment)
            .map_err(|refused| match refused {
                Refused::NotHeld => Unacquired::Retired,
                Refused::NoSuchViewer | Refused::WrongRoom | Refused::NoAudience | Refused::NotInAudience => Unacquired::Audience,
            })?;
        let permit = self.opening.restrict_view(self.grant, permit);
        if !permit.current() {
            return Err(Unacquired::Withdrawn);
        }
        let view = FrameView {
            surface: lease.frame().desc,
            region: choice.crop,
            size: choice.size.resolve(lease.frame().desc.upright_size()),
        };
        // The producer hands over the held range and says nothing of a projector. Boxed once, here.
        let (hold, framed) = lease.for_fit(view.region).map_err(|_| Unacquired::Unfit)?;
        Ok(Acquired { view, framed, hold: Box::new(hold), permit: permit.tracked(self.receipt.clone()) })
    }
}
