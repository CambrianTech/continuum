//! What a call hears of the minds in it, as the bridge plays it, said on the node's bus (card 0878ec5d).

use std::collections::{HashMap, VecDeque};
use std::sync::OnceLock;

use continuum_bridge_protocol::Playout;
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

/// Say `heard`. An emit never waits.
pub(super) fn say(heard: VoiceHeard) {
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

/// Each mind's utterances sent and not heard yet, in the order sent: with its mouthing, or `None` for audio that is not
/// speech. Taken as each begins, so her lips move with what is heard and never with what was queued.
#[derive(Default)]
pub(super) struct Mouths(Mutex<HashMap<Speaking, VecDeque<Option<Mouthing>>>>);

impl Mouths {
    /// Put `mouthing` behind what was sent before it and send it, as one act: two sends of one mind never swap.
    pub(super) fn sent<E>(&self, by: Speaking, mouthing: Option<Mouthing>, send: impl FnOnce() -> Result<(), E>) -> Result<(), E> {
        let mut held = self.0.lock();
        let queue = held.entry(by).or_default();
        queue.push_back(mouthing);
        let sent = send();
        if sent.is_err() {
            queue.pop_back();
        }
        sent
    }

    /// Her next utterance begins to be heard: what her face does with it.
    pub(super) fn began(&self, by: &Speaking) -> Option<Mouthing> {
        self.0.lock().get_mut(by)?.pop_front()?
    }

    /// The bridge that was to play them is gone.
    pub(super) fn clear(&self) {
        self.0.lock().clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mouthing(text: &str) -> Mouthing {
        Mouthing { text: text.into(), samples: Vec::new(), sample_rate: 16_000, duration_ms: 1 }
    }

    fn by(user: &str) -> Speaking {
        Speaking { call: "call".into(), user: user.into() }
    }

    // what this catches: lips that move with the wrong sentence, after audio that is not speech, a send the bridge refused,
    // or another mind's voice in between.
    #[test]
    fn each_utterance_is_mouthed_as_it_begins_and_only_then() {
        let mouths = Mouths::default();
        let ok = || Ok::<(), ()>(());
        mouths.sent(by("her"), Some(mouthing("one")), ok).expect("test: sent");
        mouths.sent(by("her"), None, ok).expect("test: sent");
        mouths.sent(by("him"), Some(mouthing("his")), ok).expect("test: sent");
        assert!(mouths.sent(by("her"), Some(mouthing("lost")), || Err(())).is_err());
        mouths.sent(by("her"), Some(mouthing("two")), ok).expect("test: sent");
        let next = |user| mouths.began(&by(user)).map(|mouthing| mouthing.text);
        assert_eq!(next("her").as_deref(), Some("one"));
        assert_eq!(next("her"), None, "a sound that is not speech moves no lips");
        assert_eq!(next("her").as_deref(), Some("two"), "the refused one is not heard");
        assert_eq!(next("him").as_deref(), Some("his"));
        assert_eq!(next("nobody"), None);
    }
}
