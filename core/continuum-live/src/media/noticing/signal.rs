//! A notice carries no pixels. A waiting reader must still have the same
//! camera open under the same membership when it takes the notice.
use super::Noticed;
use crate::media::openings::{ChannelGrant, Openings};
use continuum_engine::inference::llamacpp_adapter::frames::delivery::Delivery;
use continuum_flow::dataflow::Reader;
use std::sync::Arc;
use uuid::Uuid;

#[derive(Clone)]
pub struct CameraSignal {
    viewer: Uuid,
    grant: ChannelGrant,
    event: Arc<Noticed>,
    opened: Reader<Openings>,
}

impl CameraSignal {
    fn grant(viewer: Uuid, event: &Noticed, opened: &Openings) -> Option<ChannelGrant> {
        let sample = &event.sample;
        let grant = opened.camera_at(&sample.of, sample.opening, sample.captured_at)?;
        (crate::media::perception_registry::attendance(sample.of.activity, viewer) == Some(grant.attendance)).then_some(grant)
    }

    /// Every additional viewpoint has its own opening, even in the same room.
    pub(in crate::media) fn view_grant(&self, observation: &crate::media::Observation) -> Option<ChannelGrant> {
        observation.grant_in(&self.opened.while_open()?.value)
    }

    /// A queued fit can outlive the selected camera even when the publication
    /// is still available to the rest of the activity.
    pub(in crate::media) fn restrict_view(&self, grant: ChannelGrant, permit: Delivery) -> Delivery {
        let signal = self.clone();
        permit.restricted(move || signal.keeps_view(grant))
    }

    fn keeps_view(&self, grant: ChannelGrant) -> bool {
        self.opened.while_open().is_some_and(|snapshot| {
            Self::grant(self.viewer, &self.event, &snapshot.value) == Some(self.grant)
                && snapshot.value.keeps_camera(grant)
        })
    }

    /// A live look may follow the notice or race the first full surface. Subscribe
    /// before looking, so a delivery between selection and suspension cannot be lost.
    /// Exact evidence uses observation_for(Exact) and never follows another frame.
    pub async fn live_view(&self) -> Option<crate::media::Observation> {
        use crate::media::{luma_ring, CameraMoment};
        let mut opened = self.opened.clone();
        loop {
            let sample = &self.current()?.sample;
            let mut delivered = luma_ring::rings().next_surface(&sample.of, sample.opening)?;
            if let Some(view) = self.observation_for(CameraMoment::Latest) {
                return (self.view_grant(&view) == Some(self.grant)).then_some(view);
            }
            tokio::select! {
                next = opened.changed() => { next.ok()?; }
                next = delivered.changed() => { next.ok()?; }
            }
        }
    }

    /// The consumer can keep a reader for exactly this uninterrupted choice.
    pub fn channel_grant(&self) -> ChannelGrant {
        self.grant
    }

    pub(crate) fn viewer(&self) -> Uuid {
        self.viewer
    }

    pub fn receive(viewer: Uuid, event: Arc<Noticed>, opened: &Reader<Openings>) -> Option<Self> {
        let grant = Self::grant(viewer, &event, &opened.while_open()?.value)?;
        Some(Self {
            viewer,
            event,
            grant,
            opened: opened.clone(),
        })
    }

