//! `PerceptionRegistry` — the process-global home for per-persona
//! [`PerceptionBuffer`](super::perception_buffer::PerceptionBuffer)s.
//!
//! A persona's live-call perception buffer has TWO reachers that never hold each
//! other: the LiveKit media INGEST path warms it (`observe()` a decoded frame — the
//! WRITE side, #192/#193), and the persona's `MediaPerceptionSource` reads it under
//! the RAG budget (the READ side, wired at supervisor boot). Both resolve the SAME
//! buffer by `persona_id`, so a frame warmed by ingest is exactly what the source
//! delivers. This registry is that single seam — one `Arc<PerceptionBuffer>` per
//! persona, resolved by id from both sides. It is NOT a parallel copy of any state;
//! it is the single home for a persona's perception hold, the same "one home, two
//! reachers by id" shape as [`cognition::focus::registry()`](crate::cognition::focus)
//! and [`persona_workspace::global()`](crate::cognition::persona_workspace).
//!
//! The cells inside each buffer resolve on the ONE runtime
//! [`SharedCompute`](crate::runtime::SharedCompute) (`shared_compute::global()`),
//! so the compute-once/share-many payoff spans personas: four personas seeing the
//! same participant's frame describe/scale it ONCE
//! ([[vision-replication-is-the-multipersona-moat-vs-cloud]]).

use parking_lot::Mutex;
use std::collections::HashMap;
use std::sync::{Arc, OnceLock};

use uuid::Uuid;

use super::frame_block::{Close, Opening};
use super::image_ops::DestSize;
use super::perception_buffer::PerceptionBuffer;

/// The ambient forced-look size every perception tick warms + reads — the cheap
/// thumbnail cell, ~480w per the room-as-now doctrine. Full-res / bigger is the
/// drill-in tool (#190), never the ambient path. 16:9 keeps a video frame's aspect
/// without a crop. One policy constant, one place (the compression principle) —
/// every persona's buffer is born with it.
pub const AMBIENT_PERCEPTION_SIZE: DestSize = DestSize {
    width: 480,
    height: 270,
};

/// Per-persona perception-buffer home. One `Arc<PerceptionBuffer>` per persona,
/// resolved by id from both the ingest (write) and source (read) sides.
#[derive(Default)]
pub struct PerceptionRegistry {
    buffers: Mutex<HashMap<Uuid, Arc<PerceptionBuffer>>>,
}

impl PerceptionRegistry {
    pub fn new() -> Self {
        Self {
            buffers: Mutex::new(HashMap::new()),
        }
    }

    /// Resolve (get-or-create) the persona's perception buffer. Idempotent: the
    /// first caller installs a buffer sized to [`AMBIENT_PERCEPTION_SIZE`] (the
    /// correct birth posture, not a fallback over a missing precondition); every
    /// later caller — the ingest path, the source — gets the SAME `Arc`, so what
    /// ingest warms is exactly what the source reads. The lock cannot poison
    /// (`parking_lot`), so no caller handles a stale-lock case.
    pub fn handle(&self, persona_id: Uuid) -> Arc<PerceptionBuffer> {
        self.buffers
            .lock()
            .entry(persona_id)
            .or_insert_with(|| Arc::new(PerceptionBuffer::new(AMBIENT_PERCEPTION_SIZE)))
            .clone()
    }

    /// The track that read `opening` of a publication's block closed, which can be after its session has left
    /// the roster. Each viewer's ring of the publication goes if it still shows that opening; the answer is the
    /// greatest of the viewers' ([`Close`]): stale if any of them already shows the next opening.
    pub fn close_track(&self, call: Uuid, track: &str, opening: Opening) -> Close {
        let buffers: Vec<_> = self.buffers.lock().values().cloned().collect();
        buffers.iter().map(|buffer| buffer.close_track(call, track, opening)).fold(Close::Unshown, Ord::max)
    }

    /// Peek the buffer without creating one — `None` if this persona has never had
    /// a perception buffer resolved (never joined a live call).
    pub fn get(&self, persona_id: &Uuid) -> Option<Arc<PerceptionBuffer>> {
        self.buffers.lock().get(persona_id).cloned()
    }

