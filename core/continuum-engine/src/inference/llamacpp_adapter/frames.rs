//! A resident asks for native views at one message, in order. The request
//! holds descriptors. The projection worker owns each acquired reader.
use crate::inference::backends::persona_scheduler::TurnStream;
use continuum_base::mind_room::Stream;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct CameraScope { viewer: uuid::Uuid, room: uuid::Uuid }
impl CameraScope {
    fn stream(self) -> TurnStream { TurnStream::Resident(Stream::of(self.viewer, self.room)) }
}
use crate::ai::types::{ContentPart, MessageContent, TextGenerationRequest};
use crate::ai::{inference_error::InferenceError, RequestId};
use crate::inference::backends::llamacpp::PromptText;
use llama::VisualPart;

#[derive(Clone)]
enum Inputs {
    Camera {
        scope: CameraScope,
        views: Arc<[Box<dyn FrameSource>]>,
    },
    // The text offset came from the
    // ordered content parts, never from looking for a marker in user text.
    Attachments {
        scope: TurnStream,
        images: Arc<[(usize, Arc<Vec<u8>>)]>,
    },
}

pub mod carried;
pub(crate) mod carried_proof; // a test's own: the file is one
pub mod seeing;
pub use llama::{FrameInput, FramePermit, FrameWriter, MediaError};
use continuum_frame::FrameView;
use continuum_frame_block::{Acquired, CameraViews, FrameSource, Unacquired};
use std::sync::Arc;

/// The engine's half of an acquisition. The producer handed over a held range (`continuum_frame_block::Acquired`);
/// only the projector that consumes it knows its fitted dimensions, device and memory tiers.
pub fn native_input(view: FrameView, frame: llama::Framed, source: impl llama::FrameHold) -> FrameInput {
    FrameInput::new(view, move |owner, target| owner.frame_writer(tiers, llama::HeldFrame { view, frame, source, target }))
}

/// The node's regions of `tier`, for the projector's frame adapter. Which device fits a frame is the projector's
/// fact (llama knows what it was built with); the node's tiers are ours.
pub(crate) fn tiers(tier: continuum_blocks::TierKind) -> Result<Arc<dyn continuum_blocks::Regions>, MediaError> {
    match continuum_kernel::resources::topology::Topology::node(tier) {
        Ok(regions) => Ok(Arc::new(regions) as Arc<dyn continuum_blocks::Regions>),
        Err(e) => Err(MediaError::FramePreparation(e.to_string())), // cold: a frame that could not be prepared ends the turn
    }
}

/// A view that is no longer hers to see costs her the picture ([`InferenceError::ViewWithdrawn`]); one that cannot be
/// read as it was asked for is a fault.
fn unacquired(refused: Unacquired) -> InferenceError {
    match refused {
        Unacquired::Withdrawn | Unacquired::Audience | Unacquired::Retired => InferenceError::ViewWithdrawn,
        Unacquired::Unfit => InferenceError::Protocol(refused.to_string()), // cold: a view refused at acquisition
    }
}

#[derive(Clone)]
pub struct FrameInputs {
    request: RequestId,
    pub(super) message: usize,
    inputs: Inputs,
    blank: bool,
}

impl std::fmt::Debug for FrameInputs {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FrameInputs")
            .field("message", &self.message)
            .field(
                "count",
                &match &self.inputs {
                    Inputs::Camera { views, .. } => views.len(),
                    Inputs::Attachments { images, .. } => images.len(),
                },
            )
            .finish()
    }
}

