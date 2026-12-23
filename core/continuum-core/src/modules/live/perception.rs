//! A bridge publishes a wake when a batch becomes nonempty. JPEGs stay in
//! native memory. The worker detaches the batch before looking up any viewer.
use super::VoiceState;
use crate::media::perception_ingest::{install_sink, FrameIngest, IngestFrame, InstallError};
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
    latest: HashMap<(String, String), IngestFrame>,
    superseded: usize,
}

impl Batch {
    fn offer(&mut self, frame: IngestFrame) -> bool {
        let wake = self.latest.is_empty();
        let key = (frame.call_id.clone(), frame.speaker_id.clone());
        if self.latest.insert(key, frame).is_some() {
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
    ExecutorUnavailable,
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
        let ingest = match &mut self.ingest {
            Some(ingest) => ingest,
            slot @ None => {
                let Some(executor) = state.executor.cloned() else {
                    return Outcome::ExecutorUnavailable;
                };
                slot.insert(FrameIngest::new(Arc::new(
                    crate::cognition::vision_describe::VisionDescribeFramer::new(executor),
                )))
            }
        };
        let mut views_with_viewers = 0;
        for frame in batch.latest.into_values() {
            let viewers = state.voice_service.video_viewers(&frame.call_id);
            if viewers.is_empty() {
                continue;
            }
            continuum_base::probe!(
                class = "live.perception.admitted",
                call_id = frame.call_id.as_str(),
                speaker = frame.speaker_id.as_str(),
                received_at_ms = frame.received_at_ms,
                admission_delay_ms = EpochMs::now().millis().saturating_sub(frame.received_at_ms),
                viewers = viewers.len() as u64,
                "bridge receipt to perception fan-out (not remote capture latency)"
            );
            views_with_viewers += 1;
            ingest.fan_out(
                &frame.speaker_id,
                &viewers,
                frame.jpeg,
                &frame.mime,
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
            jpeg: n.to_le_bytes().to_vec(),
            mime: "image/jpeg".into(),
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
        assert_eq!(
            held.latest[&("standup".into(), "a".into())].jpeg,
            1000u64.to_le_bytes()
        );
        assert_eq!(
            held.latest[&("standup".into(), "b".into())].received_at_ms,
            1
        );
        assert_eq!(
            held.latest[&("review".into(), "a".into())].received_at_ms,
            2
        );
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
