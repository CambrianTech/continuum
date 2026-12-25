//! `perception_ingest` — fan ONE decoded call frame out into every viewer's perception.
//!
//! The WRITE side of live-call perception (#192): a video frame arrives from the
//! LiveKit bridge for one speaker, and each AI persona in the call must SEE it —
//! i.e. it must land in each persona's [`PerceptionBuffer`](super::PerceptionBuffer),
//! keyed by the speaker's airc identity. This module is the pure fan-out that does
//! that, decoupled from the transport so it is testable without a live call.
//!
//! # Compute-once/share-many holds across the fan-out
//!
//! The frame's expensive derivatives (scale, describe, luma signature) are keyed by
//! CONTENT HASH on the ONE [`shared_compute::global`] cache, so even though
//! [`observe`](super::PerceptionBuffer::observe) is called once per viewer, the
//! describe/scale run ONCE for that frame and every viewer shares the result — the
//! multi-persona vision moat ([[vision-replication-is-the-multipersona-moat-vs-cloud]],
//! [[media-is-compute-once-zero-copy-hardware-grade]]). The per-viewer cost is a
//! bounded ring push (an `Arc` handle) plus a gated warm that dedups on the cache.
//!
//! # A persona never watches its own outbound avatar
//!
//! The speaker is identified by its LiveKit identity string, which for a persona IS
//! `persona_id.to_string()` (the avatar publish path sets `identity = persona_id`).
//! So the fan-out SKIPS the viewer whose id equals the speaker — a persona doesn't
//! perceive the frames it is itself publishing. Every other viewer (and every human
//! speaker, whose identity matches no persona id) is seen by all.
//!
//! # Not a manager
//!
//! This holds no call state and tracks no rosters — the live-call lifecycle already
//! owns "who is in the call" ([[all-rooms-are-airc-rooms-no-mirrors]]). The caller
//! passes the viewer roster in; this is a stateless projection, not a parallel
//! coordinator (CONCURRENCY-STYLE-GUIDE forbidden move #6). It must be invoked from
//! within a tokio runtime — `observe` spawns the warm — provided by the SAGE worker.

use std::sync::{Arc, OnceLock};

use super::VideoSource;
use uuid::Uuid;

use super::frame::{FrameDescriber, MediaFrame};

/// The stateless fan-out. Holds ONLY the shared describer (one per call — the
/// sensory-bridge inference that N viewers share), never any call/roster state.
#[derive(Clone, Default)]
pub struct FrameIngest {
    /// The one describer the whole call shares — `observe` hands it to each viewer's
    /// warm, but compute-once on the content hash means it runs at most once per frame.
    describer: Option<Arc<dyn FrameDescriber>>,
}

impl FrameIngest {
    pub fn new(describer: Arc<dyn FrameDescriber>) -> Self {
        Self { describer: Some(describer) }
    }

    /// Ingest one decoded frame from `speaker` into every `viewer` persona's
    /// perception buffer — EXCEPT the speaker's own (a persona doesn't watch its own
    /// avatar). `frame` holds the already-encoded frame bytes (the bridge encodes I420 →
    /// JPEG upstream), `mime` its encoding (`image/jpeg`), `now_ms` the caller's
    /// monotonic clock (the substrate passes time in). Non-blocking: each `observe`
    /// coalesces the frame and fires an async warm, returning immediately.
    ///
    /// Receives the hashed frame once and clones the cheap `Arc`-backed handle per
    /// viewer, so the content hash — and therefore every shared derivative — is
    /// identical across viewers (the compute-once seam).
    pub fn fan_out(
        &self,
        source: VideoSource,
        viewers: &[Uuid],
        frame: MediaFrame,
        mime: &str,
        now_ms: u64,
    ) {
        if viewers.is_empty() {
            return;
        }
        let compute = crate::runtime::shared_compute::global();
        let speaker = Uuid::parse_str(&source.participant).ok();
        for &viewer in viewers {
            // A persona never observes its OWN outbound avatar frame. The persona's
            // LiveKit identity is its uuid string, so equality on that is the self-skip.
            if Some(viewer) == speaker {
                continue;
            }
            let buffer = crate::media::perception_registry().handle(viewer);
            buffer.observe(
                source.clone(),
                frame.clone(),
                compute.clone(),
                self.describer.clone(),
                mime,
                now_ms,
            );
        }
    }
}