impl FrameInputs {
    const ANCHOR: &'static str = ".";
    /// A live observation can follow native tool results in the same user
    /// message. Use the renderer’s exact grammar at selection and dispatch.
    /// The views travel beside the request (`seeing::SeesFrames`), never inside it: what this returns is handed to
    /// the in-process engine's door, and a lane with no door is never given a frame.
    pub fn attach_camera(
        request: &mut TextGenerationRequest,
        camera: &CameraViews,
        message: usize,
    ) -> Result<Self, InferenceError> {
        let scope = super::turn_stream::turn_stream(
            request.persona_id.as_deref(), request.room_id.as_deref(), request.reads, request.external,
        ).map_err(|e| InferenceError::Protocol(e.to_string()))?; // cold: a refused frame ends the turn
        let granted = CameraScope { viewer: camera.viewer(), room: camera.room() };
        if scope != granted.stream() {
            return Err(InferenceError::Protocol(
                "camera choice belongs to a different activity room or viewer".into(),
            ));
        }
        if super::chat_turn::carries_media(request) {
            return Err(InferenceError::Protocol("mixed visual placements".into()));
        }
        let mut input = Self::new(request.request_id, camera, message)?;
        let Some(msg) = request.messages.get_mut(message).filter(|m| m.role == "user") else {
            return Err(InferenceError::Protocol("expected user observation".into()));
        };
        // Tool returns have their own wire messages. When there is no trailing
        // observation, locate the frame with the same temporary span as an upload.
        if let MessageContent::Parts(parts) = &mut msg.content {
            if !parts.is_empty() && parts.iter().all(|p| matches!(p, ContentPart::ToolResult { .. })) {
                parts.push(ContentPart::Text { text: Self::ANCHOR.into() });
                input.blank = true;
            }
        }
        if !Self::observation(&msg.content).is_some_and(|t| !t.trim().is_empty()) {
            return Err(InferenceError::Protocol(
                "camera choice needs a free user placement".into(),
            ));
        }
        Ok(input)
    }

    pub(super) fn can_place(request: &TextGenerationRequest, message: usize) -> bool {
        !super::chat_turn::carries_media(request)
            && request.messages.get(message).is_some_and(|msg| {
                msg.role == "user"
                    && Self::observation(&msg.content).is_some_and(|t| !t.trim().is_empty())
            })
    }

    fn new(
        request: RequestId,
        camera: &CameraViews,
        message: usize,
    ) -> Result<Self, InferenceError> {
        if camera.views().is_empty() {
            return Err(InferenceError::Protocol("empty visual observation".into()));
        }
        Ok(Self {
            request,
            message,
            blank: false,
            inputs: Inputs::Camera {
                scope: CameraScope { viewer: camera.viewer(), room: camera.room() },
                views: Arc::clone(camera.views()),
            },
        })
    }

    pub(super) fn from_messages(
        request: &mut TextGenerationRequest,
        scope: TurnStream,
    ) -> Result<Option<Self>, InferenceError> {
        let mut selected = None;
        for (message, m) in request.messages.iter().enumerate() {
            let MessageContent::Parts(parts) = &m.content else {
                continue;
            };
            if !parts.iter().any(|p| matches!(p, ContentPart::Image { .. })) {
                continue;
            }
            if selected.is_some() || m.role != "user" {
                return Err(InferenceError::Protocol(
                    "images need one unambiguous user message".into(),
                ));
            }
            let mut text = String::new();
            let mut images = Vec::new();
            for part in parts {
                match part {
                    ContentPart::Text { text: t } => text.push_str(t),
                    // The wire renderer emits these as distinct tool replies
                    // before the user observation. They consume no image offset.
                    ContentPart::ToolResult { .. } => {}
                    ContentPart::Image { image } => {
                        images.push((text.len(), super::decode_image_bytes(image)?))
                    }
                    _ => {
                        return Err(InferenceError::Protocol(
                            "expected image or text in visual message".into(),
                        ))
                    }
                }
            }
            selected = Some((message, text, images));
        }
        let Some((message, text, images)) = selected else { return Ok(None) };
        {
            // A template cannot locate an empty occurrence. Only the proven message
            // span owns the synthetic character. It never reaches tokenization.
            let blank = text.is_empty();
            let text = if blank { Self::ANCHOR.into() } else { text };
            let content = &mut request.messages[message].content;
            if let MessageContent::Parts(parts) = content {
                parts.retain(|p| matches!(p, ContentPart::ToolResult { .. }));
                if parts.is_empty() {
                    *content = MessageContent::Text(text);
                } else {
                    parts.push(ContentPart::Text { text });
                }
            }
            Ok(Some(Self {
                request: request.request_id,
                message,
                blank,
                inputs: Inputs::Attachments {
                    scope,
                    images: images.into(),
                },
            }))
        }
    }

