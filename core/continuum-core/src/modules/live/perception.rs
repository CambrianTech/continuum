//! A bridge publishes a wake when a batch becomes nonempty. JPEGs stay in
//! native memory. The worker detaches the batch before looking up any viewer.
use super::VoiceState;
use crate::media::frame_block::Close;
use crate::media::perception_ingest::{
    install_sink, FrameIngest, IngestFrame, InstallError, TrackClosed, VideoUpdate,
};
use continuum_base::time::EpochMs;
use continuum_flow::dataflow::{Publisher, Snapshot, TopicName};
use continuum_flow::Qos;
use continuum_sage::component::{node, Component, Ctx, Key, Owner, Source, Wiring};
use parking_lot::Mutex;
use std::collections::HashMap;
use std::sync::{Arc, Weak};

const READY: TopicName = TopicName("live/perception/ready");

#[derive(Default)]
struct Batch {
    latest: HashMap<(uuid::Uuid, Arc<str>), IngestFrame>,
    closed: Vec<Closed>,
    superseded: usize,
}

/// One track's close since the batch was last taken.
struct Closed {
    call: uuid::Uuid,
    track: Arc<str>,
    /// The opening the closed track read, and what its close did to the publication's luma ring.
    of: TrackClosed,
    /// What the close did to the frame queued here when it arrived.
    queued: Close,
}

impl Batch {
    fn offer(&mut self, frame: IngestFrame) -> bool {
        let wake = self.latest.is_empty() && self.closed.is_empty();
        let key = (frame.call_id, frame.track_sid.clone());
        match frame.update {
            // Only a queued frame of the opening that closed is withdrawn: a replaced forwarder's close, or an
            // old connection's, can arrive after its replacement's first frame.
            VideoUpdate::Closed(of) => {
                let queued = of.opening.closes(self.latest.get(&key).map(|held| held.update.opening()));
                if queued == Close::Ended {
                    self.latest.remove(&key);
                }
                self.closed.push(Closed { call: key.0, track: key.1, of, queued });
            }
            VideoUpdate::Planes(_) => {
                if self.latest.insert(key, frame).is_some() {
                    self.superseded += 1;
                }
            }
        }
        wake
    }
}

struct Pending {
    voice: Weak<VoiceState>,
    frames: Mutex<Batch>,
}