    /// Drop a persona's buffer when it despawns (frees the held frames). Idempotent.
    pub fn remove(&self, persona_id: &Uuid) {
        let removed = self.buffers.lock().remove(persona_id);
        if let Some(buffer) = removed { buffer.withdraw(); }
    }

    /// Hand `viewer` the planes of `frame`: a clone of the hold its perception buffer has, to keep until the
    /// viewer's last reader of them completes. The frame was put in this viewer's buffer only because the
    /// viewer was in its call's audience when it was captured; that is checked AGAIN here, now, so a viewer
    /// who has since left is refused the pixels however it came by the id. Takes two short locks and reads
    /// no file or socket.
    pub fn acquire(&self, viewer: Uuid, room: Uuid, view: &super::Observation) -> Result<super::frame_block::Lease, Refused> {
        self.acquire_at(viewer, room, view, super::CameraMoment::Exact).map(|(lease, _)| lease)
    }

    pub(super) fn acquire_at(&self, viewer: Uuid, room: Uuid, view: &super::Observation, moment: super::CameraMoment) -> Result<(super::frame_block::Lease, continuum_engine::inference::llamacpp_adapter::frames::delivery::Delivery), Refused> {
        let buffer = self.get(&viewer).ok_or(Refused::NoSuchViewer)?;
        if view.source().room != room {
            return Err(Refused::WrongRoom);
        }
        let lease = buffer.head_planes(view, moment).ok_or(Refused::NotHeld)?;
        if !in_audience(view.source().call, viewer).ok_or(Refused::NoAudience)? {
            return Err(Refused::NotInAudience);
        }
        Ok(lease)
    }

    /// Total RAM held across every persona's perception rings — the perception subsystem's
    /// footprint reported to the resource governor (see `modules::perception_consumer`).
    pub fn total_resident_bytes(&self) -> u64 {
        self.buffers
            .lock()
            .values()
            .map(|b| b.resident_bytes())
            .sum()
    }

    /// Evict oldest ring frames across every persona to free ~`want_bytes` (each source keeps
    /// its head). Returns bytes actually freed — the governor's reclaim honored honestly.
    pub fn evict_at_least(&self, want_bytes: u64) -> u64 {
        // Clone the Arcs out so we don't hold the registry lock while each buffer locks its
        // own rings (no nested lock, no lock across the per-buffer work).
        let buffers: Vec<Arc<PerceptionBuffer>> = self.buffers.lock().values().cloned().collect();
        let mut freed = 0u64;
        for b in buffers {
            if freed >= want_bytes {
                break;
            }
            freed += b.evict_at_least(want_bytes - freed);
        }
        freed
    }
}

/// Why a viewer was not handed a frame's planes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum Refused {
    #[error("the viewer has no perception buffer")]
    NoSuchViewer,
    #[error("the selected frame belongs to another room")]
    WrongRoom,
    #[error("the frame is not the newest of any source this viewer sees: it was superseded, or its track closed")]
    NotHeld,
    #[error("no call audience is installed, so nobody can be shown a frame")]
    NoAudience,
    #[error("the viewer is not in the frame's call now")]
    NotInAudience,
}

/// Whether a viewer is in a call's video audience now. Installed once by the owner of the calls.
use super::openings::Attendance;
type Audience = Box<dyn Fn(Uuid, Uuid) -> Option<Attendance> + Send + Sync>;
static AUDIENCE: OnceLock<Audience> = OnceLock::new();

/// Return the owning room for (publication activity, viewer) while the viewer is in the
/// video audience at this moment. Returns whether this was the first install; a second is not taken.
pub fn install_audience(check: impl Fn(Uuid, Uuid) -> Option<Attendance> + Send + Sync + 'static) -> bool {
    AUDIENCE.set(Box::new(check)).is_ok()
}

/// Whether `viewer` is in `call`'s video audience now; `None` when no audience check is installed. The one
/// check every reader of a call's pixels makes at the moment it reads (full frames here, recent luma in
/// `luma_ring`).
pub(crate) fn in_audience(call: Uuid, viewer: Uuid) -> Option<bool> {
    AUDIENCE.get().map(|audience| audience(call, viewer).is_some())
}

