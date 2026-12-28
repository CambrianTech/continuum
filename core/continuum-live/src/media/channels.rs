//! The channels of this node's activities, and what its minds asked of them: what a producer reads to know whether anyone
//! wants what it would make. A voice nobody asked for is not synthesized, and has no ring.

use std::collections::HashMap;
use std::sync::{Arc, LazyLock};

use continuum_flow::dataflow::{Reader, TopicName};
use continuum_sage::component::Source;
use parking_lot::Mutex;
use uuid::Uuid;

use super::luma_ring::{self, LumaRings};
use super::openings::{Asks, ChannelKind, Offered, Wants};
use super::perception_registry::attendance;
use super::rings::Publication;
use super::voice_ring::{self, VoiceRings};

const MOVED: TopicName = TopicName("live/channels/asked");

/// What is asked for is not what it was: who makes it looks again.
#[derive(Clone, Copy, Debug)]
pub struct Moved;

/// The roster and a channel can change independently. Even if several
/// edges coalesce, the current attendance identifies each uninterrupted visit.
#[derive(Clone, Copy, Debug)]
pub struct RosterChanged;

struct Hers {
    roster: Source<RosterChanged>,
    asks: Arc<HashMap<Uuid, HashMap<Uuid, Asks>>>,
    moved: Source<Moved>,
}

/// What each mind asks of the activities she is in.
pub struct Asked(Mutex<Hers>);

impl Default for Asked {
    fn default() -> Self {
        let mut moved = Source::unnamed(MOVED, "live.channels.asked");
        moved.say(Moved); // whoever reads it finds it said
        let roster = Source::unnamed(TopicName("live/channels/roster"), "live.channels.roster");
        Self(Mutex::new(Hers { asks: Arc::default(), moved, roster }))
    }
}

impl Asked {
    pub fn roster(&self) -> Reader<RosterChanged> {
        self.0.lock().roster.reader()
    }

    /// Roster commits also change effective demand for the producer.
    pub(crate) fn roster_changed(&self) {
        let mut hers = self.0.lock();
        hers.roster.say(RosterChanged);
        hers.moved.say(Moved);
    }

    /// All `mind` asks now.
    pub fn says(&self, mind: Uuid, wants: &Wants) {
        let asks = wants.asks(); // copied before the lock every mind shares
        let mut hers = self.0.lock();
        if hers.asks.get(&mind) != Some(&asks) {
            Arc::make_mut(&mut hers.asks).insert(mind, asks);
            hers.moved.say(Moved);
        }
    }

    /// `mind` stopped: nothing is made for her.
    pub fn stopped(&self, mind: Uuid) {
        let mut hers = self.0.lock();
        if Arc::make_mut(&mut hers.asks).remove(&mind).is_some() {
            hers.moved.say(Moved);
        }
    }

    /// Told at every change of what is asked, for a component to be woken by.
    pub fn moved(&self) -> Reader<Moved> {
        self.0.lock().moved.reader()
    }

    /// Whether a mind other than `speaker`, in the activity now, asks for the voice or camera `of`.
    pub fn wanted(&self, of: &Publication, kind: ChannelKind, speaker: Uuid) -> bool {
        // Never call another owner under the demand lock. Concurrent updates
        // publish a fresh snapshot and the producer receives the next edge.
        let all = Arc::clone(&self.0.lock().asks);
        all.iter().any(|(mind, asks)| {
            *mind != speaker && attendance(of.activity, *mind)
                .is_some_and(|here| asks.get(&here.room)
                .is_some_and(|asked| asked.takes_in(here, kind, &of.channel)))
        })
    }
}

/// The one table of each kind of channel, and what is asked of them.
#[derive(Clone, Copy)]
pub struct Channels {
    pub voices: &'static VoiceRings,
    pub cameras: &'static LumaRings,
    pub asked: &'static Asked,
}

impl Channels {
    /// Room-scoped demand, publication-scoped delivery. Release the ring
    /// snapshots before consulting the roster, which may itself publish.
    pub fn opened(&self, viewer: Uuid, wants: &mut Wants) -> super::openings::Openings {
        let mut reach = super::openings::CameraReach::default();
        let open = wants.resolve(|call| attendance(call, viewer), &self.offered(), &mut reach);
        if reach != Default::default() {
            continuum_base::probe!(class="mind.camera.reach", persona=%viewer,
                absent=reach.absent as u64, outside_activity=reach.outside_activity as u64,
                available=reach.available as u64, selected=reach.selected as u64,
                "camera directory intersected with attendance, membership and choice");
        }
        open
    }

    /// Every channel offered now.
    pub fn offered(&self) -> Vec<Offered> {
        let mut offered = self.voices.channels();
        offered.extend(self.cameras.channels());
        offered
    }
}

/// This node's.
pub fn node() -> Channels {
    static ASKED: LazyLock<Asked> = LazyLock::new(Asked::default);
    Channels { voices: voice_ring::voices(), cameras: luma_ring::rings(), asked: &ASKED }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media::openings::Wanted;
    use crate::media::perception_registry::audience;

    // what this catches: a voice made for nobody, for the speaker's own ear, for one who asked for another's voice or for the
    // cameras, or for a mind who left the room or stopped; and one who asked for every voice not counted for this one.
    #[test]
    fn a_voice_is_wanted_while_someone_else_in_the_room_asks_for_it() {
        let (meeting, asha, benchy) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
        [asha, benchy].map(|mind| audience::enters(meeting, mind));
        let (asked, voice) = (Asked::default(), Publication { activity: meeting, channel: "asha".into() });
        let wanted = || asked.wanted(&voice, ChannelKind::Voice, asha);
        let says = |mind, asks: Vec<Wanted>| {
            let mut wants = Wants::default();
            wants.members(&[meeting]);
            asks.into_iter().for_each(|wanted| wants.open(meeting, wanted).unwrap());
            asked.says(mind, &wants);
        };
        let one = |name: &str| Wanted::One(ChannelKind::Voice, name.into());
        assert!(!wanted());
        says(asha, vec![Wanted::Every(ChannelKind::Voice)]);
        says(benchy, vec![one("eitan"), Wanted::Every(ChannelKind::Camera)]);
        assert!(!wanted(), "her own ear, another's voice, and the cameras");
        says(benchy, vec![one("asha")]);
        assert!(wanted());
        says(benchy, vec![Wanted::Every(ChannelKind::Voice)]);
        assert!(wanted());
        let mut but_asha = Wants::default();
        but_asha.members(&[meeting]);
        but_asha.open(meeting, Wanted::Every(ChannelKind::Voice)).unwrap();
        but_asha.close(meeting, &one("asha")).unwrap();
        asked.says(benchy, &but_asha);
        assert!(!wanted(), "every voice but this one");
        says(benchy, vec![one("asha")]);
        audience::leaves(meeting, benchy);
        assert!(!wanted(), "she left the room");
        audience::enters(meeting, benchy);
        asked.stopped(benchy);
        assert!(!wanted(), "she stopped");
    }
}
