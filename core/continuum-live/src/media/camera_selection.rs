//! A choice of cameras for one activity. The fitted message index and request
//! identity belong to each attempt. Clones borrow the same immutable selection.
use super::Observation;
use continuum_engine::ai::{inference_error::InferenceError, TextGenerationRequest};
use continuum_engine::inference::llamacpp_adapter::frames::{
    CameraViews, FrameInputs,
};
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

use continuum_engine::inference::llamacpp_adapter::frames::delivery::Consumption;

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

    /// The fit supplies the exact message, never a text search. A re-fit
    /// must call this with the new request and its own placement.
    pub fn attach(
        &self,
        request: &mut TextGenerationRequest,
        at: usize,
    ) -> Result<(), InferenceError> {
        FrameInputs::attach_camera(request, &self.camera, at)
    }
}

#[cfg(test)]
#[test]
fn refits_keep_tools_and_genes_without_leasing_or_serializing_frames() {
    use continuum_engine::ai::{
        types::{ActiveAdapterRequest, ToolInputSchema},
        ChatMessage, NativeToolSpec,
    };
    use std::sync::Arc;
    use continuum_engine::inference::llamacpp_adapter::frames::FrameSource;
    struct Cold;
    impl FrameSource for Cold {
        fn acquire(&self, _: Uuid, _: Uuid) -> Result<continuum_engine::inference::llamacpp_adapter::frames::Acquired, InferenceError> {
            panic!("leased in queue")
        }
    }
    let (viewer, room) = (Uuid::from_u128(5), Uuid::from_u128(9));
    let choice = CameraSelection {
        receipt: Consumption::default(),
        camera: CameraViews::new(viewer, room, vec![Box::new(Cold) as Box<dyn FrameSource>].into()),
    };
    assert!(choice.belongs_to(viewer, room));
    assert!(!choice.belongs_to(room, room));
    assert!(!choice.belongs_to(viewer, viewer));
    let mut request = TextGenerationRequest::mint(vec![
        ChatMessage::text("user", "same"),
        ChatMessage::text("assistant", "same"),
        ChatMessage::text("user", "same"),
    ]);
    let tool = NativeToolSpec {
        name: "inspect_view".into(),
        description: "inspect a frame".into(),
        input_schema: ToolInputSchema {
            schema_type: "object".into(),
            properties: serde_json::json!({}),
            required: None,
            definitions: None,
        },
    };
    let head: Arc<[NativeToolSpec]> = vec![tool.clone()].into();
    request.tools = Some(head.clone());
    request.tail_tools = Some(vec![tool]);
    request.active_adapters = Some(vec![ActiveAdapterRequest {
        name: "kept".into(),
        path: "local".into(),
        domain: "vision".into(),
        scale: 0.375,
    }]);
    assert!(choice.attach(&mut request, 2).is_err());
    request.persona_id = Some(viewer.to_string());
    request.room_id = Some(Uuid::from_u128(10).to_string());
    assert!(choice.attach(&mut request, 2).is_err());
    request.room_id = Some(room.to_string());
    for invalid in [1, 3] {
        assert!(choice.attach(&mut request, invalid).is_err());
    }
    assert!(request.frames.is_none());
    let mut retry = request.clone();
    retry.request_id = continuum_engine::ai::RequestId::mint();
    retry.messages.drain(0..2);
    let id = request.request_id;
    choice.attach(&mut request, 2).unwrap();
    assert!(choice.attach(&mut request, 0).is_err());
    choice.attach(&mut retry, 0).unwrap();
    assert_eq!(id, request.request_id);
    assert_ne!(retry.request_id, id);
    for r in [&request, &retry] {
        assert!(Arc::ptr_eq(&head, r.tools.as_ref().unwrap()));
        assert_eq!(r.tail_tools.as_ref().unwrap()[0].name, "inspect_view");
        let gene = &r.active_adapters.as_ref().unwrap()[0];
        assert_eq!(gene.name, "kept");
        assert_eq!(gene.scale, 0.375);
        assert!(r.frames.is_some());
        assert!(serde_json::to_value(r).unwrap().get("frames").is_none());
    }
}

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
