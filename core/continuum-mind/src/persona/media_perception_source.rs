//! `MediaPerceptionSource` — the live-call perception [`RagSource`].
//!
//! Wraps a [`PerceptionBuffer`] and delivers the room AS IT IS NOW — who is visible + a
//! description of what they show — as one [`RagItem`] per participant. Two disciplines, together:
//! - **NON-BLOCKING**: reads only the cells RESOLVED so far (`current_percepts` → the
//!   `MediaFrame::*_if_ready` twins). A still-warming participant is simply absent this
//!   delivery, present the next — the turn NEVER waits ([[command-async-shape-prefer-stream-never-block]]).
//! - **LEVELLED, NEVER SIZED**: every resolved participant is delivered with a `summary`
//!   and a `pointer`; the ONE allocation in the prompt view decides how much of each
//!   survives ([[perception-feedback-must-not-blow-rag]], [[budget-at-assembly-not-clamp-the-prompt]]).
//!
//! Delivers the TEXT percept (description grounding, available to ANY model). The
//! thumbnail image for a native-vision persona rides the separate render seam (#190) off
//! the SAME cached cells — one describe/scale per frame, shared. Room-as-now, not a
//! backlog ([[perceive-the-room-as-it-is-now]]); never paginated.

use std::sync::Arc;

use async_trait::async_trait;

use crate::cognition::rag_budget::{RagContext, RagDelivery, RagItem, RagSource};
use crate::media::{Percept, PerceptionBuffer};
use crate::runtime::SharedCompute;

use crate::cognition::faculty_ids::MEDIA_PERCEPTION;

/// The verb that looks at a participant again.
const LOOK_COMMAND: &str = "perception/look";

/// A persona's live-call visual perception, delivered as RAG grounding.
pub struct MediaPerceptionSource {
    persona_id: uuid::Uuid,
    /// The room-as-now frame hold (one latest frame per airc participant).
    buffer: Arc<PerceptionBuffer>,
    /// The ONE runtime shared cache the cells resolve on (read-only here).
    compute: Arc<SharedCompute>,
}

impl MediaPerceptionSource {
    pub fn new(
        persona_id: uuid::Uuid,
        buffer: Arc<PerceptionBuffer>,
        compute: Arc<SharedCompute>,
    ) -> Self {
        Self {
            persona_id,
            buffer,
            compute,
        }
    }

    /// One RESOLVED percept → a grounding [`RagItem`]. `None` when nothing has resolved for
    /// this participant yet — non-blocking: absent this delivery, present the next as its
    /// cells land. A failed cell (`Err`) is treated as not-yet (never a fabricated line).
    fn make_item(p: &Percept) -> Option<RagItem> {
        if let Some(view) = &p.observation {
            let source = view.source();
            let who = continuum_base::shown_text::shown_text(&source.participant);
            // The same camera keeps its place even when every pixel changes.
            // A source announcement is not a claim that a model saw the pixels.
            return Some(RagItem::whole(
                format!("{}/{}", source.call, source.track),
                format!("[camera available: {who} — activity/open kind=camera channel={}]", continuum_base::shown_text::shown_text(&source.track)),
                serde_json::json!({"participant":source.participant.as_ref(), "track":source.track.as_ref(), "call":source.call}),
            ).with_pointer(format!("[{who} — activity/open kind=camera]")));
        }
        let has_ok_thumbnail = matches!(p.thumbnail.as_deref(), Some(Ok(_)));
        let content = match p.description.as_deref() {
            Some(Ok(desc)) if !desc.trim().is_empty() => {
                format!(
                    "[seeing {}] {desc}",
                    continuum_base::shown_text::shown_text(&p.source.participant)
                )
            }
            _ if has_ok_thumbnail => format!(
                "[seeing {}] visible on the call — description still resolving",
                continuum_base::shown_text::shown_text(&p.source.participant)
            ),
            _ => return None,
        };
        let metadata = serde_json::json!({
            "participant": p.source.participant.as_ref(),
            "track": p.source.track.as_ref(),
            "call": p.source.call,
            "content_hash": p.content_hash,
        });
        // Coarser level: who is on the call, without the description. Pointer: how to look again.
        Some(
            RagItem::whole(
                format!("{}/{}", p.source.call, p.source.track),
                content,
                metadata,
            )
            .with_summary(format!(
                "[seeing {}] visible on the call",
                continuum_base::shown_text::shown_text(&p.source.participant)
            ))
            .with_pointer(format!(
                "[{} on the call — {LOOK_COMMAND}]",
                continuum_base::shown_text::shown_text(&p.source.participant)
            )),
        )
    }
}

