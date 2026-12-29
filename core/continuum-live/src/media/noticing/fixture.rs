//! A camera in a call, for tests that need a real [`CameraSignal`]: a camera block, its luminance ring, an opening
//! her attendance grants, and the registry that holds what she may look at. Nothing here stands in for a part:
//! each is the one production uses, driven by hand.

use std::sync::Arc;

use continuum_flow::dataflow::{state, OwnerId, Provenance, Publisher, Reader, RunId, StageId, StageIncarnation};
use continuum_frame::{Generation, LumaEntry, LumaGeometry, SourceId};
use continuum_frame_block::luma::{AnnouncedLuma, LumaWriter, NewLumaRing};
use uuid::Uuid;

use super::{CameraSignal, Noticed, Watch};
use crate::media::{
    channels,
    frame_block::{camera, open_luma, Camera, Lease},
    luma_ring,
    openings::{Attendance, ChannelKind, Offered, Openings, Wants, OPENED},
    perception_ingest,
    perception_registry::audience,
    rings::{OpenedRing, Publication},
    VideoSource,
};

/// One frame shot and noticed. Its planes are not with her until [`CameraCall::show`].
pub struct Shot {
    pub notice: Arc<Noticed>,
    pub lease: Lease,
}

/// A viewer attending a call in `room` with one camera in it, opened to her by her attendance alone.
pub struct CameraCall {
    pub viewer: Uuid,
    pub room: Uuid,
    pub call: Uuid,
    pub track: VideoSource,
    pub cam: Camera,
    pub channel: Offered,
    pub wants: Wants,
    pub owner: Publisher<Openings>,
    pub opened: Reader<Openings>,
    pub incarnation: StageIncarnation,
    pub size: (std::num::NonZeroU32, std::num::NonZeroU32),
    writer: LumaWriter,
    watch: Watch,
    shots: u64,
    _dir: tempfile::TempDir,
}

impl CameraCall {
    /// `source` and `track` name this camera apart from any other a test opens in the same process.
    pub fn open(viewer: Uuid, room: Uuid, source: u64, track: &str) -> Self {
        let call = Uuid::new_v4();
        let track = VideoSource { room, call, participant: "fixture".into(), track: track.into() };
        let size = std::num::NonZeroU32::new(8).zip(std::num::NonZeroU32::new(6)).expect("fixture: 8x6 is a size"); // literals, never zero
        // Slots for her whole ring of recent frames and the leases a test holds beside it: a camera whose every slot is held skips.
        let cam = camera(SourceId(source), size, 64).expect("fixture: a camera block opens"); // a test with no camera has nothing to run
        let channel = Offered {
            of: Publication { activity: call, channel: track.track.clone() },
            opening: cam.opening(),
            kind: ChannelKind::Camera,
            newest: None,
        };
        let mut wants = Wants::of_mind("viewer".into());
        wants.members(&[room]);
        // Live attendance opens the camera without a tool call.
        let (mut owner, opened) = state(OPENED);
        let incarnation = StageIncarnation { stage: StageId::named("openings"), owner: OwnerId(viewer), epoch: 1 };
        audience::enters_call(call, viewer, room);
        assert!(wants.of(Attendance::room_only, [&channel]).0.is_empty(), "a call id cannot stand for her room");
        let pages = continuum_blocks::fixtures::Pages(continuum_blocks::TierKind::Ram);
        let dir = tempfile::tempdir().expect("fixture: a temp dir"); // a test with no temp dir has nothing to run on
        let path = dir.path().join("luma");
        let geometry = LumaGeometry {
            width: 4.try_into().expect("fixture: 4 is a width"),   // a literal, never zero
            height: 2.try_into().expect("fixture: 2 is a height"), // a literal, never zero
            slots: 2.try_into().expect("fixture: 2 slots"),        // a literal, never zero
        };
        let (source, generation) = (SourceId(source), Generation(1));
        let writer = LumaWriter::create(NewLumaRing { path: path.clone(), source, generation, geometry }).expect("fixture: a luminance ring is made"); // the temp dir is writable
        let luma = open_luma(&pages, &AnnouncedLuma { path, source, generation, geometry }).expect("fixture: the ring just made opens"); // made on the line above
        luma_ring::rings().open(channel.of.clone(), OpenedRing { reader: luma, per_second: 5, opened_by: cam.opening(), clock: () });
        let asked = channels::Asked::default();
        asked.says(viewer, &wants);
        assert!(asked.wanted(&channel.of, ChannelKind::Camera, Uuid::new_v4()));
        let granted = channels::node().opened(viewer, &mut wants);
        assert_eq!(granted.0.len(), 1);
        assert_eq!(granted.0[0].grant.room(), room);
        assert_eq!(granted.0[0].of.activity, call);
        owner.publish(granted, Provenance { by: RunId { incarnation: incarnation.clone(), seq: 1 }, from: Vec::new() });
        Self { viewer, room, call, track, cam, channel, wants, owner, opened, incarnation, size, writer, watch: Watch::default(), shots: 0, _dir: dir }
    }

    /// Shoot the next frame, every luma sample `luma`, and take what noticing says of it. The reduced luminance
    /// never changes, so the notice is a full frame of an unchanged scene (`Change::Frame`): only a publication,
    /// independent of the change detector, can call for this look.
    pub fn shoot(&mut self, luma: u8) -> Shot {
        self.shots += 1;
        let lease = self.cam.shoot(self.shots, luma).expect("fixture: the camera writes a frame"); // its block has a free slot after recycle
        let surface = lease.frame().desc;
        let entry = LumaEntry { seq: surface.id.seq, captured_at: surface.captured_at, full_frame: true };
        let note = self.writer.push(entry, |plane| plane.fill(80)).expect("fixture: the ring takes an entry"); // a ring of two slots overwrites its oldest
        let rings = luma_ring::rings();
        assert!(rings.note(&self.channel.of, self.cam.opening(), note));
        let mut events = self.watch.look(rings).into_iter().filter(|event| event.sample.of == self.channel.of);
        let notice = Arc::new(events.next().expect("fixture: a noted frame is noticed")); // the ring was noted on the line above
        assert!(events.next().is_none(), "one frame, one notice");
        Shot { notice, lease }
    }

    /// The signal her sight makes of `notice`, when her opening still grants the camera.
    pub fn signal(&self, notice: Arc<Noticed>) -> Option<CameraSignal> {
        CameraSignal::receive(self.viewer, notice, &self.opened)
    }

    /// Her copy of the frame's planes arrives: the surface a waiting look becomes ready on.
    pub fn show(&self, lease: Lease) {
        perception_ingest::publish_planes(self.track.clone(), &[self.viewer], lease);
    }
}
