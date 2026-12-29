//! A mind's voice in one activity: her ring there, open while someone wants to hear her, and the mouth that says into it.
//!
//! It is what a listener reads whether or not a call was made or a person is present. Where a call plays the same words, the
//! call says when they are heard ([`Line::tells`]) and the ring says nothing twice.

use std::num::{NonZeroU16, NonZeroU32};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Instant;

use continuum_flow::dataflow::OwnerId;
use continuum_frame::{Generation, SourceId, VoiceGeometry};
use continuum_frame_block::voice::VoiceWriter;
use continuum_frame_block::RingError;
use continuum_sage::component::{node, start, Running};
use uuid::Uuid;

use super::mouth::{Anchor, Input, Line, Mouth, Piece, Said, Speaking as Mouthing};
use crate::live::transport::bridge_client::{heard, Speaking, VoiceHeard};
use crate::media::clock::own_clock;
use crate::media::camera_files::Unmade;
use crate::media::frame_block::{Node, Opening, Unheld};
use crate::media::voice_ring_file::{make, Place, VoiceRingFile, Wanted};
use crate::media::rings::{OpenedRing, Publication};
use crate::media::voice_ring::VoiceRings;

/// Spans a second: 20 ms each, the frame a call's audio is cut in, so a voice and a call are cut alike.
const SPANS_A_SECOND: u8 = 50;
/// The spans a ring keeps: 2 s of speech, what a listener may fall behind before it is told that it missed some.
const KEPT: NonZeroU16 = NonZeroU16::MIN.saturating_add(99);

/// Why she has no voice there.
#[derive(Debug, thiserror::Error)]
pub enum Voiceless {
    #[error("a voice of {0} samples a second cannot be cut in spans")]
    Rate(u32),
    #[error(transparent)]
    Ring(#[from] RingError),
    #[error(transparent)]
    Unheld(#[from] Unheld),
    #[error(transparent)]
    Unmade(#[from] Unmade),
}

/// How many spans a voice ring of `a_second` spans a second keeps: as long as her own does.
pub(crate) fn kept(a_second: u32) -> Option<NonZeroU16> {
    u16::try_from(a_second * u32::from(KEPT.get()) / u32::from(SPANS_A_SECOND)).ok().and_then(NonZeroU16::new)
}

pub struct OwnVoice {
    of: Publication,
    opening: Opening,
    rate: u32,
    rings: &'static VoiceRings,
    mouth: Running<Mouthing>,
}

/// Where a voice is opened, and whose.
pub struct Opens {
    pub by: Speaking,
    pub of: Publication,
    pub rings: &'static VoiceRings,
    pub regions: Node,
    pub place: Place,
}

impl OwnVoice {
    /// Open her voice at `rate` samples a second.
    pub fn open(Opens { by, of, rings, regions, place }: Opens, rate: u32) -> Result<Self, Voiceless> {
        static OPENED: AtomicU32 = AtomicU32::new(0);
        let a_second = NonZeroU32::new(rate).ok_or(Voiceless::Rate(rate))?;
        let span = u16::try_from(rate / u32::from(SPANS_A_SECOND)).ok().and_then(NonZeroU16::new).ok_or(Voiceless::Rate(rate))?;
        let geometry = VoiceGeometry { rate: a_second, channels: NonZeroU16::MIN, span, slots: KEPT };
        let source = SourceId(OPENED.fetch_add(1, Ordering::Relaxed)); // names the opening's file only: a listener asks by publication
        let wanted = Wanted { source, generation: Generation(1), geometry };
        let regions = regions().map_err(Unheld::Node)?;
        // the name goes as soon as her mouth has the file mapped: readers and mouth keep it without one
        let VoiceRingFile { reader, ring, names: _names } = make(place().map_err(Unmade::File)?, regions.as_ref(), wanted)?;
        let writer = VoiceWriter::fill(ring)?;
        let opening = reader.opening();
        let publication = of.clone();
        let now = Instant::now();
        let clock = own_clock(now);
        rings.open(publication, OpenedRing { reader, per_second: SPANS_A_SECOND, opened_by: opening, clock });
        let mouth = Mouth::new(writer, Anchor { at: now, captured: clock.captured }); // on the node's clock, as every voice here
        let told = {
            let of = of.clone();
            Box::new(move |said: Said| match said {
                Said::Begins(sentence) => drop(rings.begins(&of, opening, sentence)), // false once she closed: nobody is left to tell
                Said::Ends { from, to } => drop(rings.ends(&of, opening, from, to)),
                Said::Span(note) => drop(rings.note(&of, opening, note)),
                Said::Lost(_) => {} // the next span's own count tells every listener what it missed
                Said::Playout(playout) => heard(VoiceHeard::Played { by: by.clone(), playout }),
            })
        };
        let mouth = start(Mouthing { mouth, said: told }, node(), OwnerId(Uuid::nil()), 0);
        Ok(Self { of, opening, rate, rings, mouth })
    }

    /// What her samples must be at to be said here.
    pub fn rate(&self) -> u32 {
        self.rate
    }

    /// Say `line` after what she is saying. Ends once her mouth has taken it in, or false when this voice closed first and it
    /// never was. That it was heard is told by its playout, never by this. It is the caller's to run, apart from any voice but hers; her next line follows its end.
    pub fn say(&self, line: Line) -> impl std::future::Future<Output = bool> + Send + 'static {
        let mouth = self.mouth.teller();
        async move { mouth.tell(Input::Say(line)).await }
    }

    /// Say `piece` after what she has of its line. Taken in as [`Self::say`] is.
    pub fn more(&self, piece: Piece) -> impl std::future::Future<Output = bool> + Send + 'static {
        let mouth = self.mouth.teller();
        async move { mouth.tell(Input::More(piece)).await }
    }
}

impl Drop for OwnVoice {
    /// Her listeners are told; what one holds of her stays mapped until it lets go.
    fn drop(&mut self) {
        self.rings.close(&self.of, self.opening);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::live::audio::mouth::Rest;
    use crate::media::hearing::{HeardVoice, Said};
    use crate::media::openings::ChannelGrant;
    use crate::media::perception_registry::audience;
    use crate::media::rings::Ask;
    use crate::media::voice_ring::{Heeded, Listened, Listening};
    use continuum_blocks::{fixtures::Pages, TierKind};
    use continuum_bridge_protocol::Utterance;
    use continuum_frame::CaptureTime;
    use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver};

