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

pub mod delivery;
pub use llama::{FrameInput, FramePermit, FrameView, FrameWriter, MediaError};
/// The resident supplies a held range. Only the projector that consumes it
/// knows its fitted dimensions, device and memory tiers.
pub fn native_input(view: FrameView, frame: llama::Framed, source: impl llama::FrameHold) -> FrameInput {
    FrameInput::new(view, move |owner, target| {
        use continuum_kernel::resources::topology::Topology;
        // which device fits it is the projector's fact (llama knows what it was built with); the node's tiers are ours
        let tiers = |tier| match Topology::node(tier) {
            Ok(regions) => Ok(Arc::new(regions) as Arc<dyn continuum_blocks::Regions>),
            Err(e) => Err(MediaError::FramePreparation(e.to_string())),
        };
        owner.frame_writer(tiers, llama::HeldFrame { view, frame, source, target })
    })
}

pub struct Acquired {
    pub view: FrameView,
    pub input: FrameInput,
    pub permit: delivery::Delivery,
}
use std::sync::Arc;

pub trait FrameSource: Send + Sync {
    /// Resolve the descriptor and lease together so a live track cannot advance between them.
    /// Recheck the capture audience and current access on acquisition.
    /// A retired generation or recycled slot must refuse acquisition.
    fn acquire(
        &self,
        viewer: uuid::Uuid,
        room: uuid::Uuid,
    ) -> Result<Acquired, InferenceError>;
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

/// Reusable, authorized camera descriptors. The message index and request id
/// are properties of a single fitted turn and never travel with this selection.
#[derive(Clone)]
pub struct CameraViews {
    scope: CameraScope,
    views: Arc<[Box<dyn FrameSource>]>,
}

impl CameraViews {
    pub fn belongs_to(&self, viewer: uuid::Uuid, room: uuid::Uuid) -> bool {
        self.scope.viewer == viewer && self.scope.room == room
    }

