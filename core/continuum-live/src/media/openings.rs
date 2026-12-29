//! What one mind has open: the voices and cameras of her activities she chose to hear and see (SAGE-MEDIA.md, "Two
//! decisions and one lifetime": the persona decides what is useful).
//!
//! What she asks for outlives what answers it: "every voice here" opens one that begins later, for as long as she is in the
//! activity. What is open names the opening and her stay it was granted under, so nothing said of an earlier one (a close
//! that comes late, a frame of a camera since replaced, a grant from before she left) reads as this one's.
//!
//! PURE: it is told her activities, her asks and what is offered. Her own part holds it and publishes [`Openings`].

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use continuum_flow::dataflow::TopicName;
use continuum_frame::CaptureTime;
use uuid::Uuid;

use super::frame_block::Opening;
use super::rings::Publication;

/// What she has open now, on her own bus: a state, replaced whole.
pub const OPENED: TopicName = TopicName("mind/opened");

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize, ts_rs::TS, schemars::JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum ChannelKind {
    Voice,
    Camera,
}

/// One membership of hers in one activity: another each time she comes back.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Stay(u64);

impl Stay {
    fn begins() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        Self(NEXT.fetch_add(1, Ordering::Relaxed))
    }
}

/// A channel an activity offers, as its ring stands now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Offered {
    pub of: Publication,
    pub kind: ChannelKind,
    pub opening: Opening,
    /// When its newest entry was captured, on its producer's clock; `None` before it has any.
    pub newest: Option<CaptureTime>,
}

/// The roster's part of an opening. A call can lose and regain a viewer
/// between two reads of the roster. Room-native channels already use the
/// room stay in Wants, so only calls have this additional identity.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Attendance {
    pub room: Uuid,
    visit: Option<Stay>,
}

impl Attendance {
    pub(crate) fn joined(room: Uuid) -> Self {
        Self { room, visit: Some(Stay::begins()) }
    }

    #[cfg(any(test, feature = "test-fixtures"))]
    pub(crate) fn room_only(room: Uuid) -> Option<Self> {
        Some(Self::native(room))
    }

    pub(crate) fn native(room: Uuid) -> Self {
        Self { room, visit: None }
    }
}

/// One continuous choice to hear or see a publication: another each time she opens it. Closing and opening again can leave its
/// producer and its clock as they were, so this is what tells what still comes of the first from what comes of the second.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChannelGrant {
    pub(crate) attendance: Attendance,
    choice: Stay,
}

impl ChannelGrant {
    pub(crate) fn begins(attendance: Attendance) -> Self {
        Self { attendance, choice: Stay::begins() }
    }

    /// The room she chose. The publication itself retains the transport id.
    pub fn room(self) -> Uuid {
        self.attendance.room
    }
}

/// One of them, open to her.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Opened {
    pub of: Publication,
    pub kind: ChannelKind,
    pub opening: Opening,
    pub stay: Stay,
    pub grant: ChannelGrant,
    /// What was captured up to here was before it was hers: something noticed of it, still queued when she opened the
    /// channel, is not for her (Codex, 2026-12-27). On the producer's clock; `None` when it had nothing yet.
    pub after: Option<CaptureTime>,
}

/// Everything open to her.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Openings(pub Vec<Opened>);

impl Openings {
    /// A camera's audience and a mind's own continuous choice are distinct.
    pub(super) fn camera_at(&self, of: &Publication, opening: Opening, at: CaptureTime) -> Option<ChannelGrant> {
        self.0.iter().find(|item| {
            item.kind == ChannelKind::Camera && item.of == *of && item.opening == opening
                && item.after.is_none_or(|time| at.0 > time.0)
        }).map(|item| item.grant)
    }

    pub(super) fn keeps_camera(&self, grant: ChannelGrant) -> bool {
        self.0.iter().any(|item| item.kind == ChannelKind::Camera && item.grant == grant)
    }

    /// Whether what `opening` of `of` shows or says is hers to have. Its reader checks the audience too, at each delivery.
    pub fn holds(&self, of: &Publication, opening: Opening) -> bool {
        self.0.iter().any(|open| open.of == *of && open.opening == opening)
    }
}

