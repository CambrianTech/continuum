//! What a call hears of the minds in it, as the bridge plays it, said on the node's bus (card 0878ec5d).

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::OnceLock;

use continuum_bridge_protocol::{Playout, Utterance};
use continuum_flow::dataflow::{Emitter, TopicName};
use parking_lot::Mutex;

/// Every moment of every mind's voice, in the order the bridge played it.
pub const PLAYOUT: TopicName = TopicName("live/voice/playout");

/// Whose voice, in which call.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Speaking {
    pub call: String,
    pub user: String,
}

/// One moment on [`PLAYOUT`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VoiceHeard {
    Played { by: Speaking, playout: Playout },
    /// The bridge's connection ended: nothing it was still to play is heard, in any call.
    BridgeGone,
}

/// The one utterance after the last: an id only, it orders nothing.
pub fn mint() -> Utterance {
    static MINTED: AtomicU64 = AtomicU64::new(1);
    Utterance(MINTED.fetch_add(1, Ordering::Relaxed))
}

/// Say `heard`. An emit never waits.
pub fn say(heard: VoiceHeard) {
    static SAID: OnceLock<Option<Mutex<Emitter<VoiceHeard>>>> = OnceLock::new();
    let emitter = SAID.get_or_init(|| continuum_sage::component::node().emitter::<VoiceHeard>(PLAYOUT).ok().map(Mutex::new));
    match emitter {
        Some(emitter) => {
            emitter.lock().emit(heard);
        }
        None => continuum_base::probe!(class = "live.voice.playout_unclaimed", heard = ?heard, "another producer holds live/voice/playout: what a call hears is not said"),
    }
}

/// What her face does while an utterance is heard.
pub struct Mouthing {
    pub(super) text: String,
    pub(super) samples: Vec<i16>,
    pub(super) sample_rate: u32,
    pub(super) duration_ms: u64,
}

/// She has an utterance sent and not begun yet: another is not taken until it is.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
#[error("what she was given to say before has not begun to be heard yet")]
pub struct StillUnheard;

/// The manager's text contract with its commands, at its one boundary.
impl From<StillUnheard> for String {
    fn from(unheard: StillUnheard) -> Self {
        unheard.to_string()
    }
}

/// An utterance sent and not answered yet.
pub(super) struct Waiting {
    pub(super) by: Speaking,
    /// `None` for audio that is not speech.
    pub(super) mouthing: Option<Mouthing>,
}

/// The utterances sent and not answered yet, by their ids: whose, and what her face does with each. The one door to a
/// voice, whoever asks (a reply, a command), so what waits in the bridge is at most one utterance a mind.
#[derive(Default)]
pub(super) struct Unheard(Mutex<HashMap<Utterance, Waiting>>);

impl Unheard {
    /// Take an utterance of `by`'s, to be sent now.
    pub(super) fn admit(&self, by: Speaking, mouthing: Option<Mouthing>) -> Result<Utterance, StillUnheard> {
        let mut waiting = self.0.lock();
        if waiting.values().any(|held| held.by == by) {
            return Err(StillUnheard);
        }
        let utterance = mint();
        waiting.insert(utterance, Waiting { by, mouthing });
        Ok(utterance)
    }

    /// `utterance` was answered, or never sent: whose it was, and what her face was to do with it.
    pub(super) fn answered(&self, utterance: Utterance) -> Option<Waiting> {
        self.0.lock().remove(&utterance)
    }

    /// The bridge that was to answer them is gone.
    pub(super) fn clear(&self) {
        self.0.lock().clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn by(user: &str) -> Speaking {
        Speaking { call: "call".into(), user: user.into() }
    }

    // what this catches: lips that move with another utterance's words, a second one queued behind one nobody has heard
    // (whoever sent it), one mind's voice held back by another's, or an answer of an older call taking a newer utterance.
    #[test]
    fn a_mind_has_one_utterance_unheard_and_each_is_answered_by_its_own_id() {
        let unheard = Unheard::default();
        let mouthing = |text: &str| Some(Mouthing { text: text.into(), samples: Vec::new(), sample_rate: 16_000, duration_ms: 1 });
        let words = |utterance| unheard.answered(utterance).and_then(|waiting| waiting.mouthing).map(|mouthing| mouthing.text);
        let one = unheard.admit(by("her"), mouthing("one")).expect("test: nothing waits");
        assert_eq!(unheard.admit(by("her"), None), Err(StillUnheard));
        let his = unheard.admit(by("him"), None).expect("test: his own");
        assert_eq!(words(his), None, "a sound that is not speech moves no lips");
        assert_eq!(words(one).as_deref(), Some("one"));
        let two = unheard.admit(by("her"), mouthing("two")).expect("test: the first was answered");
        assert_eq!(words(one), None, "answered again: it is nobody's");
        assert_eq!(words(two).as_deref(), Some("two"));
    }
}