    pub fn new(viewer: uuid::Uuid, room: uuid::Uuid, views: Arc<[Box<dyn FrameSource>]>) -> Self {
        Self { scope: CameraScope { viewer, room }, views }
    }
}

impl FrameInputs {
    const ANCHOR: &'static str = ".";
    /// A live observation can follow native tool results in the same user
    /// message. Use the renderer’s exact grammar at selection and dispatch.
    pub fn attach_camera(
        request: &mut TextGenerationRequest,
        camera: &CameraViews,
        message: usize,
    ) -> Result<(), InferenceError> {
        let scope = super::turn_stream::turn_stream(
            request.persona_id.as_deref(), request.room_id.as_deref(), request.external,
        ).map_err(|e| InferenceError::Protocol(e.to_string()))?;
        if scope != camera.scope.stream() {
            return Err(InferenceError::Protocol(
                "camera choice belongs to a different activity room or viewer".into(),
            ));
        }
        if request.frames.is_some() || super::chat_turn::carries_media(request) {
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
        request.frames = Some(input);
        Ok(())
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
        if camera.views.is_empty() {
            return Err(InferenceError::Protocol("empty visual observation".into()));
        }
        Ok(Self {
            request,
            message,
            blank: false,
            inputs: Inputs::Camera {
                scope: camera.scope,
                views: camera.views.clone(),
            },
        })
    }

    pub(super) fn from_messages(
        request: &mut TextGenerationRequest,
        scope: TurnStream,
    ) -> Result<(), InferenceError> {
        let mut selected = None;
        for (message, m) in request.messages.iter().enumerate() {
            let MessageContent::Parts(parts) = &m.content else {
                continue;
            };
            if !parts.iter().any(|p| matches!(p, ContentPart::Image { .. })) {
                continue;
            }
            if request.frames.is_some() || selected.is_some() || m.role != "user" {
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
        if let Some((message, text, images)) = selected {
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
            request.frames = Some(Self {
                request: request.request_id,
                message,
                blank,
                inputs: Inputs::Attachments {
                    scope,
                    images: images.into(),
                },
            });
        }
        Ok(())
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
                    let Acquired { view, input, permit } = source.acquire(scope.viewer, scope.room)?;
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
    use crate::ai::{types::ImageInput, ChatMessage};

    #[test]
    fn camera_after_tool_replies_is_scoped_and_requires_an_unambiguous_observation() {
        struct Pending;
        impl FrameSource for Pending {
            fn acquire(&self, _: uuid::Uuid, _: uuid::Uuid) -> Result<Acquired, InferenceError> {
                panic!("early acquisition")
            }
        }
        let viewer = uuid::Uuid::from_u128(5);
        let room = uuid::Uuid::from_u128(8);
        let views: Arc<[Box<dyn FrameSource>]> = vec![Box::new(Pending) as Box<dyn FrameSource>].into();
        let mut request = TextGenerationRequest::mint(vec![ChatMessage::text("user", "same")]);
        request.persona_id = Some(viewer.to_string());
        request.room_id = Some(room.to_string());
        let reply = ContentPart::ToolResult {
            tool_use_id: "one".into(), content: "same".into(), is_error: Some(false),
        };
        let observation = ContentPart::Text { text: "same".into() };
        for parts in [
            vec![],
            vec![observation.clone(), reply.clone()],
            vec![reply.clone(), image(), observation.clone()],
            vec![reply.clone(), ContentPart::Text { text: " ".into() }],
        ] {
            request.messages[0].content = MessageContent::Parts(parts);
            assert!(FrameInputs::attach_camera(&mut request, &CameraViews::new(viewer, room, views.clone()), 0).is_err());
            assert!(request.frames.is_none());
        }
        let mut bare = request.clone();
        bare.messages[0].content = MessageContent::Parts(vec![reply.clone()]);
        FrameInputs::attach_camera(&mut bare, &CameraViews::new(viewer, room, views.clone()), 0).unwrap();
        assert!(bare.frames.as_ref().unwrap().blank);
        assert!(FrameInputs::can_place(&bare, 0));
        request.messages[0].content = MessageContent::Parts(vec![reply, observation]);
        let other = uuid::Uuid::from_u128(9);
        assert_ne!(Stream::of(viewer, room), Stream::of(viewer, other));
        assert!(FrameInputs::attach_camera(&mut request, &CameraViews::new(viewer, other, views.clone()), 0).is_err());
        assert!(FrameInputs::attach_camera(&mut request, &CameraViews::new(other, room, views.clone()), 0).is_err());
        FrameInputs::attach_camera(&mut request, &CameraViews::new(viewer, room, views.clone()), 0).unwrap();
        assert!(FrameInputs::attach_camera(&mut request, &CameraViews::new(viewer, room, views), 0).is_err());
        assert!(request.needs_visual_render());
        assert_eq!(request.frames.as_ref().unwrap().request, request.request_id);
    }

    #[test]
    fn a_refit_borrows_the_same_attachment_and_only_wire_serialization_encodes_it() {
        let bytes = Arc::new(b"abc".to_vec());
        let image = ImageInput {
            url: None,
            data: Some(crate::ai::types::ImageData::Bytes(bytes.clone())),
            mime_type: None,
        };
        let mut message = ChatMessage::text("user", "");
        message.content = MessageContent::Parts(vec![ContentPart::Image { image }]);
        let request = TextGenerationRequest::mint(vec![message]);
        for mut attempt in [request.clone(), request] {
            FrameInputs::from_messages(&mut attempt, TurnStream::OneOff).expect("test: attachment");
            let input = attempt.frames.expect("test: frame input");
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
            FrameInputs::from_messages(&mut request, TurnStream::OneOff).expect("test: tool pixels");
            let (wire, ids) = super::super::chat_turn::visual_request(&request, false, 1).expect("test: render request");
            let rows = wire["messages"].as_array().unwrap();
            assert_eq!(ids, [2]);
            assert_eq!(rows[0]["content"], label);
            assert_eq!(rows[1]["role"], "tool");
            assert_eq!(rows[1]["content"], "same");
            let observed = rows[2]["content"].as_str().expect("native occurrence requires a string");
            assert!(request.frames.as_ref().unwrap().matches_render(&request.messages[1].content, observed));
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
            FrameInputs::from_messages(&mut request, TurnStream::OneOff).expect("test: two images");
            let input = request.frames.as_ref().expect("test: wire input");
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
