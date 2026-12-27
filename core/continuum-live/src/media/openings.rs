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

/// One of them, open to her.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Opened {
    pub of: Publication,
    pub kind: ChannelKind,
    pub opening: Opening,
    pub stay: Stay,
    /// What was captured up to here was before it was hers: something noticed of it, still queued when she opened the
    /// channel, is not for her (Codex, 2026-12-27). On the producer's clock; `None` when it had nothing yet.
    pub after: Option<CaptureTime>,
}

impl Opened {
    /// The moment, on its producer's clock, that what it says or shows is hers from.
    pub fn since(&self) -> CaptureTime {
        self.after.unwrap_or(CaptureTime(0)) // unwrap_or: it had said nothing when she opened it, so all of it is hers
    }
}

/// Everything open to her.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Openings(pub Vec<Opened>);

impl Openings {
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

impl Wanted {
    /// Whether it asks for the `kind` of channel called `name`.
    pub fn names(&self, kind: ChannelKind, name: &str) -> bool {
        match self {
            Self::Every(wanted) => *wanted == kind,
            Self::One(wanted, channel) => *wanted == kind && **channel == *name,
        }
    }
}

/// She is not in the activity she asked it of.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("you are not in that activity")]
pub struct NotAMember(pub Uuid);

struct Staying {
    stay: Stay,
    wants: HashSet<Wanted>,
    /// What is open to her now, each since it first was.
    open: Vec<Opened>,
}

/// Her activities, each with what she asks of it.
#[derive(Default)]
pub struct Wants(HashMap<Uuid, Staying>);

impl Wants {
    /// The activities she is in, all of them. What she asked of one she left ends with that stay.
    pub fn members(&mut self, activities: &[Uuid]) {
        self.0.retain(|activity, _| activities.contains(activity));
        for activity in activities {
            self.0.entry(*activity).or_insert_with(|| Staying { stay: Stay::begins(), wants: HashSet::new(), open: Vec::new() });
        }
    }

    pub fn open(&mut self, activity: Uuid, wanted: Wanted) -> Result<(), NotAMember> {
        self.0.get_mut(&activity).ok_or(NotAMember(activity))?.wants.insert(wanted);
        Ok(())
    }

    /// She wants it no more. Of every voice, or every camera, she also lets go of those she had asked for by name.
    pub fn close(&mut self, activity: Uuid, wanted: &Wanted) -> Result<(), NotAMember> {
        let staying = self.0.get_mut(&activity).ok_or(NotAMember(activity))?;
        staying.wants.retain(|held| match (wanted, held) {
            (Wanted::Every(kind), Wanted::Every(of) | Wanted::One(of, _)) => kind != of,
            (one, held) => one != held,
        });
        Ok(())
    }

    /// Everything she asks, by activity.
    pub fn asks(&self) -> Vec<(Uuid, Wanted)> {
        self.0.iter().flat_map(|(activity, staying)| staying.wants.iter().map(|wanted| (*activity, wanted.clone()))).collect()
    }

