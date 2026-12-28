//! Selection retains only descriptors. Acquire a native range at dispatch.
use super::{noticing::CameraSignal, openings::ChannelGrant, perception_registry, ChosenView};
use continuum_engine::{
    ai::inference_error::InferenceError,
    inference::llamacpp_adapter::frames::{native_input, Acquired, FrameSource, FrameView},
};
use uuid::Uuid;

use continuum_engine::inference::llamacpp_adapter::frames::delivery::Consumption;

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
    fn acquire(&self, viewer: Uuid, room: Uuid) -> Result<Acquired, InferenceError> {
        let choice = &self.choice;
        let (lease, permit) = perception_registry()
            .acquire_at(viewer, room, &choice.observation, choice.moment)
            .map_err(|error| InferenceError::Protocol(error.to_string()))?;
        let permit = self.opening.restrict_view(self.grant, permit);
        if !permit.current() {
            return Err(InferenceError::Protocol(
                "camera withdrawn before projection".into(),
            ));
        }
        let view = FrameView {
            surface: lease.frame().desc,
            region: choice.crop,
            size: choice.size.resolve(lease.frame().desc.upright_size()),
        };
        let (source, frame) = lease
            .for_fit(view.region)
            .map_err(|e| InferenceError::Protocol(e.to_string()))?;
        Ok(Acquired {
            view,
            input: native_input(view, frame, source),
            permit: permit.tracked(self.receipt.clone()),
        })
    }
}
