//! The channels of this node's activities, and what its minds asked of them: what a producer reads to know whether anyone
//! wants what it would make. A voice nobody asked for is not synthesized, and has no ring.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, LazyLock};

use continuum_flow::dataflow::{Reader, TopicName};
use continuum_sage::component::Source;
use parking_lot::Mutex;
use uuid::Uuid;

use super::luma_ring::{self, LumaRings};
use super::openings::{Asks, ChannelKind, Offered, Wants};
use super::perception_registry::{attendance, in_audience};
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

    /// Whether `mind` asks `activity` for the `kind` of channel called `name`.
    fn takes(&self, mind: Uuid, activity: Uuid, kind: ChannelKind, name: &str) -> bool {
        self.0.lock().asks.get(&mind).and_then(|asks| asks.get(&activity)).is_some_and(|asks| asks.takes(kind, name))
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

/// The minds here who can be heard, by the name their voice goes by. A voice is made only while it is asked for, so until
/// then no ring says it is there: this does.
#[derive(Default)]
pub struct Speakers {
    minds: Mutex<HashMap<Uuid, (u64, Arc<str>)>>,
    /// Whether a voice can be made on this node: said by the speech registry once an engine of its own loaded.
    voiced: AtomicBool,
}

/// One mind who can be heard, for as long as this is held.
pub struct Speaks {
    speakers: &'static Speakers,
    mind: Uuid,
    stay: u64,
}

impl Speakers {
    /// A speech engine loaded: these minds can be heard.
    pub fn have_a_voice(&self) {
        self.voiced.store(true, Ordering::Relaxed);
    }

    /// Whether `mind` speaks on this node: her voice is made here, never taken from a call.
    pub fn speaks_here(&self, mind: Uuid) -> bool {
        self.minds.lock().contains_key(&mind)
    }

    /// Whether a mind here goes by `name`: no voice from a call is heard under it.
    pub fn named(&self, name: &str) -> bool {
        self.minds.lock().values().any(|(_, hers)| hers.as_ref() == name)
    }

    pub fn here(&'static self, mind: Uuid, name: Arc<str>) -> Speaks {
        static STAYS: AtomicU64 = AtomicU64::new(0);
        let stay = STAYS.fetch_add(1, Ordering::Relaxed);
        self.minds.lock().insert(mind, (stay, name));
        Speaks { speakers: self, mind, stay }
    }
}

impl Drop for Speaks {
    fn drop(&mut self) {
        let mut speakers = self.speakers.minds.lock();
        // started again before this one ended: the newer one can be heard
        if speakers.get(&self.mind).is_some_and(|(stay, _)| *stay == self.stay) {
            speakers.remove(&self.mind);
        }
    }
}

/// What of an activity one mind could hear and see and has not opened, each by name, in order.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Unopened {
    pub voices: Vec<Arc<str>>,
    pub cameras: Vec<Arc<str>>,
}

/// The one table of each kind of channel, and what is asked of them.
#[derive(Clone, Copy)]
pub struct Channels {
    pub speakers: &'static Speakers,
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

    /// What `activity` offers `mind` that she has not opened: the others here who can be heard there, and the cameras there.
    /// Never her own. A fact for her to perceive; opening one is hers.
    pub fn unopened(&self, mind: Uuid, activity: Uuid) -> Unopened {
        let speakers = self.speakers.minds.lock().clone(); // cold: once a turn, a name for each mind here, and let go before the audience is asked
        let own = speakers.get(&mind).map(|(_, name)| Arc::clone(name));
        let ordered = |names: Vec<Arc<str>>, kind| {
            let mut names: Vec<_> = names.into_iter().filter(|name| own.as_ref() != Some(name) && !self.asked.takes(mind, activity, kind, name)).collect();
            names.sort();
            names.dedup();
            names
        };
        let there = |other: &Uuid| *other != mind && in_audience(activity, *other) == Some(true);
        let voices = speakers.iter().filter(|(other, _)| self.speakers.voiced.load(Ordering::Relaxed) && there(other)).map(|(_, (_, name))| Arc::clone(name)).collect();
        let cameras = self.cameras.channels().into_iter().filter(|camera| camera.of.activity == activity).map(|camera| camera.of.channel).collect();
        Unopened { voices: ordered(voices, ChannelKind::Voice), cameras: ordered(cameras, ChannelKind::Camera) }
    }
}

/// This node's.
pub fn node() -> Channels {
    static ASKED: LazyLock<Asked> = LazyLock::new(Asked::default);
    static SPEAKERS: LazyLock<Speakers> = LazyLock::new(Speakers::default);
    Channels { speakers: &SPEAKERS, voices: voice_ring::voices(), cameras: luma_ring::rings(), asked: &ASKED }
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
            let mut wants = Wants::of_mind("me".into());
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
        let mut but_asha = Wants::of_mind("me".into());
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

    // what this catches (card f9dbacb3: 0 of 43 acts opened anything, since nothing said there was a voice): a mind not told of
    // another she could hear before anyone listens to her; told of herself, of one in another room, of one she opened, or of
    // one who stopped.
    #[test]
    fn she_is_told_who_could_be_heard_before_anyone_listens() {
        let channels = Channels {
            speakers: Box::leak(Box::default()),
            voices: Box::leak(Box::<VoiceRings>::default()),
            cameras: Box::leak(Box::<LumaRings>::default()),
            asked: Box::leak(Box::<Asked>::default()),
        };
        let (room, elsewhere) = (Uuid::new_v4(), Uuid::new_v4());
        let minds = ["asha", "benchy", "eitan", "aris"].map(|name| (Uuid::new_v4(), name));
        let mut here: Vec<Speaks> = minds.iter().map(|(mind, name)| channels.speakers.here(*mind, (*name).into())).collect();
        minds[..3].iter().for_each(|(mind, _)| audience::enters(room, *mind));
        audience::enters(elsewhere, minds[3].0);
        let told = |mind: usize| channels.unopened(minds[mind].0, room).voices.iter().map(|name| name.to_string()).collect::<Vec<_>>();
        assert!(told(0).is_empty(), "no voice can be made here yet: nobody is offered as one to hear");
        channels.speakers.have_a_voice();
        assert_eq!(told(0), ["benchy", "eitan"]);
        assert_eq!(told(1), ["asha", "eitan"]);
        let mut wants = Wants::of_mind("asha".into());
        wants.members(&[room]);
        wants.open(room, Wanted::One(ChannelKind::Voice, "benchy".into())).unwrap();
        channels.asked.says(minds[0].0, &wants);
        assert_eq!(told(0), ["eitan"], "benchy is open to her");
        let again = channels.speakers.here(minds[2].0, "eitan".into());
        drop(here.remove(2));
        assert_eq!(told(0), ["eitan"], "she started again before the old one ended");
        drop(again);
        assert!(told(0).is_empty(), "eitan stopped");
        assert_eq!(channels.unopened(minds[3].0, elsewhere), Unopened::default(), "alone there");
    }
}