    pub(super) fn observation(content: &MessageContent) -> Option<&str> {
        match content {
            MessageContent::Text(text) => Some(text),
            MessageContent::Parts(parts) => match parts.as_slice() {
                [tools @ .., ContentPart::Text { text }]
                    if tools
                        .iter()
                        .all(|p| matches!(p, ContentPart::ToolResult { .. })) =>
                {
                    Some(text)
                }
                _ => None,
            },
        }
    }

    pub(super) fn matches_render(&self, original: &MessageContent, rendered: &str) -> bool {
        match self.inputs {
            Inputs::Camera { .. } if !self.blank => true,
            Inputs::Camera { .. } => rendered == Self::ANCHOR,
            Inputs::Attachments { .. } => Self::observation(original) == Some(rendered),
        }
    }

    pub(super) fn parts<'a>(
        &'a self,
        request: RequestId,
        scope: TurnStream,
        prompt: &'a str,
        at: Option<usize>,
    ) -> Result<PromptText<'a>, InferenceError> {
        let expected = match &self.inputs {
            Inputs::Camera { scope, .. } => scope.stream(),
            Inputs::Attachments { scope, .. } => *scope,
        };
        if self.request != request || expected != scope {
            return Err(InferenceError::Protocol(
                "visual observation belongs to a different turn, viewer or room".into(),
            ));
        }
        let (head, tail) = at
            .and_then(|offset| prompt.split_at_checked(offset))
            .filter(|(head, tail)| !head.is_empty() && !tail.is_empty())
            .ok_or_else(|| {
                InferenceError::Protocol("template lost the visual observation".into())
            })?;
        let tail = if self.blank {
            tail.strip_prefix(Self::ANCHOR).ok_or_else(|| {
                InferenceError::Protocol("missing empty message anchor".into())
            })?
        } else {
            tail
        };
        match &self.inputs {
            Inputs::Camera { scope, views } => {
                let mut parts = Vec::with_capacity(2 + views.len());
                parts.push(VisualPart::Text {
                    text: head,
                    parse_special: true,
                });
                let mut permits = Vec::with_capacity(views.len());
                for source in views.iter() {
                    let Acquired { view, framed, hold, permit } = source
                        .acquire(scope.viewer, scope.room)
                        .map_err(unacquired)?;
                    let input = native_input(view, framed, hold);
                    permits.push(permit);
                    if input.descriptor() != view {
                        return Err(InferenceError::Protocol(
                            "acquired view differs from the requested frame".into(),
                        ));
                    }
                    // A live view can advance after selection. Record the leased surface
                    // at that boundary, once per requested view, never by reading pixels.
                    let id = view.surface.id;
                    continuum_base::probe!(class = "persona.visual.acquired", request = %request,
                        viewer = %scope.viewer, room = %scope.room, source = id.source.0 as u64,
                        generation = id.generation.0 as u64, sequence = id.seq.0,
                        captured_us = view.surface.captured_at.0, ordinal = (permits.len() - 1) as u64,
                        "native surface acquired for this visual turn");
                    parts.push(VisualPart::Frame(input));
                }
                parts.push(VisualPart::Text {
                    text: tail,
                    parse_special: true,
                });
                Ok(PromptText::Visual {
                    permits,
                    parts,
                    add_special: true,
                })
            }
            Inputs::Attachments { images, .. } => {
                let mut parts = Vec::with_capacity(1 + 2 * images.len());
                let mut last = 0;
                for (offset, bytes) in images.iter() {
                    let end = head
                        .len()
                        .checked_add(*offset)
                        .ok_or_else(|| InferenceError::Protocol("image offset overflow".into()))?;
                    let text = prompt.get(last..end).ok_or_else(|| {
                        InferenceError::Protocol("image position outside prompt".into())
                    })?;
                    if !text.is_empty() {
                        parts.push(VisualPart::Text {
                            text,
                            parse_special: true,
                        });
                    }
                    parts.push(VisualPart::Frame(bytes.as_slice()));
                    last = end;
                }
                if self.blank {
                    last = prompt.len() - tail.len();
                }
                if last < prompt.len() {
                    parts.push(VisualPart::Text {
                        text: &prompt[last..],
                        parse_special: true,
                    });
                }
                Ok(PromptText::Images {
                    parts,
                    add_special: true,
                })
            }
        }
    }
}

