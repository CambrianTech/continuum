//! The node notices what its cameras see (card 8b4c86eb; Joel, 2026-12-24: "Keep low res y channel frames array small but
//! available, maybe 5fps"): the cheapest eye there is, open on every camera of every call whether or not anyone speaks.
//!
//! [`Watch::look`] reads what each luma ring gained since it last looked, where it lies, and says what changed as a
//! [`Noticed`]: which camera, which capture, where in the picture. No pixel leaves, no colour frame is decoded and no
//! model runs. What counts as a change is [`scene`]'s.
//!
//! It is something a mind may attend to and never an act of hers: who hears it is decided when it is told, by who is in
//! the call then ([`Noticed::is_for`]), and she looks, or does not, by the capture it names.

#[cfg(any(test, feature = "test-fixtures"))]
pub mod fixture; // a real camera in a call, for tests that need a CameraSignal
mod scene;
mod signal;
pub use signal::CameraSignal;
use continuum_flow::dataflow::TopicName;

/// What changed in front of a camera, in order, each once ([`Noticed`]). A subscriber tells it to a mind only when
/// [`Noticed::is_for`] says she is in its call.
pub const NOTICED: TopicName = TopicName("live/camera/noticed");

use std::collections::HashMap;
use std::num::NonZeroU8;

use continuum_frame::{CaptureSeq, CaptureTime, Generation, LumaGeometry, SourceId};
use uuid::Uuid;

use super::frame_block::Opening;
use super::luma_ring::{Cursor, LumaRings};
use super::rings::Publication;
pub use scene::{Change, Extent, Region};
use scene::Scene;

/// The capture an event is about. It holds nothing: whoever wants the picture asks the perception registry for exactly
/// this one, and one that has expired is expired, never a newer one in its place.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SampleRef {
    pub of: Publication,
    pub opening: Opening,
    pub source: SourceId,
    pub generation: Generation,
    pub seq: CaptureSeq,
    /// On the producer's clock.
    pub captured_at: CaptureTime,
    /// The producer published the full surface at this sequence. It can already
    /// have expired by delivery. A luma-only sample never names a full frame.
    pub full_frame: bool,
}

/// A full view, the start of a change, or its settling.
#[derive(Debug, Clone, PartialEq)]
pub struct Noticed {
    pub id: Uuid,
    /// The happening it belongs to: what began and its settling share one.
    pub happening: Uuid,
    pub sample: SampleRef,
    pub change: Change,
    /// Entries of this camera, since it was last looked at, that were gone before they could be read.
    pub missed: u64,
}

impl Noticed {
    /// Whether `viewer` may hear of it now: they are in its call.
    pub fn is_for(&self, viewer: Uuid) -> bool {
        super::perception_registry::in_audience(self.sample.of.activity, viewer) == Some(true)
    }
}

/// One camera as it is watched.
struct Watched {
    cursor: Cursor,
    generation: Generation,
    scene: Scene,
    happening: Option<Uuid>,
}

/// Every camera's scene.
#[derive(Default)]
pub struct Watch {
    cameras: HashMap<Publication, Watched>,
}

impl Watch {
    /// Look at what every camera gained since the last look. Each has a cursor of its own, so a busy one hides nothing
    /// of another, and every look goes over all of them, so wakes may coalesce.
    pub fn look(&mut self, rings: &LumaRings) -> Vec<Noticed> {
        let passed = rings.past(|of| self.cameras.get(of).map(|camera| camera.cursor));
        self.cameras.retain(|of, _| passed.iter().any(|camera| camera.of == *of)); // a closed one is forgotten
        let mut noticed = Vec::new();
        for camera in passed {
            let (source, generation) = camera.binding;
            // another opening, or surfaces that are not comparable with the last ones: a picture to learn afresh
            let known = self.cameras.remove(&camera.of).filter(|known| known.cursor.opening == camera.cursor.opening && known.generation == generation);
            let mut watched = match known {
                Some(known) => Watched { cursor: camera.cursor, ..known },
                None => {
                    let Some(per_second) = NonZeroU8::new(camera.per_second) else { continue }; // announced as never written
                    Watched { cursor: camera.cursor, generation, scene: scene_of(camera.geometry, per_second), happening: None }
                }
            };
            let (of, opening) = (camera.of.clone(), camera.cursor.opening);
            // Offer the freshest full view even during calibration or a completely
            // still scene. Never enqueue stale images when multiple arrivals coalesce.
            // Change events keep their own history and can also prompt a live glance.
            let mut latest = None;
            camera.each(|held, missed| {
                let entry = held.entry();
                let sample = || SampleRef { of: of.clone(), opening, source, generation, seq: entry.seq, captured_at: entry.captured_at, full_frame: entry.full_frame };
                let size = held.geometry();
                if !watched.scene.takes(size.width.get(), size.height.get()) {
                    // another shape is another picture, and what was happening in the last one ended with it
                    (watched.scene, watched.happening) = (scene_of(size, watched.scene.per_second()), None);
                }
                let Some(change) = watched.scene.see(held.luma()) else {
                    if entry.full_frame {
                        latest = Some((sample(), missed));
                    }
                    return;
                };
                latest = None;
                let happening = watched.happening.take().unwrap_or_else(Uuid::new_v4); // unwrap_or_else: nothing was going on, so this change begins what happens now
                if matches!(change, Change::Began(_)) {
                    watched.happening = Some(happening);
                }
                noticed.push(Noticed { id: Uuid::new_v4(), happening, sample: sample(), change, missed });
            });
            if let Some((sample, missed)) = latest {
                let id = Uuid::new_v4();
                noticed.push(Noticed { id, happening: id, sample, change: Change::Frame, missed });
            }
            self.cameras.insert(of, watched);
        }
        noticed
    }
}

fn scene_of(size: LumaGeometry, per_second: NonZeroU8) -> Scene {
    Scene::new(size.width.get(), size.height.get(), per_second, size.slots.get())
}

#[cfg(test)]
mod tests;