    /// Close, replacement and rejoin invalidate outstanding signals. A
    /// consumer never substitutes a different camera or a newer capture.
    pub fn current(&self) -> Option<&Noticed> {
        let grant = Self::grant(self.viewer, &self.event, &self.opened.while_open()?.value)?;
        (grant == self.grant).then_some(self.event.as_ref())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media::{
        frame_block::camera,
        noticing::{Change, SampleRef},
        openings::{ChannelKind, Offered, Wanted, Wants, OPENED},
        perception_registry::audience,
        rings::Publication,
    };
    use continuum_flow::dataflow::{state, OwnerId, Provenance, RunId, StageId, StageIncarnation};
    use continuum_frame::{CaptureSeq, CaptureTime, Generation, SourceId};
    use std::num::NonZeroU32;

    // The request holds the choice, never the decoder slot. This checks the native
    // attachment up to dispatch. It does not invoke a projector or score a model.
    #[tokio::test]
    async fn two_native_notices_reach_the_same_resident_stream_without_changing_text() {
        use crate::media::{perception_registry, CameraMoment, ChosenView, VideoSource};
        use continuum_engine::ai::{ChatMessage, TextGenerationRequest};
        let viewer = Uuid::new_v4();
        let call = Uuid::new_v4();
        let room = Uuid::new_v4();
        let track = VideoSource {
            room,
            call,
            participant: "fixture".into(),
            track: "door".into(),
        };
        let size = NonZeroU32::new(8).zip(NonZeroU32::new(6)).unwrap();
        let mut cam = camera(SourceId(1), size, 3).unwrap();
        let channel = Offered {
            of: Publication {
                activity: call,
                channel: track.track.clone(),
            },
            opening: cam.opening(),
            kind: ChannelKind::Camera,
            newest: None,
        };
        let mut wants = Wants::of_mind("viewer".into());
        wants.members(&[room]);
        // Live attendance opens the camera without a tool call.
        let (mut owner, reader) = state(OPENED);
        let incarnation = StageIncarnation {
            stage: StageId::named("openings"),
            owner: OwnerId(viewer),
            epoch: 1,
        };
        audience::enters_call(call, viewer, room);
        assert!(wants.of(crate::media::openings::Attendance::room_only, [&channel]).0.is_empty(), "a call id cannot stand for her room");
        use crate::media::{luma_ring, rings::OpenedRing, frame_block::open_luma};
        use continuum_frame::LumaGeometry;
        use continuum_frame_block::luma::{AnnouncedLuma, LumaWriter, NewLumaRing};
        let pages = continuum_blocks::fixtures::Pages(continuum_blocks::TierKind::Ram);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("luma");
        let geometry = LumaGeometry {
            width: 4.try_into().unwrap(),
            height: 2.try_into().unwrap(),
            slots: 2.try_into().unwrap(),
        };
        let (source, generation) = (SourceId(1), Generation(1));
        let mut writer = LumaWriter::create(NewLumaRing { path: path.clone(), source, generation, geometry }).unwrap();
        let luma = open_luma(&pages, &AnnouncedLuma { path, source, generation, geometry }).unwrap();
        let rings = luma_ring::rings();
        rings.open(channel.of.clone(), OpenedRing { reader: luma, per_second: 5, opened_by: cam.opening(), clock: () });
        let channels = crate::media::channels::node();
        let asked = crate::media::channels::Asked::default();
        asked.says(viewer, &wants);
        assert!(asked.wanted(&channel.of, ChannelKind::Camera, Uuid::new_v4()));
        let opened = channels.opened(viewer, &mut wants);
        assert_eq!(opened.0.len(), 1);
        assert_eq!(opened.0[0].grant.room(), room);
        assert_eq!(opened.0[0].of.activity, call);
        owner.publish(
            opened,
            Provenance {
                by: RunId {
                    incarnation: incarnation.clone(),
                    seq: 1,
                },
                from: Vec::new(),
            },
        );

        let registry = perception_registry();
        let mut watch = crate::media::noticing::Watch::default();
        let mut previous: Option<CameraSignal> = None;
        for (seq, luma) in [(1, 16), (2, 220)] {
            let lease = cam.shoot(seq, luma).unwrap();
            let surface = lease.frame().desc;
            let original = lease.plane(0).unwrap().as_ptr();
            // The reduced luminance intentionally never changes. The full surfaces do.
            // Only a real publication, independent of the change detector, can wake this look.
            let entry = continuum_frame::LumaEntry {
                seq: surface.id.seq, captured_at: surface.captured_at, full_frame: true,
            };
            let note = writer.push(entry, |plane| plane.fill(80)).unwrap();
            assert!(rings.note(&channel.of, cam.opening(), note));
            let mut events = watch.look(rings).into_iter().filter(|e| e.sample.of == channel.of);
            let event = Arc::new(events.next().unwrap());
            assert!(events.next().is_none());
            assert_eq!(event.change, Change::Frame);
            assert_eq!(event.sample.seq, surface.id.seq);
            let signal = CameraSignal::receive(viewer, event.clone(), &reader).unwrap();
            let mut waiting = std::pin::pin!(signal.live_view());
            assert!(futures::poll!(waiting.as_mut()).is_pending());
            crate::media::perception_ingest::publish_planes(track.clone(), &[viewer], lease);
            assert!(matches!(futures::poll!(waiting.as_mut()), std::task::Poll::Ready(Some(view))
                if view.source().room == room && view.surface().id == surface.id));
            assert!(matches!(futures::poll!(std::pin::pin!(signal.live_view())),
                std::task::Poll::Ready(Some(_))));
            if let Some(old) = previous.take() {
                assert!(old.observation_for(CameraMoment::Exact).is_none());
                assert_eq!(
                    old.observation_for(CameraMoment::Latest)
                        .unwrap()
                        .surface()
                        .id,
                    surface.id
                );
            }
            let observation = signal.observation_for(CameraMoment::Exact).unwrap();
            {
                let held = registry.acquire(viewer, room, &observation).unwrap();
                let y = held.plane(0).unwrap();
                assert_eq!(y.as_ptr(), original);
                assert_eq!(y[0], luma);
            }
            let choice = ChosenView {
                moment: CameraMoment::Exact,
                observation,
                crop: continuum_frame::Region::WHOLE,
                size: crate::media::ViewSize::Requested(size.0, size.1),
            };
            let (cause, selection) = signal
                .select_views(vec![choice])
                .unwrap()
                .into_parts();
            assert_eq!(cause, event.id);
            let mut request =
                TextGenerationRequest::mint(vec![ChatMessage::text("user", "What changed?")]);
            request.persona_id = Some(viewer.to_string());
            request.room_id = Some(room.to_string());
            selection.pending().expect("unseen view").attach(&mut request, 0).unwrap();
            assert!(selection.clone().pending().is_some(), "attachment alone cannot retire a view");
            assert!(request.frames.is_some());
            assert!(
                matches!(&request.messages[0].content, continuum_engine::ai::MessageContent::Text(text) if text == "What changed?")
            );
            previous = Some(signal.clone());
        }
        audience::enters_call(call, viewer, Uuid::new_v4());
        assert!(previous.as_ref().unwrap().current().is_none(), "a moved call cannot keep its old room grant");
        audience::enters_call(call, viewer, room);
        let old = previous.unwrap();
        assert!(old.current().is_none(), "leaving and rejoining before a chooser tick still ends the grant");
        let next = channels.opened(viewer, &mut wants);
        assert_ne!(next.0[0].grant, old.channel_grant());
        owner.publish(next, Provenance {
            by: RunId { incarnation, seq: 2 },
            from: Vec::new(),
        });
        registry.remove(&viewer);
        let mut fresh = (*old.event).clone();
        fresh.id = Uuid::new_v4();
        fresh.sample.seq = CaptureSeq(fresh.sample.seq.0 + 1);
        fresh.sample.captured_at = CaptureTime(fresh.sample.captured_at.0 + 1);
        let signal = CameraSignal::receive(viewer, Arc::new(fresh), &reader).unwrap();
        let mut waiting = std::pin::pin!(signal.live_view());
        assert!(futures::poll!(waiting.as_mut()).is_pending());
        rings.close(&channel.of, cam.opening());
        assert!(matches!(futures::poll!(waiting.as_mut()), std::task::Poll::Ready(None)));
        audience::leaves(call, viewer);
    }

    #[test]
    fn queued_motion_cannot_follow_a_viewer_into_a_new_stay() {
        let viewer = Uuid::new_v4();
        let activity = Uuid::new_v4();
        let of = Publication {
            activity,
            channel: "door".into(),
        };
        let source = SourceId(1);
        let size = NonZeroU32::new(8).zip(NonZeroU32::new(6)).unwrap();
        let camera = camera(source, size, 2).unwrap();
        let opening = camera.opening();
        let channel = Offered {
            of: of.clone(),
            opening,
            kind: ChannelKind::Camera,
            newest: Some(CaptureTime(1)),
        };
        let event = Arc::new(Noticed {
            id: Uuid::new_v4(),
            happening: Uuid::new_v4(),
            missed: 0,
            change: Change::Settled,
            sample: SampleRef {
                of,
                opening,
                source,
                generation: Generation(1),
                seq: CaptureSeq(1),
                captured_at: CaptureTime(2),
                full_frame: false,
            },
        });
        let (mut owner, reader) = state(OPENED);
        let publish = |owner: &mut continuum_flow::dataflow::Publisher<Openings>, value, seq| {
            let incarnation = StageIncarnation {
                stage: StageId::named("openings"),
                owner: OwnerId(viewer),
                epoch: 1,
            };
            owner.publish(
                value,
                Provenance {
                    by: RunId { incarnation, seq },
                    from: Vec::new(),
                },
            );
        };
        let receive = || CameraSignal::receive(viewer, Arc::clone(&event), &reader);
        let mut wants = Wants::of_mind("viewer".into());
        wants.members(&[activity]);
        wants
            .open(activity, Wanted::Every(ChannelKind::Camera))
            .unwrap();
        let mut voice = wants.of(crate::media::openings::Attendance::room_only, [&channel]);
        voice.0[0].kind = ChannelKind::Voice;
        audience::enters(activity, viewer);
        assert!(receive().is_none());
        publish(&mut owner, voice, 1);
        assert!(receive().is_none());
        let other = Offered {
            of: Publication { activity, channel: "yard".into() },
            ..channel.clone()
        };
        let both = wants.of(crate::media::openings::Attendance::room_only, [&channel, &other]);
        assert!(both.camera_at(&other.of, opening, CaptureTime(1)).is_none());
        let view = both.camera_at(&other.of, opening, CaptureTime(2)).unwrap();
        publish(&mut owner, both, 2);
        let queued = receive().unwrap();
        let publication = continuum_engine::inference::llamacpp_adapter::frames::delivery::Binding::new(1);
        let other_reader = publication.permit(&1).unwrap();
        let projected = queued.restrict_view(view, other_reader.clone());
        assert!(projected.current());
        // Only the second camera disappears and returns. Neither the viewer's
        // membership nor the triggering camera changed during the queue wait.
        let only_trigger = wants.of(crate::media::openings::Attendance::room_only, [&channel]);
        assert!(!only_trigger.keeps_camera(view));
        publish(&mut owner, wants.of(crate::media::openings::Attendance::room_only, [&channel, &other]), 3);
        assert!(queued.current().is_some());
        assert!(!projected.current());
        assert!(other_reader.current());
        drop(publication);
        assert!(!other_reader.current());
        let every = Wanted::Every(ChannelKind::Camera);
        wants.close(activity, &every).unwrap();
        assert!(wants.of(crate::media::openings::Attendance::room_only, [&channel]).0.is_empty());
        wants.open(activity, every).unwrap();
        // A slow subscriber sees only the latest state. Even a repeated
        // timestamp and the same membership must not revive a queued signal.
        publish(&mut owner, wants.of(crate::media::openings::Attendance::room_only, [&channel]), 4);
        assert!(queued.current().is_none());
        let first = receive().unwrap();
        assert!(std::ptr::eq(first.current().unwrap(), event.as_ref()));
        audience::leaves(activity, viewer);
        assert!(first.current().is_none());
        wants.members(&[]);
        wants.members(&[activity]);
        wants
            .open(activity, Wanted::Every(ChannelKind::Camera))
            .unwrap();
        publish(
            &mut owner,
            wants.of(crate::media::openings::Attendance::room_only, [&Offered {
                newest: Some(CaptureTime(2)),
                ..channel
            }]),
            5,
        );
        audience::enters(activity, viewer);
        assert!(first.current().is_none());
        assert!(receive().is_none(), "delayed notice from before rejoin");
        let mut fresh = (*event).clone();
        fresh.sample.captured_at = CaptureTime(3);
        let next = CameraSignal::receive(viewer, Arc::new(fresh), &reader).unwrap();
        drop(owner);
        assert!(next.current().is_none());
        audience::leaves(activity, viewer);
    }
}