#[cfg(test)]
mod wire_tests {
    use super::*;

    // what this catches: a camera that closed read as a fault that ends her turn, or a frame that cannot be read as it
    // was asked for read as a closed camera, which would hide it.
    #[test]
    fn a_view_no_longer_hers_is_withdrawn_and_an_unfit_one_is_a_fault() {
        for gone in [Unacquired::Withdrawn, Unacquired::Audience, Unacquired::Retired] {
            assert_eq!(unacquired(gone), InferenceError::ViewWithdrawn);
        }
        assert!(matches!(unacquired(Unacquired::Unfit), InferenceError::Protocol(_)));
        let retired = crate::inference::backends::persona_scheduler::Unprojected::Media(llama::MediaError::DeliveryRetired);
        assert_eq!(InferenceError::from(retired), InferenceError::ViewWithdrawn);
        assert!(!InferenceError::ViewWithdrawn.is_retryable_unchanged(), "she is sent again without the view, never the same");
    }
    use crate::ai::{types::ImageInput, ChatMessage};

    #[test]
    fn camera_after_tool_replies_is_scoped_and_requires_an_unambiguous_observation() {
        struct Pending;
        impl FrameSource for Pending {
            fn acquire(&self, _: uuid::Uuid, _: uuid::Uuid) -> Result<Acquired, continuum_frame_block::Unacquired> {
                panic!("early acquisition")
            }
        }
        let viewer = uuid::Uuid::from_u128(5);
        let room = uuid::Uuid::from_u128(8);
        let views: Arc<[Box<dyn FrameSource>]> = vec![Box::new(Pending) as Box<dyn FrameSource>].into();
        let camera = |viewer, room| CameraViews::new(viewer, room, Arc::clone(&views));
        let mut request = TextGenerationRequest::mint(vec![ChatMessage::text("user", "same")]);
        request.persona_id = Some(viewer.to_string()); // cold: a test builds its own request
        request.room_id = Some(room.to_string()); // cold: a test builds its own request
        let reply = ContentPart::ToolResult {
            tool_use_id: "one".into(), content: "same".into(), is_error: Some(false),
        };
        let observation = ContentPart::Text { text: "same".into() };
        for parts in [
            vec![],
            vec![observation.clone(), reply.clone()], // cold: a test builds its own request
            vec![reply.clone(), image(), observation.clone()], // cold: a test builds its own request
            vec![reply.clone(), ContentPart::Text { text: " ".into() }], // cold: a test builds its own request
        ] {
            request.messages[0].content = MessageContent::Parts(parts);
            assert!(FrameInputs::attach_camera(&mut request, &camera(viewer, room), 0).is_err());
        }
        let mut bare = request.clone(); // cold: a test builds its own request
        bare.messages[0].content = MessageContent::Parts(vec![reply.clone()]); // cold: a test builds its own request
        let placed = FrameInputs::attach_camera(&mut bare, &camera(viewer, room), 0).unwrap();
        assert!(placed.blank);
        assert!(FrameInputs::can_place(&bare, 0));
        request.messages[0].content = MessageContent::Parts(vec![reply, observation]);
        let other = uuid::Uuid::from_u128(9);
        assert_ne!(Stream::of(viewer, room), Stream::of(viewer, other));
        assert!(FrameInputs::attach_camera(&mut request, &camera(viewer, other), 0).is_err());
        assert!(FrameInputs::attach_camera(&mut request, &camera(other, room), 0).is_err());
        let placed = FrameInputs::attach_camera(&mut request, &camera(viewer, room), 0).unwrap();
        assert_eq!(placed.request, request.request_id);
    }

