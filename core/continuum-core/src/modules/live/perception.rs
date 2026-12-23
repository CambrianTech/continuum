//! A bridge publishes a wake when a batch becomes nonempty. JPEGs stay in
//! native memory. The worker detaches the batch before looking up any viewer.
use super::VoiceState;
use crate::media::perception_ingest::{
    install_sink, FrameIngest, IngestFrame, InstallError, VideoUpdate,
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
    latest: HashMap<(Arc<str>, Arc<str>), IngestFrame>,
    closed: std::collections::HashSet<(Arc<str>, Arc<str>)>,
    superseded: usize,
}

impl Batch {
    fn offer(&mut self, frame: IngestFrame) -> bool {
        let wake = self.latest.is_empty() && self.closed.is_empty();
        let key = (frame.call_id.clone(), frame.track_sid.clone());
        if matches!(&frame.update, VideoUpdate::Closed) {
            self.latest.remove(&key);
            self.closed.insert(key);
        } else if self.latest.insert(key, frame).is_some() {
            self.superseded += 1;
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
        // A close invalidates queued frames. A later re-open in the same batch starts fresh.
        for (call, track) in &batch.closed {
            if let Ok(id) = uuid::Uuid::parse_str(call) {
                crate::media::perception_registry().close_track(id, track);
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
            let VideoUpdate::Jpeg(jpeg) = frame.update else {
                continue;
            };
            let Some(audience) = state.voice_service.video_audience(&frame.call_id) else {
                continue;
            };
            let viewers = &audience.viewers;
            if viewers.is_empty() {
                continue;
            }
            continuum_base::probe!(
                class = "live.perception.admitted",
                call_id = frame.call_id.as_ref(),
                track_sid = frame.track_sid.as_ref(),
                speaker = frame.speaker_id.as_ref(),
                received_at_ms = frame.received_at_ms,
                admission_delay_ms = EpochMs::now().millis().saturating_sub(frame.received_at_ms),
                viewers = viewers.len() as u64,
                "bridge receipt to perception fan-out (not remote capture latency)"
            );
            views_with_viewers += 1;
            ingest.fan_out(
                crate::media::VideoSource {
                    room: audience.room,
                    call: audience.call,
                    participant: frame.speaker_id,
                    track: frame.track_sid,
                },
                viewers,
                jpeg,
                "image/jpeg",
                frame.received_at_ms,
            );
        }
        Outcome::Offered { views_with_viewers }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(call: &str, speaker: &str, n: u64) -> IngestFrame {
        IngestFrame {
            received_at_ms: n,
            call_id: call.into(),
            speaker_id: speaker.into(),
            track_sid: speaker.into(),
            update: VideoUpdate::Jpeg(n.to_le_bytes().to_vec()),
        }
    }

    #[test]
    fn a_busy_camera_cannot_queue_history_or_replace_other_views() {
        let mut b = Batch::default();
        assert!(b.offer(frame("standup", "a", 0)));
        assert!(!b.offer(frame("standup", "b", 1)));
        assert!(!b.offer(frame("review", "a", 2)));
        for i in 1..1001 {
            assert!(!b.offer(frame("standup", "a", i)));
        }
        let held = std::mem::take(&mut b);
        assert!(b.offer(frame("standup", "a", 1001)));
        assert_eq!(held.latest.len(), 3);
        assert_eq!(held.superseded, 1000);
        assert!(matches!(&held.latest[&("standup".into(), "a".into())].update, VideoUpdate::Jpeg(data) if data.as_slice() == 1000u64.to_le_bytes()));
        assert_eq!(
            held.latest[&("standup".into(), "b".into())].received_at_ms,
            1
        );
        assert_eq!(
            held.latest[&("review".into(), "a".into())].received_at_ms,
            2
        );
    }

    #[test]
    fn closing_only_one_track_preserves_other_views_and_wakes_for_an_empty_batch() {
        let mut b = Batch::default();
        let close = || IngestFrame {
            update: VideoUpdate::Closed,
            ..frame("call", "a", 2)
        };
        assert!(b.offer(frame("call", "a", 0)));
        assert!(!b.offer(frame("call", "b", 1)));
        assert!(!b.offer(close()));
        assert_eq!(b.latest.len(), 1);
        assert_eq!(b.closed.len(), 1);
        let mut b = Batch::default();
        assert!(b.offer(close()));
        assert!(!b.offer(frame("call", "a", 3)));
        assert_eq!(b.closed.len(), 1);
        assert_eq!(b.latest.len(), 1);
    }

    #[test]
    fn screen_and_camera_from_one_speaker_coexist() {
        let mut batch = Batch::default();
        let mut screen = frame("call", "a", 2);
        screen.track_sid = "screen".into();
        assert!(batch.offer(frame("call", "a", 1)));
        assert!(!batch.offer(screen));
        assert!(!batch.offer(frame("call", "a", 3)));
        assert_eq!(batch.latest.len(), 2);
        assert_eq!(batch.superseded, 1);
        let screen = &batch.latest[&("call".into(), "screen".into())];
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
            assert!(pending.frames.lock().offer(frame("a", "b", i)));
            assert!(!pending.frames.lock().offer(frame("a", "b", i + 1)));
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