#[derive(Debug, thiserror::Error)]
#[error("live perception initialization failed: {0}")]
pub(super) struct ConnectError(#[from] InstallError);

impl From<ConnectError> for String {
    fn from(error: ConnectError) -> Self {
        error.to_string()
    }
}

pub(super) fn connect(voice: &Arc<VoiceState>) -> Result<(), ConnectError> {
    let wake = Mutex::new(
        Source::<Pending>::on(node(), READY, Key::ONE, "live-bridge")
            .map_err(|_| InstallError::ProducerTaken)?,
    );
    let pending = Arc::new(Pending {
        voice: Arc::downgrade(voice),
        frames: Mutex::default(),
    });
    // A frame, a voice or recent luma is handed to a reader only while the reader is in its activity: a resident by her
    // memberships, whether or not anyone called; anyone else by the call they joined.
    let calls = Arc::downgrade(voice);
    crate::media::install_audience(move |call, viewer| {
        crate::persona::senses::of(viewer).is_some_and(|hers| hers.is_in(call)) || calls.upgrade().is_some_and(|state| {
            state
                .voice_service
                .with_video_audience(call, std::time::Instant::now(), |audience| audience.viewers.contains(&viewer))
                == Some(true)
        })
    });
    install_sink(move |frame| {
        // Only the empty-to-nonempty transition schedules work. A frame arriving
        // after take() gets its own wake even while fan-out is still running.
        let first = pending.frames.lock().offer(frame);
        if first {
            wake.lock().say_shared(Arc::clone(&pending));
        }
    })?;
    Ok(())
}

/// Node-level ingress evidence. No media, room or participant identity crosses this topic.
/// Fan-out says nothing about which frames a mind chose to attend to.
pub const DELIVERY: TopicName = TopicName("live/perception/delivery");

#[derive(Debug, PartialEq)]
pub struct Delivery {
    pub views: usize,
    pub superseded: usize,
    pub outcome: Outcome,
}

#[derive(Debug, PartialEq)]
pub enum Outcome {
    VoiceGone,
    Offered { views_with_viewers: usize },
}

pub fn start_on(owner: &mut Owner) {
    match owner.bus().publisher(DELIVERY, Key::ONE) {
        Ok(delivery) => {
            owner.start(Perception {
                ingest: None,
                delivery,
            });
        }
        Err(taken) => continuum_base::probe!(
            class = "live.perception.conflict",
            topic = taken.0 .0,
            "perception delivery already has an owner"
        ),
    }
}

struct Perception {
    ingest: Option<FrameIngest>,
    delivery: Publisher<Delivery>,
}
impl Component for Perception {
    type Input = Snapshot<Pending>;
    const NAME: &'static str = "live-perception";
    const QOS: Qos = Qos::Interactive;

    fn wire(&self, wiring: &mut Wiring<'_, Self>) {
        wiring.watch::<Pending>(READY, Key::ONE);
    }

    async fn handle(&mut self, input: Self::Input, ctx: &mut Ctx<Self>) {
        let pending = input.value;
        let batch = std::mem::take(&mut *pending.frames.lock());
        // A close ends what each viewer still shows of the opening it names, and nothing of a later one. A
        // re-open in the same batch starts fresh. A close that arrived after the publication's next opening was
        // showing anywhere (its luma ring, the frame queued here, a viewer) is said here, once for the track.
        for closed in &batch.closed {
            let viewers = crate::media::perception_registry().close_track(closed.call, &closed.track, closed.of.opening);
            if closed.of.luma.max(closed.queued).max(viewers) == Close::Stale {
                continuum_base::probe!(
                    class = "live.perception.close_stale",
                    call_id = %closed.call,
                    track_sid = &*closed.track,
                    opening = u64::from(closed.of.opening),
                    luma_ring = ?closed.of.luma,
                    queued = ?closed.queued,
                    viewers = ?viewers,
                    "a track closed after the publication's next opening was showing; nothing of that one is ended"
                );
            }
        }
        let views = batch.latest.len();
        if views == 0 {
            return;
        }
        let superseded = batch.superseded;
        let outcome = self.deliver(&pending, batch);
        ctx.publish(
            &mut self.delivery,
            Delivery {
                views,
                superseded,
                outcome,
            },
        );
    }
}

impl Perception {
    fn deliver(&mut self, pending: &Pending, batch: Batch) -> Outcome {
        let Some(state) = pending.voice.upgrade() else {
            return Outcome::VoiceGone;
        };
        // The camera belongs to the call. A caption worker can join later.
        if self.ingest.is_none() {
            self.ingest = state.executor.cloned().map(|executor| {
                FrameIngest::new(Arc::new(
                    crate::cognition::vision_describe::VisionDescribeFramer::new(executor),
                ))
            });
        }
        let camera = FrameIngest::default();
        let ingest = match &self.ingest {
            Some(with_descriptions) => with_descriptions,
            None => &camera,
        };
        let mut views_with_viewers = 0;
        for frame in batch.latest.into_values() {
            let VideoUpdate::Planes(lease) = frame.update else {
                continue;
            };
            let image = crate::media::MediaFrame::from_planes(lease, frame.call_id, &frame.track_sid);
            let delivered = state.voice_service.with_video_audience(frame.call_id, frame.received, |audience| {
            let viewers = &audience.viewers;
            if viewers.is_empty() {
                return false;
            }
            continuum_base::probe!(
                class = "live.perception.admitted",
                call_id = %frame.call_id,
                track_sid = frame.track_sid.as_ref(),
                speaker = frame.speaker_id.as_ref(),
                received_at_ms = frame.received_at_ms,
                admission_delay_ms = EpochMs::now().millis().saturating_sub(frame.received_at_ms),
                viewers = viewers.len() as u64,
                "bridge receipt to perception fan-out (not remote capture latency)"
            );

            ingest.fan_out(
                crate::media::VideoSource {
                    room: audience.room,
                    call: audience.call,
                    participant: frame.speaker_id,
                    track: frame.track_sid,
                },
                viewers,
                image,
                // what a describer is handed for a call frame: the thumbnail made from its planes
                "image/png",
                frame.received_at_ms,
            );
            true
            });
            if delivered == Some(true) {
                views_with_viewers += 1;
            }
        }
        Outcome::Offered { views_with_viewers }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    thread_local! {
        /// The camera a test's frames are shot on, one per test thread. Six slots: a test holds four frames
        /// at once (three views and the batch after them) while one more is written.
        static CAMERA: std::cell::RefCell<crate::media::frame_block::Camera> = {
            let size = std::num::NonZeroU32::new(8).zip(std::num::NonZeroU32::new(6)).unwrap();
            std::cell::RefCell::new(
                crate::media::frame_block::camera(continuum_frame::SourceId(1), size, 6).unwrap(),
            )
        };
    }

    fn frame(call: uuid::Uuid, speaker: &str, n: u64) -> IngestFrame {
        IngestFrame {
            received_at_ms: n,
            received: std::time::Instant::now(),
            call_id: call,
            speaker_id: speaker.into(),
            track_sid: speaker.into(),
            update: VideoUpdate::Planes(CAMERA.with_borrow_mut(|camera| camera.shoot(n, 0).unwrap())),
        }
    }

    #[test]
    fn a_busy_camera_cannot_queue_history_or_replace_other_views() {
        let mut b = Batch::default();
        assert!(b.offer(frame(uuid::Uuid::from_u128(1), "a", 0)));
        assert!(!b.offer(frame(uuid::Uuid::from_u128(1), "b", 1)));
        assert!(!b.offer(frame(uuid::Uuid::from_u128(2), "a", 2)));
        for i in 1..1001 {
            assert!(!b.offer(frame(uuid::Uuid::from_u128(1), "a", i)));
        }
        let held = std::mem::take(&mut b);
        assert!(b.offer(frame(uuid::Uuid::from_u128(1), "a", 1001)));
        assert_eq!(held.latest.len(), 3);
        assert_eq!(held.superseded, 1000);
        assert!(
            matches!(&held.latest[&(uuid::Uuid::from_u128(1), "a".into())].update, VideoUpdate::Planes(lease) if lease.frame().desc.id.seq == continuum_frame::CaptureSeq(1000))
        );
        assert_eq!(
            held.latest[&(uuid::Uuid::from_u128(1), "b".into())].received_at_ms,
            1
        );
        assert_eq!(
            held.latest[&(uuid::Uuid::from_u128(2), "a".into())].received_at_ms,
            2
        );
    }

    #[test]
    // what this catches: closure wakes the worker and invalidates just that publication.
    fn closing_only_one_track_preserves_other_views_and_wakes_for_an_empty_batch() {
        let mut b = Batch::default();
        let opening = CAMERA.with_borrow(|camera| camera.opening());
        let close = || IngestFrame {
            update: VideoUpdate::Closed(TrackClosed { opening, luma: Close::Unshown }),
            ..frame(uuid::Uuid::from_u128(1), "a", 2)
        };
        assert!(b.offer(frame(uuid::Uuid::from_u128(1), "a", 0)));
        assert!(!b.offer(frame(uuid::Uuid::from_u128(1), "b", 1)));
        assert!(!b.offer(close()));
        assert_eq!(b.latest.len(), 1);
        assert_eq!(b.closed.len(), 1);
        let mut b = Batch::default();
        assert!(b.offer(close()));
        assert!(!b.offer(frame(uuid::Uuid::from_u128(1), "a", 3)));
        assert_eq!(b.closed.len(), 1);
        assert_eq!(b.latest.len(), 1);
    }

    #[test]
    // what this catches: a close that names no opening (regression for Fable's review of #6560, d09e2844). A
    // replaced forwarder's close, or an old connection's, arrives after its replacement's first frame: that
    // frame stays queued and the close is known as stale; the close of the opening that is queued withdraws
    // it. The second camera is the same wire binding as the first, so only the opening tells them apart.
    fn a_close_withdraws_only_a_queued_frame_of_the_opening_it_names() {
        let call = uuid::Uuid::from_u128(1);
        // each close is its own capture: the camera refuses a frame it has already given back
        let close = |opening, n| IngestFrame {
            update: VideoUpdate::Closed(TrackClosed { opening, luma: Close::Unshown }),
            ..frame(call, "a", n)
        };
        let size = std::num::NonZeroU32::new(8).zip(std::num::NonZeroU32::new(6)).unwrap();
        let replaced = crate::media::frame_block::camera(continuum_frame::SourceId(1), size, 1).unwrap().opening();
        let shown = frame(call, "a", 1);
        let now = shown.update.opening();
        let mut b = Batch::default();
        assert!(b.offer(shown));
        assert!(!b.offer(close(replaced, 2)));
        assert_eq!(b.latest.len(), 1, "the replacement's frame stays queued");
        assert!(!b.offer(close(now, 3)));
        assert!(b.latest.is_empty());
        assert_eq!(b.closed.iter().map(|closed| closed.queued).collect::<Vec<_>>(), [Close::Stale, Close::Ended]);
    }

    #[test]
    // what this catches: two tracks from the same speaker must not coalesce.
    fn screen_and_camera_from_one_speaker_coexist() {
        let mut batch = Batch::default();
        let mut screen = frame(uuid::Uuid::from_u128(1), "a", 2);
        screen.track_sid = "screen".into();
        assert!(batch.offer(frame(uuid::Uuid::from_u128(1), "a", 1)));
        assert!(!batch.offer(screen));
        assert!(!batch.offer(frame(uuid::Uuid::from_u128(1), "a", 3)));
        assert_eq!(batch.latest.len(), 2);
        assert_eq!(batch.superseded, 1);
        let screen = &batch.latest[&(uuid::Uuid::from_u128(1), "screen".into())];
        assert_eq!(screen.speaker_id.as_ref(), "a");
        assert_eq!(screen.received_at_ms, 2);
    }

    #[tokio::test]
    async fn node_worker_drains_two_distinct_wakes_without_a_live_voice_or_a_timer() {
        use continuum_flow::dataflow::OwnerId;
        use continuum_sage::component::Bus;
        let mut owner = Owner::with_bus(Arc::new(Bus::new()), OwnerId(uuid::Uuid::new_v4()), 1);
        start_on(&mut owner);
        let mut seen = owner.bus().reader::<Delivery>(DELIVERY, Key::ONE);
        let mut source = Source::<Pending>::on(owner.bus(), READY, Key::ONE, "bridge-test")
            .expect("test: unique writer");
        let pending = Arc::new(Pending {
            voice: Weak::new(),
            frames: Mutex::default(),
        });
        for i in 1..=2 {
            assert!(pending
                .frames
                .lock()
                .offer(frame(uuid::Uuid::from_u128(1), "b", i)));
            assert!(!pending
                .frames
                .lock()
                .offer(frame(uuid::Uuid::from_u128(1), "b", i + 1)));
            source.say_shared(Arc::clone(&pending));
            let receipt = seen.changed().await.expect("test: worker still owned");
            assert_eq!(
                *receipt.value,
                Delivery {
                    views: 1,
                    superseded: 1,
                    outcome: Outcome::VoiceGone
                }
            );
            assert_eq!(receipt.provenance.by.seq, i);
            assert!(!receipt.provenance.from.is_empty());
        }
    }
}