/// What she asks an activity for.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Wanted {
    /// Every channel of a kind, those that begin later too.
    Every(ChannelKind),
    One(ChannelKind, Arc<str>),
}

/// Which channels of one kind she chose, by name.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Chosen {
    Only(HashSet<Arc<str>>),
    /// Every one, those that begin later too, but these: closed by name since.
    AllBut(HashSet<Arc<str>>),
}

impl Default for Chosen {
    fn default() -> Self {
        Self::Only(HashSet::new())
    }
}

impl Chosen {
    fn takes(&self, name: &str) -> bool {
        match self {
            Self::Only(these) => these.contains(name),
            Self::AllBut(these) => !these.contains(name),
        }
    }

    fn choose(&mut self, name: Arc<str>, wanted: bool) {
        match (self, wanted) {
            (Self::Only(these), true) | (Self::AllBut(these), false) => {
                these.insert(name);
            }
            (Self::Only(these), false) | (Self::AllBut(these), true) => {
                these.remove(&name);
            }
        }
    }
}

/// What she asks of one activity: the one answer to whether a channel there is wanted, for what she is given
/// ([`Wants::of`]) and for what is made at all (`channels::Asked`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Asks {
    voices: Chosen,
    cameras: Chosen,
    live_cameras: Chosen,
}

impl Default for Asks {
    fn default() -> Self {
        // Joining video brings its cameras into view. Merely belonging to a
        // room does not subscribe a mind to its other camera publications.
        Self { voices: Chosen::default(), cameras: Chosen::default(), live_cameras: Chosen::AllBut(HashSet::new()) }
    }
}

impl Asks {
    /// Whether she asks for the `kind` of channel called `name`.
    pub fn takes(&self, kind: ChannelKind, name: &str) -> bool {
        match kind {
            ChannelKind::Voice => self.voices.takes(name),
            ChannelKind::Camera => self.cameras.takes(name),
        }
    }

    pub(super) fn takes_in(&self, here: Attendance, kind: ChannelKind, name: &str) -> bool {
        if kind == ChannelKind::Camera && here.visit.is_some() { self.live_cameras.takes(name) }
        else { self.takes(kind, name) }
    }

    fn say(&mut self, wanted: &Wanted, open: bool) {
        let (Wanted::Every(kind) | Wanted::One(kind, _)) = wanted;
        let apply = |chosen: &mut Chosen| match (wanted, open) {
            (Wanted::Every(_), true) => *chosen = Chosen::AllBut(HashSet::new()),
            (Wanted::Every(_), false) => *chosen = Chosen::default(),
            (Wanted::One(_, name), open) => chosen.choose(Arc::clone(name), open),
        };
        match kind {
            ChannelKind::Voice => apply(&mut self.voices),
            ChannelKind::Camera => {
                apply(&mut self.cameras);
                apply(&mut self.live_cameras);
            }
        }
    }
}

/// Why what she asked is not taken.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum NotTaken {
    #[error("you are not in that activity")]
    NotAMember(Uuid),
    #[error("that is your own voice: you hear others, never yourself")]
    OwnVoice,
}

struct Staying {
    stay: Stay,
    asks: Asks,
    /// What is open to her now, each since it first was.
    open: Vec<Opened>,
}

/// Her activities, each with what she asks of it.
/// Available camera lifetimes and whether each is already selected. No frames,
/// grants or changing sample clocks enter the attention strip.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CameraOffers(HashMap<Uuid, HashMap<Opening, bool>>);

impl CameraOffers {
    pub fn newly_available(&self, previous: &Self, room: Uuid) -> bool {
        self.0.get(&room).is_some_and(|now| now.iter().any(|(id, selected)| {
            !selected && !previous.0.get(&room).is_some_and(|old| old.contains_key(id))
        }))
    }

    pub fn available(&self, room: Uuid) -> bool {
        self.0.get(&room).is_some_and(|now| now.values().any(|selected| !selected))
    }
}

/// The directory and a live call can change independently. Account for the
/// first unsatisfied condition during the same traversal as the grant.
#[derive(Default, Debug, PartialEq, Eq)]
pub(super) struct CameraReach {
    pub absent: usize,
    pub outside_activity: usize,
    pub available: usize,
    pub selected: usize,
}

