//! The channels of this node's activities, and what its minds asked of them: what a producer reads to know whether anyone
//! wants what it would make. A voice nobody asked for is not synthesized, and has no ring.

use std::collections::HashMap;
use std::sync::LazyLock;

use parking_lot::Mutex;
use uuid::Uuid;

use super::luma_ring::{self, LumaRings};
use super::openings::{ChannelKind, Offered, Wanted, Wants};
use super::perception_registry::in_audience;
use super::rings::Publication;
use super::voice_ring::{self, VoiceRings};

/// What each mind asks of the activities she is in.
#[derive(Default)]
pub struct Asked(Mutex<HashMap<Uuid, Vec<(Uuid, Wanted)>>>);

impl Asked {
    /// All `mind` asks now.
    pub fn says(&self, mind: Uuid, wants: &Wants) {
        self.0.lock().insert(mind, wants.asks());
    }

    /// `mind` stopped: nothing is made for her.
    pub fn stopped(&self, mind: Uuid) {
        self.0.lock().remove(&mind);
    }

    /// Whether a mind other than `speaker`, in the activity now, asks for the voice or camera `of`.
    pub fn wanted(&self, of: &Publication, kind: ChannelKind, speaker: Uuid) -> bool {
        let asks = |asks: &[(Uuid, Wanted)]| asks.iter().any(|(activity, wanted)| *activity == of.activity && wanted.names(kind, &of.channel));
        let asked = self.0.lock();
        asked.iter().any(|(mind, hers)| *mind != speaker && asks(hers) && in_audience(of.activity, *mind) == Some(true))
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
    use crate::media::perception_registry::audience;

    // what this catches: a voice made for nobody, for the speaker's own ear, for one who asked for another's voice or for the
    // cameras, or for a mind who left the room or stopped; and one who asked for every voice not counted for this one.
    #[test]
    fn a_voice_is_wanted_while_someone_else_in_the_room_asks_for_it() {
        let (meeting, asha, benchy) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
        [asha, benchy].map(|mind| audience::enters(meeting, mind));
        let (asked, voice) = (Asked::default(), Publication { activity: meeting, channel: "asha".into() });
        let wanted = || asked.wanted(&voice, ChannelKind::Voice, asha);
        let says = |mind, asks: &[Wanted]| {
            let mut wants = Wants::default();
            wants.members(&[meeting]);
            for wanted in asks {
                wants.open(meeting, wanted.clone()).unwrap();
            }
            asked.says(mind, &wants);
        };
        let one = |name: &str| Wanted::One(ChannelKind::Voice, name.into());
        assert!(!wanted());
        says(asha, &[Wanted::Every(ChannelKind::Voice)]);
        says(benchy, &[one("eitan"), Wanted::Every(ChannelKind::Camera)]);
        assert!(!wanted(), "her own ear, another's voice, and the cameras");
        says(benchy, &[one("asha")]);
        assert!(wanted());
        says(benchy, &[Wanted::Every(ChannelKind::Voice)]);
        assert!(wanted());
        audience::leaves(meeting, benchy);
        assert!(!wanted(), "she left the room");
        audience::enters(meeting, benchy);
        asked.stopped(benchy);
        assert!(!wanted(), "she stopped");
    }
}