    /// `ms` of `value` at 16 kHz.
    fn line(id: u64, text: &str, value: i16, ms: usize) -> Line {
        Line { utterance: Utterance(id), text: text.into(), line: None, samples: vec![value; 16 * ms], rest: Rest::Nothing, tells: true }
    }

    /// `mind`'s voice in `room`, and what it is published as.
    fn voice(rings: &'static VoiceRings, room: Uuid, mind: Uuid, name: &str) -> (OwnVoice, Publication) {
        let of = Publication { activity: room, channel: name.into() };
        let by = Speaking { call: room.to_string(), user: mind.to_string() };
        let opens = Opens { by, of: of.clone(), rings, regions: || Ok(Box::new(Pages(TierKind::Ram))), place: crate::media::voice_ring_file::test_place };
        (OwnVoice::open(opens, 16_000).expect("test: her voice"), of)
    }

    /// What `reader` hears of `of`, a sentence at a time with its last sample, as a part of hers is told it.
    fn ear(rings: &VoiceRings, reader: Uuid, of: &Publication) -> (Running<Listening<impl FnMut(Heeded) + Send + 'static>>, UnboundedReceiver<(String, i16)>) {
        let (hears, heard) = unbounded_channel();
        let listen = rings.listen(Ask { reader, of: of.clone() }, CaptureTime(0)).expect("test: she may listen");
        let heeded = move |heeded| {
            if let Heeded::Span(Listened { span, words, .. }) = heeded {
                for said in words {
                    hears.send((said.sentence.text.to_string(), span.samples()[0])).expect("test: heard");
                }
            }
        };
        (start(Listening { listen, heeded }, node(), OwnerId(reader), 0), heard)
    }