pub struct Wants {
    /// The name her own voice goes by: "every voice" is every other's.
    own: Arc<str>,
    activities: HashMap<Uuid, Staying>,
    offers: CameraOffers,
}

impl Wants {
    pub fn of_mind(own: Arc<str>) -> Self {
        Self { own, activities: HashMap::new(), offers: CameraOffers::default() }
    }

    /// Whether the `kind` of channel called `name` is her own voice.
    fn is_own_voice(&self, kind: ChannelKind, name: &str) -> bool {
        kind == ChannelKind::Voice && *self.own == *name
    }

    /// The activities she is in, all of them. What she asked of one she left ends with that stay.
    pub fn members(&mut self, activities: &[Uuid]) {
        self.activities.retain(|activity, _| activities.contains(activity));
        for activity in activities {
            self.activities.entry(*activity).or_insert_with(|| Staying { stay: Stay::begins(), asks: Asks::default(), open: Vec::new() });
        }
    }

    pub fn open(&mut self, activity: Uuid, wanted: Wanted) -> Result<(), NotTaken> {
        if let Wanted::One(kind, name) = &wanted {
            if self.is_own_voice(*kind, name) {
                return Err(NotTaken::OwnVoice);
            }
        }
        self.activities.get_mut(&activity).ok_or(NotTaken::NotAMember(activity))?.asks.say(&wanted, true);
        Ok(())
    }

    /// She wants it no more. Of every voice, or every camera, she also lets go of those she had asked for by name; one
    /// closed by name stays closed while she keeps the others, and when it begins again, until she opens it.
    pub fn close(&mut self, activity: Uuid, wanted: &Wanted) -> Result<(), NotTaken> {
        self.activities.get_mut(&activity).ok_or(NotTaken::NotAMember(activity))?.asks.say(wanted, false);
        Ok(())
    }

    /// Everything she asks, by activity.
    pub fn asks(&self) -> HashMap<Uuid, Asks> {
        self.activities.iter().map(|(activity, staying)| (*activity, staying.asks.clone())).collect()
    }

    /// Read immediately after resolving the roster and channels in one pass.
    pub fn take_offers(&mut self) -> CameraOffers {
        std::mem::take(&mut self.offers)
    }

