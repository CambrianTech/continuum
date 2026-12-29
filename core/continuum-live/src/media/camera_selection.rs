//! A choice of cameras for one activity. The fitted message index and request
//! identity belong to each attempt. Clones borrow the same immutable selection.
use super::Observation;
use continuum_frame_block::CameraViews;
use continuum_types::ai::inference_error::InferenceError;
use continuum_frame::Region;
use std::num::NonZeroU32;
use uuid::Uuid;

/// Exact evidence and a live glance have different lifetimes. Neither
/// permits another track or a replacement bridge to satisfy this request.
#[derive(Clone, Copy, Debug)]
pub enum CameraMoment {
    Exact,
    Latest,
}

/// The model receives either the acquired upright geometry or the exact
/// output requested by a consumer. A notice can predate a layout change.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ViewSize {
    Preview(continuum_frame::Preview),
    Native,
    Requested(NonZeroU32, NonZeroU32),
}

impl ViewSize {
    pub(super) fn resolve(self, acquired: (NonZeroU32, NonZeroU32)) -> (NonZeroU32, NonZeroU32) {
        match self {
            Self::Preview(preview) => preview.fit(acquired),
            Self::Native => acquired,
            Self::Requested(width, height) => (width, height),
        }
    }
}

pub struct ChosenView {
    pub moment: CameraMoment,
    pub observation: Observation,
    pub crop: Region,
    pub size: ViewSize,
}

#[derive(Clone)]
pub struct CameraSelection {
    camera: CameraViews,
    receipt: Consumption,
}

use continuum_frame_block::delivery::Consumption;

/// The trigger and the resulting look travel together. Other authorized
/// viewpoints may supply context but cannot stand in for the named camera.
pub struct NoticedViews {
    notice: Uuid,
    selection: CameraSelection,
}

impl NoticedViews {
    /// Retain only the id and completion bit when the views move into a burst.
    pub fn consumption(&self) -> (Uuid, Consumption) {
        (self.notice, self.selection.receipt.clone())
    }

    pub fn into_parts(self) -> (Uuid, CameraSelection) {
        (self.notice, self.selection)
    }
}

impl super::noticing::CameraSignal {
    /// Call on delivery or after a camera publishes a newer head. A luma
    /// notification can arrive before the full surface reaches this viewer.
    pub fn observation_for(&self, moment: CameraMoment) -> Option<Observation> {
        let notice = self.current()?;
        super::perception_registry().get(&self.viewer())?.matching_head(&notice.sample, moment)
    }

    /// Follow the live publication that caused this look. Its observation
    /// carries only a descriptor. The projector fits its upright extent.
    pub fn glance(&self, observation: Observation) -> Result<NoticedViews, InferenceError> {
        self.select_views(vec![ChosenView {
            moment: CameraMoment::Latest,
            observation,
            crop: Region::WHOLE,
            size: ViewSize::Preview(continuum_frame::Preview::default()),
        }])
    }

    pub fn select_views(
        &self,
        choices: Vec<ChosenView>,
    ) -> Result<NoticedViews, InferenceError> {
        let notice = self.current().ok_or_else(|| InferenceError::Protocol("withdrawn camera notice".into()))?;
        // Activity identifies the publication's call. Its room is the
        // resident stream key and can differ from the call id.
        let room = choices.iter()
            .find(|view| view.observation.matches_sample(&notice.sample, view.moment))
            .map(|view| view.observation.source().room)
            .ok_or_else(|| InferenceError::Protocol("no selected view matches the camera notice".into()))?;
        // Recheck her original stay after queueing and before any projection.
        // Publishing and rejoining the same channel does not revive an old request.
        let receipt = Consumption::default();
        let selection = CameraSelection::select(self, room, choices, receipt)?;
        Ok(NoticedViews { notice: notice.id, selection })
    }
}

impl CameraSelection {
    /// Routing identity only. Acquisition and dispatch still check the live grant.
    pub fn belongs_to(&self, viewer: Uuid, room: Uuid) -> bool {
        self.camera.belongs_to(viewer, room)
    }

    fn select(
        signal: &super::noticing::CameraSignal,
        room: Uuid,
        choices: Vec<ChosenView>,
        receipt: Consumption,
    ) -> Result<Self, InferenceError> {
        let viewer = signal.viewer();
        if viewer.is_nil() || room.is_nil() || choices.is_empty() {
            return Err(InferenceError::Protocol(
                "camera selection needs viewer, room and views".into(),
            ));
        }
        let mut views = Vec::with_capacity(choices.len());
        for choice in choices { let observation = &choice.observation;
            if observation.source().room != room || !observation.visible_to(viewer) {
                return Err(InferenceError::Protocol(
                    "camera outside the current audience".into(),
                ));
            }
            let grant = signal.view_grant(observation)
                .ok_or_else(|| InferenceError::Protocol("view outside the current camera opening".into()))?;
            views.push(choice.into_view(signal.clone(), grant, receipt.clone()));
        }
        Ok(Self {
            camera: CameraViews::new(viewer, room, views.into()),
            receipt,
        })
    }

    /// A follow-up in the same burst shares the original delivery receipt.
    /// A refit still needs the selection until the lane consumes its rows.
    pub fn pending(&self) -> Option<&Self> {
        (!self.receipt.observed()).then_some(self)
    }

    /// Her views, for the fit that places them: the engine binds them to one message of one request
    /// (`FrameInputs::attach_camera`), and a re-fit binds them again at its own placement.
    pub fn camera(&self) -> &CameraViews {
        &self.camera
    }
}

#[cfg(test)]
#[test]
fn a_native_glance_follows_the_acquired_layout_while_a_requested_size_stays_fixed() {
    use std::num::NonZeroU32;
    let extent = |w, h| (NonZeroU32::new(w).unwrap(), NonZeroU32::new(h).unwrap());
    let preview = ViewSize::Preview(continuum_frame::Preview::default());
    assert_eq!(preview.resolve(extent(464, 370)), extent(256, 204));
    assert_eq!(preview.resolve(extent(370, 464)), extent(204, 256));
    assert_eq!(preview.resolve(extent(232, 185)), extent(232, 185));
    let target = ViewSize::Requested(extent(256, 128).0, extent(256, 128).1);
    for incoming in [extent(464, 370), extent(232, 185), extent(370, 464)] {
        assert_eq!(ViewSize::Native.resolve(incoming), incoming);
        assert_eq!(target.resolve(incoming), extent(256, 128));
    }
}