    // what this catches (card f2252e5e): two minds in one room who cannot hear each other without a person's browser or a
    // call; one who must wait for the other to finish before she is heard; and a voice that goes on after she closed it.
    #[tokio::test]
    async fn two_minds_hear_each_other_at_once_with_no_call_and_no_person() {
        let rings: &'static VoiceRings = Box::leak(Box::default());
        let (room, asha, benchy) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
        [asha, benchy].map(|mind| audience::enters(room, mind));
        let ((ashas, of_asha), (benchys, of_benchy)) = (voice(rings, room, asha, "asha"), voice(rings, room, benchy, "benchy"));
        let ((_benchys_ear, mut to_benchy), (_ashas_ear, mut to_asha)) = (ear(rings, benchy, &of_asha), ear(rings, asha, &of_benchy));
        assert!(ashas.say(line(1, "It is up, and it took the whole night.", 7, 800)).await);
        assert!(benchys.say(line(2, "I see it.", 9, 60)).await);
        let first = tokio::select! {
            short = to_asha.recv() => short,
            long = to_benchy.recv() => panic!("benchy was heard only once asha had finished: {long:?}"),
        };
        assert_eq!(first, Some(("I see it.".to_owned(), 9)));
        assert_eq!(to_benchy.recv().await, Some(("It is up, and it took the whole night.".to_owned(), 7)));
        drop(ashas);
        assert!(rings.listen(Ask { reader: benchy, of: of_asha }, CaptureTime(0)).is_err(), "she closed her voice");
    }

    // what this catches (Codex, card 922a0d94): one who closes a voice and opens it again mid-sentence given its beginning as
    // if she had never turned away; what went by while it was closed counted as heard, or as not said yet; and a line of the
    // room said to her a second time.
    #[tokio::test]
    async fn one_who_turns_back_mid_sentence_hears_the_rest_and_knows_what_went_by() {
        let rings: &'static VoiceRings = Box::leak(Box::default());
        let (room, asha, benchy) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
        [asha, benchy].map(|mind| audience::enters(room, mind));
        let (ashas, of) = voice(rings, room, asha, "asha");
        let turns_to = |since: CaptureTime| {
            let (hears, heard) = tokio::sync::watch::channel(HeardVoice::of(&of, ChannelGrant::begins(crate::media::openings::Attendance::native(of.activity))));
            let listen = rings.listen(Ask { reader: benchy, of: of.clone() }, since).expect("test: she may listen");
            (start(Listening { listen, heeded: move |heeded| hears.send_modify(|voice| voice.heeds(&heeded)) }, node(), OwnerId(benchy), 0), heard)
        };
        assert!(ashas.say(Line { line: Some(5), ..line(1, "It is up, and it took the whole night.", 7, 800) }).await);
        let (ear, mut before) = turns_to(CaptureTime(0));
        before.wait_for(|voice| voice.line.as_ref().is_some_and(|line| line.heard > 1_600)).await.expect("test: she heard a tenth of a second");
        drop(ear);
        let newest = rings.channels().into_iter().find(|channel| channel.of == of).and_then(|channel| channel.newest).expect("test: it speaks");

        let (_ear, mut after) = turns_to(newest);
        let voice = after.wait_for(|voice| voice.line.as_ref().is_some_and(|line| line.said == Said::Whole)).await.expect("test: to its end").clone();
        let heard = voice.line.as_ref().expect("test: a line");
        assert!(heard.heard > 0 && heard.missed > 0, "{heard:?}");
        assert_eq!((Some(heard.heard + heard.missed), heard.line, voice.told()), (heard.frames, Some(5), None), "{heard:?}");
    }

    // what this catches (Codex on #6627): her last line left waiting until she speaks again when her mouth has no room for it,
    // said twice, or reported said once her voice had closed with it untaken.
    #[tokio::test]
    async fn every_line_is_taken_once_and_one_her_closed_voice_never_took_says_so() {
        let rings: &'static VoiceRings = Box::leak(Box::default());
        let (room, asha, benchy) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
        [asha, benchy].map(|mind| audience::enters(room, mind));
        let (voice, of) = voice(rings, room, asha, "asha");
        let (_ear, mut heard) = ear(rings, benchy, &of);
        // all but the first find her mouth full, and after the last she says nothing more
        for id in 1..=8 {
            assert!(voice.say(line(id, &id.to_string(), 7, 5)).await);
        }
        for id in 1..=8 {
            assert_eq!(heard.recv().await, Some((id.to_string(), 7)));
        }
        assert!(heard.try_recv().is_err(), "each once");
        let untaken = voice.say(line(9, "too late", 7, 5));
        drop(voice);
        assert!(!untaken.await);
    }
}