    // what this catches: a refit that leases a frame early, or an attach that disturbs her tools or genes. The views
    // are bound again at each fit's own placement, and nothing is acquired until a lane reads them.
    #[test]
    fn refits_keep_tools_and_genes_without_leasing_frames() {
        use crate::ai::types::{ActiveAdapterRequest, ToolInputSchema};
        use crate::ai::NativeToolSpec;
        struct Cold;
        impl FrameSource for Cold {
            fn acquire(&self, _: uuid::Uuid, _: uuid::Uuid) -> Result<Acquired, continuum_frame_block::Unacquired> {
                panic!("leased in queue")
            }
        }
        let (viewer, room) = (uuid::Uuid::from_u128(5), uuid::Uuid::from_u128(9));
        let camera = CameraViews::new(viewer, room, vec![Box::new(Cold) as Box<dyn FrameSource>].into());
        let mut request = TextGenerationRequest::mint(vec![
            ChatMessage::text("user", "same"),
            ChatMessage::text("assistant", "same"),
            ChatMessage::text("user", "same"),
        ]);
        let tool = NativeToolSpec {
            name: "inspect_view".into(),
            description: "inspect a frame".into(),
            input_schema: ToolInputSchema { schema_type: "object".into(), properties: serde_json::json!({}), required: None, definitions: None },
        };
        let head: Arc<[NativeToolSpec]> = vec![tool.clone()].into(); // cold: a test builds its own request
        request.tools = Some(Arc::clone(&head));
        request.tail_tools = Some(vec![tool]);
        request.active_adapters = Some(vec![ActiveAdapterRequest { name: "kept".into(), path: "local".into(), domain: "vision".into(), scale: 0.375 }]);
        assert!(FrameInputs::attach_camera(&mut request, &camera, 2).is_err(), "no viewer named");
        request.persona_id = Some(viewer.to_string()); // cold: a test builds its own request
        request.room_id = Some(uuid::Uuid::from_u128(10).to_string()); // cold: a test builds its own request
        assert!(FrameInputs::attach_camera(&mut request, &camera, 2).is_err(), "another room");
        request.room_id = Some(room.to_string()); // cold: a test builds its own request
        for invalid in [1, 3] {
            assert!(FrameInputs::attach_camera(&mut request, &camera, invalid).is_err());
        }
        let mut retry = request.clone(); // cold: a test builds its own request
        retry.request_id = RequestId::mint();
        retry.messages.drain(0..2);
        let first = FrameInputs::attach_camera(&mut request, &camera, 2).unwrap();
        let again = FrameInputs::attach_camera(&mut retry, &camera, 0).unwrap();
        assert_eq!(first.request, request.request_id);
        assert_eq!(again.request, retry.request_id);
        assert_ne!(first.request, again.request);
        for r in [&request, &retry] {
            assert!(Arc::ptr_eq(&head, r.tools.as_ref().unwrap()));
            assert_eq!(r.tail_tools.as_ref().unwrap()[0].name, "inspect_view");
            let gene = &r.active_adapters.as_ref().unwrap()[0];
            assert_eq!((gene.name.as_str(), gene.scale), ("kept", 0.375));
        }
    }