#[async_trait]
impl RagSource for MediaPerceptionSource {
    fn source_id(&self) -> &'static str {
        MEDIA_PERCEPTION
    }

    fn expand_command(&self) -> Option<&'static str> {
        Some(LOOK_COMMAND)
    }

    async fn deliver(&self, ctx: &RagContext) -> RagDelivery {
        // Persona-scoped: a cross-persona ctx gets nothing (defense in depth, same shape as
        // the roster/airc sources).
        if ctx.persona_id != self.persona_id {
            return RagDelivery::empty(MEDIA_PERCEPTION);
        }

        // NON-BLOCKING read of the room as it is NOW — only cells resolved this tick.
        let Some(room) = ctx.airc_room.as_ref() else {
            return RagDelivery::empty(MEDIA_PERCEPTION);
        };
        let items = self
            .buffer
            .current_percepts(room.as_uuid(), &self.compute)
            .iter()
            .filter(|p| p.observation.as_ref().is_none_or(|v| v.visible_to(self.persona_id)))
            .filter_map(Self::make_item)
            .collect();
        // Room-as-now, not a paginated history.
        RagDelivery::of(MEDIA_PERCEPTION, items, false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media::frame::{FrameDescriber, MediaFrame};
    use crate::media::image_ops::DestSize;
    use async_trait::async_trait;
    use image::{DynamicImage, ImageFormat, Rgba, RgbaImage};
    use std::io::Cursor;
    use uuid::Uuid;

    const AMBIENT: DestSize = DestSize {
        width: 32,
        height: 24,
    };

    fn png(w: u32, h: u32) -> Vec<u8> {
        let img = RgbaImage::from_fn(w, h, |x, _| {
            if x < w / 2 {
                Rgba([255, 0, 0, 255])
            } else {
                Rgba([0, 0, 255, 255])
            }
        });
        let mut out = Cursor::new(Vec::new());
        DynamicImage::ImageRgba8(img)
            .write_to(&mut out, ImageFormat::Png)
            .unwrap();
        out.into_inner()
    }

    struct StubDescriber;
    #[async_trait]
    impl FrameDescriber for StubDescriber {
        async fn describe(&self, source: &[u8], mime: &str) -> Result<String, String> {
            Ok(format!("a {mime} image of {} bytes", source.len()))
        }
    }

    /// Store `alice` with her cells RESOLVED on `compute` (deterministic; in prod the
    /// observe spawn warms them async). Returns (source, ctx, compute).
    async fn source_with_resolved_alice(pid: Uuid) -> (MediaPerceptionSource, Arc<SharedCompute>) {
        let compute = Arc::new(SharedCompute::new());
        let buffer = Arc::new(PerceptionBuffer::new(AMBIENT));
        let describer: Arc<dyn FrameDescriber> = Arc::new(StubDescriber);
        let frame = MediaFrame::from_bytes(png(60, 40));
        frame.scaled(&compute, None, AMBIENT).await;
        frame
            .description(&compute, &StubDescriber, "image/png")
            .await;
        buffer.observe(
            crate::media::VideoSource {
                room: uuid::Uuid::from_u128(11),
                call: uuid::Uuid::from_u128(12),
                participant: "alice-peer".into(),
                track: "camera".into(),
            },
            frame,
            compute.clone(),
            Some(describer),
            "image/png",
            0,
        );
        (
            MediaPerceptionSource::new(pid, buffer, compute.clone()),
            compute,
        )
    }

    // A changing picture cannot invalidate an otherwise identical prompt or
    // imply that inference has already consumed the image.
    #[test]
    fn new_pixels_keep_the_same_camera_announcement() {
        use std::num::NonZeroU32;
        let buffer = PerceptionBuffer::new(AMBIENT);
        let compute = Arc::new(SharedCompute::new());
        let source = crate::media::VideoSource {
            room: Uuid::new_v4(), call: Uuid::new_v4(),
            participant: "alice".into(), track: "camera".into(),
        };
        let size = NonZeroU32::new(8).zip(NonZeroU32::new(6)).unwrap();
        let mut camera = crate::media::frame_block::camera(continuum_frame::SourceId(1), size, 2).unwrap();
        let mut show = |seq, y| {
            let frame = MediaFrame::from_planes(camera.shoot(seq, y).unwrap(), source.call, &source.track);
            let kept = source.clone();
            let shared = compute.clone();
            buffer.observe(kept, frame, shared, None, "", seq);
            let percept = buffer.current_percepts(source.room, &compute).pop().unwrap();
            let item = MediaPerceptionSource::make_item(&percept).unwrap();
            assert!(percept.thumbnail.is_none() && percept.description.is_none());
            (percept.observation.unwrap().surface().id, item)
        };
        let (dark, a) = show(1, 16);
        let (bright, b) = show(2, 235);
        assert_ne!(dark, bright);
        assert_eq!(a.key, b.key);
        assert_eq!(a.content, b.content);
        assert_eq!(a.metadata, b.metadata);
        assert_eq!(a.pointer, b.pointer);
        assert!(!a.content.contains("seeing"));
        assert!(a.content.contains("activity/open kind=camera channel=camera"));
    }
    // what this catches: a resolved percept becomes one "[seeing …] <desc>" item keyed by
    // participant with a summary and a pointer; wrong persona gets nothing. The core
    // deliver contract.
    #[tokio::test]
    async fn delivers_resolved_percepts_as_levelled_grounding() {
        let pid = Uuid::new_v4();
        let (src, _compute) = source_with_resolved_alice(pid).await;
        let ctx = RagContext::for_persona_in_room(pid, 0, Uuid::from_u128(11));

        let d = src.deliver(&ctx).await;
        assert_eq!(d.items.len(), 1, "one resolved participant → one item");
        assert!(
            d.items[0].content.contains("seeing"),
            "grounds who is seen: {}",
            d.items[0].content
        );
        assert_eq!(d.items[0].key, format!("{}/camera", Uuid::from_u128(12)));
        assert!(src
            .deliver(&RagContext::for_persona(pid, 0))
            .await
            .items
            .is_empty());
        assert!(src
            .deliver(&RagContext::for_persona_in_room(pid, 0, Uuid::new_v4()))
            .await
            .items
            .is_empty());
        assert!(d.items[0]
            .summary
            .as_deref()
            .is_some_and(|s| s.contains("visible on the call")));
        assert!(d.items[0]
            .pointer
            .as_deref()
            .is_some_and(|p| p.contains("perception/look")));
        assert!(d.tokens_used > 0);
        assert!(!d.truncated, "room-as-now, never paginated");

        // Cross-persona → empty (defense in depth).
        let other = RagContext::for_persona_in_room(Uuid::new_v4(), 0, Uuid::from_u128(11));
        assert!(src.deliver(&other).await.items.is_empty());
    }

    // what this catches: NON-BLOCKING — a participant whose cells haven't resolved yet is
    // simply ABSENT from the delivery (the turn never waits on them).
    #[tokio::test]
    async fn unresolved_participants_are_absent_not_awaited() {
        let compute = Arc::new(SharedCompute::new());
        let buffer = Arc::new(PerceptionBuffer::new(AMBIENT));
        let pid = Uuid::new_v4();
        // Store a frame WITHOUT warming its cells → nothing resolved.
        let frame = MediaFrame::from_bytes(png(20, 20));
        buffer.observe(
            crate::media::VideoSource {
                room: uuid::Uuid::from_u128(11),
                call: uuid::Uuid::from_u128(12),
                participant: "bob-peer".into(),
                track: "camera".into(),
            },
            frame,
            compute.clone(),
            Some(Arc::new(StubDescriber)),
            "image/png",
            0,
        );
        // (observe spawns a warm task, but we don't await it — read immediately.)
        let src = MediaPerceptionSource::new(pid, buffer, compute);
        let ctx = RagContext::for_persona_in_room(pid, 0, Uuid::from_u128(11));
        let d = src.deliver(&ctx).await;
        assert!(
            d.items.is_empty(),
            "unresolved participant is absent this tick, not awaited"
        );
    }
}