/// Resolve permission and the activity room together. A call id is a transport
/// address, never a substitute for the room her choice belongs to.
pub(super) fn attendance(call: Uuid, viewer: Uuid) -> Option<Attendance> {
    AUDIENCE.get()?(call, viewer)
}

/// Process-global perception registry. Same `OnceLock` shape as
/// `cognition::focus::registry()` — the single seam between the media ingest that
/// warms a persona's perception and the source that reads it.
pub fn registry() -> Arc<PerceptionRegistry> {
    static GLOBAL: OnceLock<Arc<PerceptionRegistry>> = OnceLock::new();
    GLOBAL
        .get_or_init(|| Arc::new(PerceptionRegistry::new()))
        .clone()
}

#[cfg(test)]
pub(crate) use tests::audience;

#[cfg(test)]
mod tests {
    use super::*;

    /// A test node has one audience too. Fresh activity ids isolate parallel subscriptions.
    pub(crate) mod audience {
        use super::{install_audience, Attendance, Uuid};
        use parking_lot::RwLock;
        use std::{collections::HashMap, sync::LazyLock};

        static PRESENT: LazyLock<RwLock<HashMap<(Uuid, Uuid), Attendance>>> = LazyLock::new(|| {
            assert!(install_audience(|activity, viewer| PRESENT.read().get(&(activity, viewer)).copied()));
            RwLock::default()
        });

        pub(crate) fn enters(activity: Uuid, viewer: Uuid) {
            PRESENT.write().insert((activity, viewer), Attendance::native(activity));
        }

        pub(crate) fn enters_call(call: Uuid, viewer: Uuid, room: Uuid) {
            PRESENT.write().insert((call, viewer), Attendance::joined(room));
        }

        pub(crate) fn leaves(activity: Uuid, viewer: Uuid) {
            PRESENT.write().remove(&(activity, viewer));
        }
    }

    // what this catches: get-or-create is idempotent — the SAME persona resolves to
    // the SAME buffer Arc from both reachers (ingest warms exactly what the source
    // reads); distinct personas get distinct buffers; the ambient size is applied.
    #[test]
    fn handle_resolves_one_buffer_per_persona_shared_across_reachers() {
        let reg = PerceptionRegistry::new();
        let a = Uuid::new_v4();
        let b = Uuid::new_v4();

        let first = reg.handle(a);
        let second = reg.handle(a); // second reacher (e.g. the source after ingest)
        assert!(
            Arc::ptr_eq(&first, &second),
            "same persona → the SAME buffer Arc, so ingest and source never diverge"
        );

        let other = reg.handle(b);
        assert!(
            !Arc::ptr_eq(&first, &other),
            "distinct personas → distinct buffers"
        );
    }

    // what this catches: peek does not create, and remove frees the buffer.
    #[test]
    fn get_peeks_without_creating_and_remove_drops() {
        let reg = PerceptionRegistry::new();
        let p = Uuid::new_v4();

        assert!(
            reg.get(&p).is_none(),
            "peek before touch → None (no create)"
        );
        let _ = reg.handle(p);
        assert!(reg.get(&p).is_some(), "resolved → peekable");
        reg.remove(&p);
        assert!(reg.get(&p).is_none(), "removed → gone");
    }

    // what this catches: the process-global is a stable singleton (both callers get
    // the same registry), so a persona's buffer is truly one home across the process.
    #[test]
    fn global_registry_is_a_stable_singleton() {
        assert!(Arc::ptr_eq(&registry(), &registry()));
    }