    /// What is open to her of what is `offered`.
    pub fn of<'a>(&mut self, attends: impl Fn(Uuid) -> Option<Attendance>, offered: impl IntoIterator<Item = &'a Offered>) -> Openings {
        self.resolve(attends, offered, &mut CameraReach::default())
    }

    pub(super) fn resolve<'a>(&mut self, attends: impl Fn(Uuid) -> Option<Attendance>, offered: impl IntoIterator<Item = &'a Offered>, reach: &mut CameraReach) -> Openings {
        self.offers.0.clear();
        let mut open = Vec::new();
        for channel in offered {
            let Some(attendance) = attends(channel.of.activity) else {
                if channel.kind == ChannelKind::Camera { reach.absent += 1; }
                continue;
            };
            let Some(staying) = self.activities.get(&attendance.room) else {
                if channel.kind == ChannelKind::Camera { reach.outside_activity += 1; }
                continue;
            };
            let selected = staying.asks.takes_in(attendance, channel.kind, &channel.of.channel);
            if channel.kind == ChannelKind::Camera {
                if selected { reach.selected += 1; } else { reach.available += 1; }
                self.offers.0.entry(attendance.room).or_default().insert(channel.opening, selected);
            }
            if !selected || self.is_own_voice(channel.kind, &channel.of.channel) {
                continue;
            }
            let Offered { of, kind, opening, newest } = channel;
            let held = staying.open.iter().find(|held| held.grant.attendance == attendance && held.of == *of && held.kind == *kind && held.opening == *opening);
            open.push(match held {
                Some(held) => held.clone(),
                None => Opened { of: of.clone(), kind: *kind, opening: *opening, stay: staying.stay, grant: ChannelGrant::begins(attendance), after: *newest }, // hers from now on
            });
        }
        for staying in self.activities.values_mut() {
            staying.open = open.iter().filter(|held| held.stay == staying.stay).cloned().collect();
        }
        Openings(open)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media::frame_block::camera;
    use continuum_frame::SourceId;
    use std::num::NonZeroU32;

    #[test]
    fn live_attendance_and_activity_membership_must_intersect_before_a_camera_is_offered() {
        let room = Uuid::from_u128(5);
        let call = Uuid::from_u128(9);
        let camera = offered(call, "desk", ChannelKind::Camera);
        let voice = offered(call, "desk", ChannelKind::Voice);
        let mut wants = Wants::of_mind("viewer".into());
        let mut reach = CameraReach::default();
        let attendee = Attendance::joined(room);
        wants.members(&[call]);
        assert!(wants.resolve(|_| Some(attendee), [&camera, &voice], &mut reach).0.is_empty());
        assert_eq!(reach, CameraReach { outside_activity: 1, ..Default::default() });
        assert!(!wants.take_offers().available(room));
        wants.members(&[room]);
        let mut reach = CameraReach::default();
        assert!(wants.resolve(|_| None, [&camera, &voice], &mut reach).0.is_empty());
        assert_eq!(reach.absent, 1);
        assert!(!wants.take_offers().available(room));
        let initial = wants.resolve(|_| Some(attendee), [&camera, &voice], &mut reach);
        assert_eq!(names(&initial), ["desk"]);
        assert_eq!(initial.0[0].kind, ChannelKind::Camera);
        assert!(wants.asks()[&room].takes_in(attendee, ChannelKind::Camera, "desk"));
        wants.close(room, &Wanted::One(ChannelKind::Camera, "desk".into())).unwrap();
        assert!(!wants.asks()[&room].takes_in(attendee, ChannelKind::Camera, "desk"));
        assert!(wants.asks()[&room].takes_in(attendee, ChannelKind::Camera, "other"));
        let mut reach = CameraReach::default();
        assert!(wants.resolve(|_| Some(attendee), [&camera], &mut reach).0.is_empty());
        assert!(wants.take_offers().available(room));
        assert_eq!(reach.available, 1);
        wants.open(room, Wanted::Every(ChannelKind::Camera)).unwrap();
        assert_eq!(wants.resolve(|_| Some(attendee), [&camera], &mut reach).0.len(), 1);
        assert_eq!(reach.selected, 1);
    }

    #[test]
    fn camera_availability_is_scoped_and_never_opens_a_channel() {
        let room = Uuid::from_u128(7);
        let mut wants = Wants::of_mind("viewer".into());
        let cam = offered(room, "desk", ChannelKind::Camera);
        let empty = CameraOffers::default();
        wants.of(Attendance::room_only, [&cam]);
        assert_eq!(wants.take_offers(), empty);
        wants.members(&[room]);
        wants.of(|_| None, [&cam]);
        assert_eq!(wants.take_offers(), empty);
        assert!(wants.of(Attendance::room_only, [&cam]).0.is_empty());
        let first = wants.take_offers();
        assert!(first.newly_available(&empty, room));
        assert!(!first.newly_available(&first, room));
        wants.open(room, Wanted::Every(ChannelKind::Camera)).unwrap();
        assert_eq!(wants.of(Attendance::room_only, [&cam]).0.len(), 1);
        let selected = wants.take_offers();
        assert!(!selected.available(room));
        assert!(!first.newly_available(&selected, room));
        let replacement = offered(room, "desk", ChannelKind::Camera);
        wants.close(room, &Wanted::Every(ChannelKind::Camera)).unwrap();
        wants.of(Attendance::room_only, [&replacement]);
        assert!(wants.take_offers().newly_available(&first, room));
    }

    fn offered(activity: Uuid, channel: &str, kind: ChannelKind) -> Offered {
        let size = NonZeroU32::new(8).zip(NonZeroU32::new(6)).unwrap();
        Offered { of: Publication { activity, channel: channel.into() }, kind, opening: camera(SourceId(1), size, 1).unwrap().opening(), newest: None }
    }

    fn names(open: &Openings) -> Vec<&str> {
        open.0.iter().map(|open| &*open.of.channel).collect()
    }

    // what this catches (Codex, 2026-12-27): a voice that begins after she asked for every voice, never opened; a camera
    // opened by an ask for voices; and one she never asked for, or of an activity she is not in, opened to her.
    #[test]
    fn she_has_open_what_she_asked_for_and_what_begins_later() {
        let (meeting, line) = (Uuid::new_v4(), Uuid::new_v4());
        let mut wants = Wants::of_mind("me".into());
        wants.members(&[meeting]);
        assert_eq!(wants.open(line, Wanted::Every(ChannelKind::Voice)), Err(NotTaken::NotAMember(line)));
        wants.open(meeting, Wanted::Every(ChannelKind::Voice)).unwrap();
        wants.open(meeting, Wanted::One(ChannelKind::Camera, "door".into())).unwrap();
        let (asha, door, yard) = (offered(meeting, "asha", ChannelKind::Voice), offered(meeting, "door", ChannelKind::Camera), offered(meeting, "yard", ChannelKind::Camera));
        let elsewhere = offered(line, "belt", ChannelKind::Voice);
        assert_eq!(names(&wants.of(Attendance::room_only, [&door, &yard, &elsewhere])), ["door"]);
        assert_eq!(names(&wants.of(Attendance::room_only, [&door, &yard, &elsewhere, &asha])), ["door", "asha"]);
    }

    // what this catches: an ask that comes back with her when she left and returned, a grant of the first stay read as the
    // second's, and what is said of a camera since replaced taken as this one's.
    #[test]
    fn a_stay_ends_with_what_she_asked_in_it_and_an_opening_is_only_itself() {
        let (meeting, other) = (Uuid::new_v4(), Uuid::new_v4());
        let mut wants = Wants::of_mind("me".into());
        wants.members(&[meeting, other]);
        wants.open(meeting, Wanted::Every(ChannelKind::Camera)).unwrap();
        let (door, replaced) = (offered(meeting, "door", ChannelKind::Camera), offered(meeting, "door", ChannelKind::Camera));
        let first = wants.of(Attendance::room_only, [&door]);
        assert!(first.holds(&door.of, door.opening) && !first.holds(&door.of, replaced.opening));
        wants.members(&[meeting, other]);
        assert_eq!(wants.of(Attendance::room_only, [&door]), first, "told again that she is here: the same stay");
        wants.members(&[other]);
        assert_eq!(wants.of(Attendance::room_only, [&door]), Openings::default());
        wants.members(&[meeting, other]);
        assert_eq!(wants.of(Attendance::room_only, [&door]), Openings::default(), "she asks again, or has none");
        wants.open(meeting, Wanted::Every(ChannelKind::Camera)).unwrap();
        assert_ne!(wants.of(Attendance::room_only, [&door]).0[0].stay, first.0[0].stay);
    }

    // what this catches (Codex): what a camera saw before she opened it told to her as new, and the moment it became hers
    // moving on with every entry, so that nothing of it ever is.
    #[test]
    fn a_channel_is_hers_from_the_moment_she_opened_it() {
        let meeting = Uuid::new_v4();
        let mut wants = Wants::of_mind("me".into());
        wants.members(&[meeting]);
        let door = offered(meeting, "door", ChannelKind::Camera);
        let at = |newest| [Offered { newest: Some(CaptureTime(newest)), ..door.clone() }];
        let every = Wanted::Every(ChannelKind::Camera);
        wants.of(Attendance::room_only, &at(5));
        wants.open(meeting, Wanted::Every(ChannelKind::Camera)).unwrap();
        assert_eq!(wants.of(Attendance::room_only, &at(7)).0[0].after, Some(CaptureTime(7)));
        assert_eq!(wants.of(Attendance::room_only, &at(9)).0[0].after, Some(CaptureTime(7)), "still from when she opened it");
        wants.close(meeting, &every).unwrap();
        wants.of(Attendance::room_only, &at(11));
        wants.open(meeting, every).unwrap();
        let again = wants.of(Attendance::room_only, &at(13));
        assert_eq!(again.0[0].after, Some(CaptureTime(13)), "opened again is from then");
        // (Codex on #6631) closed and opened again while it showed nothing new: the same stay, the same moment, another grant
        assert_eq!(wants.of(Attendance::room_only, &at(13)), again, "held without a break, it is the one she was given");
        wants.close(meeting, &Wanted::Every(ChannelKind::Camera)).unwrap();
        wants.of(Attendance::room_only, &at(13));
        wants.open(meeting, Wanted::Every(ChannelKind::Camera)).unwrap();
        let anew = wants.of(Attendance::room_only, &at(13));
        assert_eq!((anew.0[0].stay, anew.0[0].after), (again.0[0].stay, again.0[0].after));
        assert_ne!(anew.0[0].grant, again.0[0].grant);
    }

    // what this catches (Codex on #6627): a camera she closed by name still open to her, and still made for her, because she
    // had opened every one: told it was closed while it watched on. Closed while it is not there, it is closed when it
    // begins; the others stay; she opens it again by name, or all of them; and leaving forgets it.
    #[test]
    fn one_closed_by_name_stays_closed_among_every_one() {
        let (meeting, other) = (Uuid::new_v4(), Uuid::new_v4());
        for kind in [ChannelKind::Camera, ChannelKind::Voice] {
            let mut wants = Wants::of_mind("me".into());
            wants.members(&[meeting, other]);
            let door = || Wanted::One(kind, "door".into());
            let (yard, both) = ([offered(meeting, "yard", kind)], [offered(meeting, "door", kind), offered(meeting, "yard", kind)]);
            let asked = |wants: &Wants, name: &str| wants.asks().get(&meeting).is_some_and(|asks| asks.takes(kind, name));
            wants.open(meeting, Wanted::Every(kind)).unwrap();
            assert_eq!(names(&wants.of(Attendance::room_only, &yard)), ["yard"]);
            wants.close(meeting, &door()).unwrap();
            assert_eq!(names(&wants.of(Attendance::room_only, &both)), ["yard"], "closed before it began");
            assert!(!asked(&wants, "door") && asked(&wants, "yard"), "nor is it made for her");
            wants.open(meeting, door()).unwrap();
            assert_eq!(names(&wants.of(Attendance::room_only, &both)), ["door", "yard"]);
            wants.close(meeting, &door()).unwrap();
            wants.open(meeting, Wanted::Every(kind)).unwrap();
            assert_eq!(names(&wants.of(Attendance::room_only, &both)), ["door", "yard"], "every one, said last, is every one");
            wants.close(meeting, &door()).unwrap();
            wants.members(&[other]);
            wants.members(&[meeting, other]);
            assert_eq!(wants.of(Attendance::room_only, &both), Openings::default());
            wants.open(meeting, Wanted::Every(kind)).unwrap();
            assert_eq!(names(&wants.of(Attendance::room_only, &both)), ["door", "yard"], "another stay, nothing closed in it");
        }
    }

    // what this catches: closing one voice that ends them all, and closing them all that leaves one she had named.
    #[test]
    fn closing_ends_what_it_names() {
        let meeting = Uuid::new_v4();
        let mut wants = Wants::of_mind("me".into());
        wants.members(&[meeting]);
        let one = |name: &str| Wanted::One(ChannelKind::Voice, name.into());
        let of = [offered(meeting, "asha", ChannelKind::Voice), offered(meeting, "anwen", ChannelKind::Voice)];
        wants.open(meeting, one("asha")).unwrap();
        wants.open(meeting, one("anwen")).unwrap();
        wants.close(meeting, &one("asha")).unwrap();
        assert_eq!(names(&wants.of(Attendance::room_only, &of)), ["anwen"]);
        wants.close(meeting, &Wanted::Every(ChannelKind::Voice)).unwrap();
        assert_eq!(wants.of(Attendance::room_only, &of), Openings::default());
    }

    // what this catches (Fable's trace, 2026-12-28): a mind handed her own voice, by name, or among "every voice" while
    // another listens to her and her ring is there. Her own camera is not her voice.
    #[test]
    fn she_never_hears_herself() {
        let room = Uuid::new_v4();
        let mut wants = Wants::of_mind("asha".into());
        wants.members(&[room]);
        assert_eq!(wants.open(room, Wanted::One(ChannelKind::Voice, "asha".into())), Err(NotTaken::OwnVoice));
        assert_eq!(wants.open(room, Wanted::Every(ChannelKind::Voice)), Ok(()));
        let open = wants.of(Attendance::room_only, &[offered(room, "asha", ChannelKind::Voice), offered(room, "benchy", ChannelKind::Voice)]);
        assert_eq!(names(&open), ["benchy"]);
        assert_eq!(wants.open(room, Wanted::One(ChannelKind::Camera, "asha".into())), Ok(()));
    }
}