    #[test]
    fn a_refit_borrows_the_same_attachment_and_only_wire_serialization_encodes_it() {
        let bytes = Arc::new(b"abc".to_vec()); // cold: a test builds its own request
        let image = ImageInput {
            url: None,
            data: Some(crate::ai::types::ImageData::Bytes(Arc::clone(&bytes))),
            mime_type: None,
        };
        let mut message = ChatMessage::text("user", "");
        message.content = MessageContent::Parts(vec![ContentPart::Image { image }]);
        let request = TextGenerationRequest::mint(vec![message]);
        for mut attempt in [request.clone(), request] { // cold: a test builds its own request
            let input = FrameInputs::from_messages(&mut attempt, TurnStream::OneOff).expect("test: attachment").expect("test: frame input");
            let Inputs::Attachments { images, .. } = input.inputs else { panic!("test: expected attachment") };
            assert_eq!(images.len(), 1);
            assert!(Arc::ptr_eq(&images[0].1, &bytes));
        }
        let wire = serde_json::to_value(crate::ai::types::ImageData::Bytes(bytes)).unwrap();
        assert_eq!(wire, "YWJj");
    }

    fn image() -> ContentPart {
        ContentPart::Image {
            image: ImageInput {
                data: Some("YWJj".into()),
                url: None,
                mime_type: None,
            },
        }
    }

    #[test]
    fn tool_pixels_keep_a_scalar_native_occurrence_after_the_reply() {
        for label in ["", "[result #2] 🦀"] {
            let mut message = ChatMessage::text("user", "");
            message.content = MessageContent::Parts(vec![
                ContentPart::ToolResult { tool_use_id: "one".into(), content: "same".into(), is_error: Some(false) },
                ContentPart::Text { text: label.into() },
                image(),
            ]);
            let mut request = TextGenerationRequest::mint(vec![ChatMessage::text("user", label), message]);
            let input = FrameInputs::from_messages(&mut request, TurnStream::OneOff).expect("test: tool pixels").expect("test: frame input");
            let (wire, ids) = super::super::chat_turn::visual_request(&request, false, 1).expect("test: render request");
            let rows = wire["messages"].as_array().unwrap();
            assert_eq!(ids, [2]);
            assert_eq!(rows[0]["content"], label);
            assert_eq!(rows[1]["role"], "tool");
            assert_eq!(rows[1]["content"], "same");
            let observed = rows[2]["content"].as_str().expect("native occurrence requires a string");
            assert!(input.matches_render(&request.messages[1].content, observed));
        }
    }

    #[test]
    fn byte_offsets_and_empty_turns_survive_without_marker_search() {
        for body in ["", "🦀<__media__>"] {
            let mut message = ChatMessage::text("user", "");
            message.content = MessageContent::Parts(vec![
                image(),
                ContentPart::Text { text: body.into() },
                image(),
            ]);
            let mut request = TextGenerationRequest::mint(vec![message]);
            let input = FrameInputs::from_messages(&mut request, TurnStream::OneOff).expect("test: two images").expect("test: wire input");
            let text = if body.is_empty() { "." } else { body };
            assert!(input.matches_render(&request.messages[0].content, text));
            assert!(!input.matches_render(&request.messages[0].content, "trimmed"));
            let prompt = format!("head{text}tail");
            let Ok(PromptText::Images { parts, .. }) =
                input.parts(request.request_id, TurnStream::OneOff, &prompt, Some(4))
            else {
                panic!("expected wire images")
            };
            let mut out = String::new();
            for part in parts {
                match part {
                    VisualPart::Frame(bytes) => {
                        assert_eq!(bytes, b"abc");
                        out.push('|');
                    }
                    VisualPart::Text { text, .. } => out.push_str(text),
                }
            }
            assert_eq!(out, format!("head|{body}|tail"));
        }
    }
}