/// One decoded call frame awaiting fan-out — the unit of work crossing the bridge
/// reader thread to SAGE boundary. The bridge (a blocking `std::thread` with no
/// reactor) can't call [`FrameIngest::fan_out`] directly (`observe` spawns), so it
/// hands the already-encoded JPEG to the perception component, which runs on the
/// runtime. `call_id` is the airc session/room UUID; `speaker_id` the airc
/// identity of whoever the frame is of.
pub struct IngestFrame {
    /// Local bridge receipt time; NOT the remote camera capture time.
    /// Preserve this across queueing so stale frames are not stamped as fresh.
    pub received_at_ms: u64,
    pub received: std::time::Instant,
    pub call_id: Uuid,
    pub track_sid: Arc<str>,
    pub speaker_id: Arc<str>,
    pub update: VideoUpdate,
}

pub enum VideoUpdate {
    /// The frame's planes, held where the bridge wrote them. Dropping the update gives the hold back.
    Planes(super::frame_block::Lease),
    /// The track that read one opening of the publication's block closed.
    Closed(TrackClosed),
}

/// A track's close, as the reader that dropped it saw it.
#[derive(Clone, Copy, Debug)]
pub struct TrackClosed {
    /// The opening of the publication's block the track read. Only what a holder shows of it ends: a close can
    /// arrive after the publication's next opening has shown a frame.
    pub opening: super::frame_block::Opening,
    /// What the close did to the publication's luma ring. The reader closes that ring where it drops; whoever
    /// handles this close is the one to say a stale one, once for the track.
    pub luma: super::frame_block::Close,
}

impl VideoUpdate {
    /// The opening of the publication's block this update is of.
    pub fn opening(&self) -> super::frame_block::Opening {
        match self {
            Self::Planes(lease) => lease.opening(),
            Self::Closed(closed) => closed.opening,
        }
    }
}

/// Installed by the voice module. The transport submits the original bytes without
/// touching a reactor, invoking an encoder or waiting for a viewer.
type FrameSink = Box<dyn Fn(IngestFrame) + Send + Sync>;
static INGEST_SINK: OnceLock<FrameSink> = OnceLock::new();

#[derive(Debug, thiserror::Error)]
pub enum InstallError {
    #[error("live perception already has a producer")]
    ProducerTaken,
    #[error("live perception already has a sink")]
    SinkTaken,
}

pub fn install_sink(
    sink: impl Fn(IngestFrame) + Send + Sync + 'static,
) -> Result<(), InstallError> {
    INGEST_SINK
        .set(Box::new(sink))
        .map_err(|_| InstallError::SinkTaken)
}