    /// What is open to her of what is `offered`.
    pub fn of<'a>(&mut self, offered: impl IntoIterator<Item = &'a Offered>) -> Openings {
        let mut open = Vec::new();
        for channel in offered {
            let Some(staying) = self.0.get(&channel.of.activity) else { continue };
            if !staying.wants.iter().any(|wanted| wanted.names(channel.kind, &channel.of.channel)) {
                continue;
            }
            let Offered { of, kind, opening, newest } = channel;
            let since = staying.open.iter().find(|held| held.of == *of && held.opening == *opening).map(|held| held.after);
            open.push(Opened { of: of.clone(), kind: *kind, opening: *opening, stay: staying.stay, after: since.unwrap_or(*newest) }); // unwrap_or: hers from now on
        }
        for staying in self.0.values_mut() {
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
        let mut wants = Wants::default();
        wants.members(&[meeting]);
        assert_eq!(wants.open(line, Wanted::Every(ChannelKind::Voice)), Err(NotAMember(line)));
        wants.open(meeting, Wanted::Every(ChannelKind::Voice)).unwrap();
        wants.open(meeting, Wanted::One(ChannelKind::Camera, "door".into())).unwrap();
        let (asha, door, yard) = (offered(meeting, "asha", ChannelKind::Voice), offered(meeting, "door", ChannelKind::Camera), offered(meeting, "yard", ChannelKind::Camera));
        let elsewhere = offered(line, "belt", ChannelKind::Voice);
        assert_eq!(names(&wants.of([&door, &yard, &elsewhere])), ["door"]);
        assert_eq!(names(&wants.of([&door, &yard, &elsewhere, &asha])), ["door", "asha"]);
    }

    // what this catches: an ask that comes back with her when she left and returned, a grant of the first stay read as the
    // second's, and what is said of a camera since replaced taken as this one's.
    #[test]
    fn a_stay_ends_with_what_she_asked_in_it_and_an_opening_is_only_itself() {
        let (meeting, other) = (Uuid::new_v4(), Uuid::new_v4());
        let mut wants = Wants::default();
        wants.members(&[meeting, other]);
        wants.open(meeting, Wanted::Every(ChannelKind::Camera)).unwrap();
        let (door, replaced) = (offered(meeting, "door", ChannelKind::Camera), offered(meeting, "door", ChannelKind::Camera));
        let first = wants.of([&door]);
        assert!(first.holds(&door.of, door.opening) && !first.holds(&door.of, replaced.opening));
        wants.members(&[meeting, other]);
        assert_eq!(wants.of([&door]), first, "told again that she is here: the same stay");
        wants.members(&[other]);
        assert_eq!(wants.of([&door]), Openings::default());
        wants.members(&[meeting, other]);
        assert_eq!(wants.of([&door]), Openings::default(), "she asks again, or has none");
        wants.open(meeting, Wanted::Every(ChannelKind::Camera)).unwrap();
        assert_ne!(wants.of([&door]).0[0].stay, first.0[0].stay);
    }

    // what this catches (Codex): what a camera saw before she opened it told to her as new, and the moment it became hers
    // moving on with every entry, so that nothing of it ever is.
    #[test]
    fn a_channel_is_hers_from_the_moment_she_opened_it() {
        let meeting = Uuid::new_v4();
        let mut wants = Wants::default();
        wants.members(&[meeting]);
        let door = offered(meeting, "door", ChannelKind::Camera);
        let at = |newest| [Offered { newest: Some(CaptureTime(newest)), ..door.clone() }];
        let every = Wanted::Every(ChannelKind::Camera);
        wants.of(&at(5));
        wants.open(meeting, Wanted::Every(ChannelKind::Camera)).unwrap();
        assert_eq!(wants.of(&at(7)).0[0].after, Some(CaptureTime(7)));
        assert_eq!(wants.of(&at(9)).0[0].after, Some(CaptureTime(7)), "still from when she opened it");
        wants.close(meeting, &every).unwrap();
        wants.of(&at(11));
        wants.open(meeting, every).unwrap();
        assert_eq!(wants.of(&at(13)).0[0].after, Some(CaptureTime(13)), "opened again is from then");
    }

    // what this catches: closing one voice that ends them all, and closing them all that leaves one she had named.
    #[test]
    fn closing_ends_what_it_names() {
        let meeting = Uuid::new_v4();
        let mut wants = Wants::default();
        wants.members(&[meeting]);
        let one = |name: &str| Wanted::One(ChannelKind::Voice, name.into());
        let of = [offered(meeting, "asha", ChannelKind::Voice), offered(meeting, "anwen", ChannelKind::Voice)];
        wants.open(meeting, one("asha")).unwrap();
        wants.open(meeting, one("anwen")).unwrap();
        wants.close(meeting, &one("asha")).unwrap();
        assert_eq!(names(&wants.of(&of)), ["anwen"]);
        wants.close(meeting, &Wanted::Every(ChannelKind::Voice)).unwrap();
        assert_eq!(wants.of(&of), Openings::default());
    }
}
