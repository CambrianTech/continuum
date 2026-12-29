//! The voices of this node's minds that are open now, each only while someone wants to hear it.
//!
//! A voice is opened by its first line for someone, and closed as the last of them lets go of it, whether or not she speaks
//! again: whoever holds this is woken by `channels::Asked::moved` and calls [`OwnVoices::keep_wanted`].

use std::collections::HashMap;

use uuid::Uuid;

use super::own_voice::{Opens, OwnVoice, Voiceless};
use crate::live::transport::bridge_client::Speaking;
use crate::media::channels::Channels;
use crate::media::frame_block::Node;
use crate::media::openings::ChannelKind;
use crate::media::rings::Publication;

/// Whose voice, and where she is heard.
#[derive(Clone, Debug)]
pub struct Speaks {
    pub by: Speaking,
    pub speaker: Uuid,
    pub of: Publication,
}

struct Held {
    speaks: Speaks,
    voice: OwnVoice,
}

pub struct OwnVoices {
    channels: Channels,
    regions: Node,
    held: HashMap<Speaking, Held>,
}

impl OwnVoices {
    pub fn new(channels: Channels, regions: Node) -> Self {
        Self { channels, regions, held: HashMap::new() }
    }

    /// Whether anyone but her asks to hear her there.
    pub fn wanted(&self, of: &Publication, speaker: Uuid) -> bool {
        self.channels.asked.wanted(of, ChannelKind::Voice, speaker)
    }

    /// Close every voice nobody asks for any more.
    pub fn keep_wanted(&mut self) {
        let asked = self.channels.asked;
        self.held.retain(|_, Held { speaks, .. }| asked.wanted(&speaks.of, ChannelKind::Voice, speaks.speaker));
    }

    /// Her voice there at `rate`, opened if it is not open at that rate.
    pub fn at(&mut self, speaks: Speaks, rate: u32) -> Result<&mut OwnVoice, Voiceless> {
        let by = speaks.by.clone();
        if self.held.get(&by).is_none_or(|held| held.voice.rate() != rate) {
            let (key, hers, of) = (by.clone(), by.clone(), speaks.of.clone());
            let opens = Opens { by: hers, of, rings: self.channels.voices, regions: self.regions, place: crate::media::voice_ring_file::node_place };
            let voice = OwnVoice::open(opens, rate)?;
            self.held.insert(key, Held { speaks, voice });
        }
        self.held.get_mut(&by).map(|held| &mut held.voice).ok_or(Voiceless::Rate(rate))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::live::audio::mouth::{Line, Rest};
    use crate::media::channels::Asked;
    use crate::media::luma_ring::LumaRings;
    use crate::media::openings::{Wanted, Wants};
    use crate::media::perception_registry::audience;
    use crate::media::voice_ring::VoiceRings;
    use continuum_blocks::{fixtures::Pages, TierKind};
    use continuum_bridge_protocol::Utterance;

    // what this catches (Codex on #6627): a voice whose last listener closed it after her last line, open for as long as the
    // node runs because she says nothing more to notice it by; the change never told to whoever holds it; and a listener
    // who comes back given the ring that was closed. And
    // one who closes and opens again before anyone looked cut off from a voice that is wanted throughout.
    #[tokio::test]
    async fn a_voice_closes_as_its_last_listener_does_though_she_says_no_more() {
        let channels = Channels { speakers: Box::leak(Box::default()), voices: Box::leak(Box::<VoiceRings>::default()), cameras: Box::leak(Box::<LumaRings>::default()), asked: Box::leak(Box::<Asked>::default()) };
        let (room, asha, benchy) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
        [asha, benchy].map(|mind| audience::enters(room, mind));
        let of = Publication { activity: room, channel: "asha".into() };
        let speaks = || Speaks { by: Speaking { call: room.to_string(), user: asha.to_string() }, speaker: asha, of: of.clone() };
        let every = Wanted::Every(ChannelKind::Voice);
        let mut hers = Wants::of_mind("me".into());
        hers.members(&[room]);
        let mut voices = OwnVoices::new(channels, || Ok(Box::new(Pages(TierKind::Ram))));
        let opening = || channels.voices.channels().into_iter().find(|channel| channel.of == of).map(|channel| channel.opening);

        hers.open(room, Wanted::Every(ChannelKind::Voice)).unwrap();
        channels.asked.says(benchy, &hers);
        let line = || Line { utterance: Utterance(1), text: "It is up.".into(), line: None, samples: vec![7; 160], rest: Rest::Nothing, tells: true };
        assert!(voices.at(speaks(), 16_000).unwrap().say(line()).await);
        let first = opening().expect("test: her voice is open");
        voices.keep_wanted();
        assert_eq!(opening(), Some(first), "while someone hears it");
        hers.close(room, &every).unwrap();
        channels.asked.says(benchy, &hers);
        hers.open(room, Wanted::Every(ChannelKind::Voice)).unwrap();
        channels.asked.says(benchy, &hers);
        voices.keep_wanted();
        assert_eq!(opening(), Some(first), "closed and opened again before it was looked at: the same voice");

        let (moved, before) = (channels.asked.moved(), channels.asked.moved().latest().map(|told| told.revision));
        hers.close(room, &every).unwrap();
        channels.asked.says(benchy, &hers);
        assert_ne!(moved.latest().map(|told| told.revision), before, "whoever holds her voice is told");
        voices.keep_wanted();
        assert_eq!(opening(), None);

        hers.open(room, every).unwrap();
        channels.asked.says(benchy, &hers);
        assert!(voices.at(speaks(), 16_000).unwrap().say(line()).await);
        assert!(opening().is_some_and(|now| now != first), "heard again, it is another opening");
    }
}