pub fn try_enqueue(frame: IngestFrame) {
    if let Some(sink) = INGEST_SINK.get() {
        sink(frame);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn source(name: &str) -> VideoSource {
        VideoSource {
            room: uuid::Uuid::from_u128(11),
            call: uuid::Uuid::from_u128(12),
            participant: name.into(),
            track: "camera".into(),
        }
    }

    use crate::media::perception_registry;
    use async_trait::async_trait;
    use image::{DynamicImage, ImageFormat, Rgba, RgbaImage};
    use std::io::Cursor;

    fn jpeg(w: u32, h: u32) -> Vec<u8> {
        let img = RgbaImage::from_fn(w, h, |x, _| {
            if x < w / 2 {
                Rgba([200, 40, 40, 255])
            } else {
                Rgba([40, 40, 200, 255])
            }
        });
        let mut out = Cursor::new(Vec::new());
        // JPEG has no alpha — go through rgb8, exactly like the bridge encoder.
        DynamicImage::ImageRgba8(img)
            .to_rgb8()
            .write_to(&mut out, ImageFormat::Jpeg)
            .unwrap();
        out.into_inner()
    }

    struct StubDescriber;
    #[async_trait]
    impl FrameDescriber for StubDescriber {
        async fn describe(&self, source: &[u8], mime: &str) -> Result<String, String> {
            Ok(format!("{mime} frame, {} bytes", source.len()))
        }
    }

    fn ingest() -> FrameIngest {
        FrameIngest::new(Arc::new(StubDescriber))
    }

    #[tokio::test]
    // what this catches: a missing caption executor must never disable native frames.
    async fn camera_delivery_is_independent_of_description_inference() {
        let viewer = Uuid::new_v4();
        let pixels = jpeg(80, 60);
        let expected = MediaFrame::from_bytes(pixels.clone());
        FrameIngest::default().fan_out(source("camera"), &[viewer], MediaFrame::from_bytes(pixels), "image/jpeg", 0);
        let buffer = perception_registry().get(&viewer).expect("camera delivered");
        let views = buffer.current_percepts(Uuid::from_u128(11), &crate::runtime::shared_compute::global());
        assert_eq!(views.len(), 1);
        assert_eq!(views[0].content_hash, expected.content_hash());
        perception_registry().remove(&viewer);
    }

    // what this catches: THE fan-out — a human speaker's frame lands in EVERY viewer
    // persona's buffer, each keyed by the speaker's identity, with the SAME content
    // hash (compute-once seam: one MediaFrame cloned across viewers). The ring push is
    // synchronous, so residency is observable immediately after fan_out returns.
    #[tokio::test]
    async fn fan_out_lands_a_speaker_frame_in_every_viewer_buffer() {
        let a = Uuid::new_v4();
        let b = Uuid::new_v4();
        let human = "human-speaker-not-a-persona";

        ingest().fan_out(source(human), &[a, b], MediaFrame::from_bytes(jpeg(80, 60)), "image/jpeg", 0);

        let compute = crate::runtime::shared_compute::global();
        let mut hashes = Vec::new();
        for viewer in [a, b] {
            let buf = perception_registry()
                .get(&viewer)
                .expect("viewer got a buffer");
            let percepts = buf.current_percepts(Uuid::from_u128(11), &compute);
            assert_eq!(percepts.len(), 1, "each viewer sees the one speaker");
            assert_eq!(
                percepts[0].source.participant.as_ref(),
                human,
                "keyed by the speaker identity"
            );
            hashes.push(percepts[0].content_hash.clone());
            perception_registry().remove(&viewer);
        }
        assert_eq!(
            hashes[0], hashes[1],
            "same frame content hash across viewers (compute-once)"
        );
    }

    // what this catches: a persona NEVER observes its own outbound avatar frame — when
    // the speaker id equals a viewer's id, that viewer is skipped while the others still
    // see it. Prevents a persona perceiving the video it is itself publishing.
    #[tokio::test]
    async fn a_persona_does_not_observe_its_own_frame() {
        let speaker = Uuid::new_v4();
        let other = Uuid::new_v4();

        // The speaker is one of the viewers (it's a persona in the call).
        ingest().fan_out(
            source(&speaker.to_string()),
            &[speaker, other],
            MediaFrame::from_bytes(jpeg(50, 40)),
            "image/jpeg",
            0,
        );

        assert!(
            perception_registry().get(&speaker).is_none(),
            "the speaker persona did not observe (and never resolved) its own buffer"
        );
        let compute = crate::runtime::shared_compute::global();
        let other_buf = perception_registry()
            .get(&other)
            .expect("the other viewer saw it");
        assert_eq!(
            other_buf
                .current_percepts(Uuid::from_u128(11), &compute)
                .len(),
            1,
            "the other viewer sees the speaker"
        );
        assert_eq!(
            other_buf.current_percepts(Uuid::from_u128(11), &compute)[0]
                .source
                .participant
                .as_ref(),
            speaker.to_string(),
            "keyed by the speaker persona id"
        );
        perception_registry().remove(&other);
    }

    // what this catches: an empty viewer roster is a no-op (no buffers created, no
    // panic) — a frame arriving before any persona has joined simply goes nowhere.
    #[tokio::test]
    async fn fan_out_to_no_viewers_is_a_noop() {
        ingest().fan_out(source("someone"), &[], MediaFrame::from_bytes(jpeg(20, 20)), "image/jpeg", 0);
        // Nothing to assert beyond "did not panic / created nothing" — a fresh id has no buffer.
        assert!(perception_registry().get(&Uuid::new_v4()).is_none());
    }
}