    // what this catches: a frame id used as permission. A viewer is handed the planes of the newest frame in
    // its own buffer only while it is in that frame's call NOW: one who has left, one with no buffer, and an
    // id that was superseded are each refused by name.
    #[test]
    fn a_viewer_is_handed_planes_only_while_it_is_in_the_frames_call() {
        use crate::media::{frame_block, LookScope, MediaFrame, VideoSource};
        let (present, left, call) = (Uuid::from_u128(1), Uuid::from_u128(2), Uuid::from_u128(7));
        audience::enters(call, present);
        let reg = PerceptionRegistry::new();
        let size = std::num::NonZeroU32::new(8).zip(std::num::NonZeroU32::new(6)).unwrap();
        let mut camera = frame_block::camera(continuum_frame::SourceId(1), size, 3).unwrap();
        let source = || VideoSource { room: Uuid::from_u128(5), call, participant: "human".into(), track: "camera".into() };
        // each viewer's buffer holds the newest frame it was given: its own hold on its own frame
        let mut seed = |viewer: Uuid, seq: u64| {
            let frame = MediaFrame::from_planes(camera.shoot(seq, 128).unwrap(), call, "camera");
            let id = frame.planes().unwrap().frame().desc.id;
            reg.handle(viewer).seed_frame_for_test(source(), frame);
            id
        };
        let id = seed(present, 1);
        seed(left, 2);
        let room = source().room;
        let select = |viewer| reg.handle(viewer).observations(room, &LookScope::Track(source())).pop().unwrap();
        let view = select(present);
        // A valid audience on another activity is insufficient. These checks
        // run before opening or waiting on the camera's optional Y channel.
        use super::super::rings::RingRefused;
        assert!(matches!(view.watch_luma(present, Uuid::new_v4()), Err(RingRefused::WrongRoom)));
        assert!(matches!(view.watch_luma(left, room), Err(RingRefused::NotInAudience)));
        assert!(matches!(view.watch_luma(present, room), Err(RingRefused::NoRing)));
        assert!(reg.handle(present).observations(Uuid::nil(), &LookScope::Everyone).is_empty());
        assert_eq!(reg.acquire(present, room, &view).map(|lease| lease.frame().desc.id), Ok(id));
        assert_eq!(reg.acquire(present, Uuid::nil(), &view).err(), Some(Refused::WrongRoom));
        assert_eq!(reg.acquire(left, room, &select(left)).err(), Some(Refused::NotInAudience));
        assert_eq!(reg.acquire(Uuid::from_u128(3), room, &view).err(), Some(Refused::NoSuchViewer));

        let latest = |v: &crate::media::Observation| reg.acquire_at(present, room, v, crate::media::CameraMoment::Latest);
        let (_, permit) = latest(&view).unwrap();
        let newer = seed(present, 4);
        assert!(permit.current());
        assert_eq!(reg.acquire(present, room, &view).err(), Some(Refused::NotHeld));
        assert_eq!(latest(&view).unwrap().0.frame().desc.id, newer);
        assert_eq!(reg.acquire_at(left, room, &select(left), crate::media::CameraMoment::Latest).err(), Some(Refused::NotInAudience));

        // A replacement bridge can reuse all three wire ids. The request
        // must never silently receive the replacement's different pixels.
        let mut replacement = frame_block::camera(continuum_frame::SourceId(1), size, 3).unwrap();
        let frame = MediaFrame::from_planes(replacement.shoot(1, 235).unwrap(), call, "camera");
        assert_eq!(frame.planes().unwrap().frame().desc.id, id);
        let lease = frame.planes().unwrap().clone();
        let shared = MediaFrame::from_planes(lease, call, "camera");
        assert_eq!(frame.content_hash(), shared.content_hash(), "one cache key across viewers");
        drop(shared);
        // Do not rely on a close event to clear the previous cache entry.
        reg.handle(present).seed_frame_for_test(source(), frame);
        assert_eq!(reg.acquire(present, room, &view).err(), Some(Refused::NotHeld));
        assert_eq!(latest(&view).err(), Some(Refused::NotHeld));
        assert!(!permit.current());
        let next = select(present);
        let (held, new_permit) = latest(&next).unwrap();
        assert!(new_permit.current());
        seed(present, 5);
        assert_eq!(reg.acquire(present, room, &next).err(), Some(Refused::NotHeld));
        let keep_buffer = reg.handle(present);
        reg.remove(&present);
        assert!(!new_permit.current());
        assert!(keep_buffer.is_empty());
        assert_eq!(held.plane(0).unwrap()[0], 235);
    }
}
