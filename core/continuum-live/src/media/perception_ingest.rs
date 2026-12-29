//! Fan out a native camera surface only to the viewers offered by its owner.
//! The ring holds a shared lease. The producer supplies peripheral luma and a
//! later look asks for a derivative. Delivery itself starts no derivative work.

use std::sync::{Arc, OnceLock};
use super::{frame::MediaFrame, frame_block::Lease, VideoSource};
use uuid::Uuid;

fn viewers_of<'a>(source: &VideoSource, viewers: &'a [Uuid]) -> impl Iterator<Item = Uuid> + 'a {
    let speaker = Uuid::parse_str(&source.participant).ok();
    viewers.iter().copied().filter(move |id| Some(*id) != speaker)
}

/// A viewer receives the original lease, never a rasterized or encoded copy.
/// A publication with no other viewer need not even construct a frame key.
pub fn publish_planes(source: &VideoSource, viewers: &[Uuid], lease: Lease) {
    let mut recipients = viewers_of(source, viewers).peekable();
    if recipients.peek().is_none() {
        return;
    }
    let (opening, id) = (lease.opening(), lease.frame().desc.id);
    let frame = MediaFrame::from_planes(lease, source.call, &source.track);
    let registry = crate::media::perception_registry();
    for viewer in recipients {
        registry.handle(viewer).retain_frame(source.clone(), frame.clone());
    }
    super::luma_ring::rings().delivered(&super::rings::Publication { activity: source.call, channel: Arc::clone(&source.track) }, opening, id);
}

/// An update crossing from the bridge reader to the SAGE perception worker.
/// A surface stays in the producer's planes until its last lease is released.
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

    use super::super::frame::FrameDescriber;

    /// Still-image fixtures exercise the separate encoded image consumer.
    struct Still {
        source: VideoSource,
        jpeg: MediaFrame,
        describer: Option<Arc<dyn FrameDescriber>>,
    }

    impl Still {
        fn of(source: VideoSource, jpeg: Vec<u8>) -> Self {
            Self { source, jpeg: MediaFrame::from_bytes(jpeg), describer: Some(Arc::new(StubDescriber)) }
        }

        fn shown_to(&self, viewers: &[Uuid]) {
            for viewer in viewers_of(&self.source, viewers) {
                let Self { source, jpeg, describer } = self;
                let compute = crate::runtime::shared_compute::global();
                let (source, jpeg) = (VideoSource::clone(source), MediaFrame::clone(jpeg));
                perception_registry().handle(viewer).observe(source, jpeg, compute, describer.as_ref().map(Arc::clone), "image/jpeg", 0);
            }
        }
    }

    // The native path works with no runtime. Two minds receive the same plane
    // and one leaving cannot invalidate the other one's outstanding read.
    #[test]
    fn two_viewers_share_the_original_camera_plane() {
        use crate::media::{frame_block, perception_registry::audience, LookScope};
        use std::num::NonZeroU32;
        let (speaker, a, b) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
        let mut track = source(&speaker.to_string());
        track.call = Uuid::new_v4();
        let size = NonZeroU32::new(8).zip(NonZeroU32::new(6)).unwrap();
        let mut camera = frame_block::camera(continuum_frame::SourceId(1), size, 3).unwrap();
        let lease = camera.shoot(1, 87).unwrap();
        let original = lease.plane(0).unwrap().as_ptr();
        for viewer in [a, b] {
            audience::enters(track.call, viewer);
        }
        publish_planes(&track, &[speaker, a, b], lease);
        let registry = perception_registry();
        assert!(registry.get(&speaker).is_none());
        let read = |viewer| {
            let views = registry.get(&viewer).unwrap().observations(track.room, &LookScope::Track(track.clone()));
            assert_eq!(views.len(), 1);
            registry.acquire(viewer, track.room, &views[0]).unwrap()
        };
        let first = read(a);
        assert_eq!(first.plane(0).unwrap().as_ptr(), original);
        audience::leaves(track.call, a);
        registry.remove(&a);
        drop(first);
        let second = read(b);
        assert_eq!(second.plane(0).unwrap().as_ptr(), original);
        assert_eq!(second.plane(0).unwrap()[0], 87);
        audience::leaves(track.call, b);
        registry.remove(&b);
    }

    #[tokio::test]
    // what this catches: a missing caption executor must never disable native frames.
    async fn camera_delivery_is_independent_of_description_inference() {
        let viewer = Uuid::new_v4();
        let pixels = jpeg(80, 60);
        let expected = MediaFrame::from_bytes(pixels.clone());
        Still { describer: None, ..Still::of(source("camera"), pixels) }.shown_to(&[viewer]);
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

        Still::of(source(human), jpeg(80, 60)).shown_to(&[a, b]);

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
        Still::of(source(&speaker.to_string()), jpeg(50, 40)).shown_to(&[speaker, other]);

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
        Still::of(source("someone"), jpeg(20, 20)).shown_to(&[]);
        // Nothing to assert beyond "did not panic / created nothing" — a fresh id has no buffer.
        assert!(perception_registry().get(&Uuid::new_v4()).is_none());
    }
}
