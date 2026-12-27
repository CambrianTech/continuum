//! Her ears: a listening part for each voice she has open, and what she hears of them all as one state on her bus,
//! `mind/hearing` (`continuum_live::media::hearing`).
//!
//! A voice she opens is listened to from then on, and one she closes, leaves or that ends is not: its part is dropped, so
//! nothing more of it reaches her. What each hears is written by that part itself, as it hears it.

use std::sync::Arc;

use continuum_flow::dataflow::Snapshot;
use continuum_flow::Qos;
use continuum_frame::CaptureTime;
use continuum_live::media::hearing::{HeardVoice, Hearing, HEARING};
use continuum_live::media::openings::{ChannelKind, Opened, Openings, OPENED};
use continuum_live::media::rings::Ask;
use continuum_live::media::voice_ring::{Heeded, Listening, VoiceRings};
use continuum_flow::dataflow::OwnerId;
use continuum_sage::component::{start, Bus, Component, Ctx, Key, Running, Source, State, StateReader, Taken, Wiring};
use continuum_sage::mind::{Family, MindPart, Says};
use uuid::Uuid;

pub(super) struct Heard(Arc<Openings>);

impl From<Snapshot<Openings>> for Heard {
    fn from(open: Snapshot<Openings>) -> Self {
        Self(open.value)
    }
}

type Told = Box<dyn FnMut(Heeded) + Send>;

pub(super) struct Ears {
    persona: Uuid,
    bus: Arc<Bus>,
    voices: &'static VoiceRings,
    ears: Vec<(Opened, Running<Listening<Told>>)>,
    hearing: State<Hearing>,
}

impl Ears {
    pub(super) fn new(persona: Uuid, bus: &Arc<Bus>, voices: &'static VoiceRings) -> Result<Self, Taken> {
        let hearing = State::of(Source::on(bus, HEARING, Key::ONE, "ears")?, Hearing::default());
        Ok(Self { persona, bus: Arc::clone(bus), voices, ears: Vec::new(), hearing })
    }

    pub(super) fn hearing(&self) -> StateReader<Hearing> {
        self.hearing.reader()
    }

    /// Listen to `voice` from when it was hers. None when it ended, or she left, since it was opened: her openings say so next.
    fn listen(&self, voice: &Opened) -> Option<Running<Listening<Told>>> {
        let ask = Ask { reader: self.persona, of: voice.of.clone() };
        let listen = self.voices.listen(ask, voice.after.unwrap_or(CaptureTime(0))).ok()?; // unwrap_or: it had said nothing yet, so all of it is hers
        let (hearing, opening) = (self.hearing.clone(), voice.opening);
        let heeded: Told = Box::new(move |heeded| {
            hearing.change(|hears| hears.voice(opening).map(|voice| voice.heeds(&heeded)).is_some());
        });
        Some(start(Listening { listen, heeded }, &self.bus, OwnerId(self.persona), 0))
    }
}

impl Component for Ears {
    type Input = Heard;
    const NAME: &'static str = "ears";
    const QOS: Qos = Qos::Interactive;

    fn wire(&self, wiring: &mut Wiring<'_, Self>) {
        wiring.watch::<Openings>(OPENED, Key::ONE);
    }

    async fn handle(&mut self, Heard(open): Heard, _: &mut Ctx<Self>) {
        let voices = || open.0.iter().filter(|channel| channel.kind == ChannelKind::Voice);
        // by opening and stay: one she closed and opened again, or came back to, is another hearing of it
        self.ears.retain(|(held, _)| voices().any(|voice| voice == held));
        let kept: Vec<_> = self.ears.iter().map(|(held, _)| held.opening).collect();
        self.hearing.change(|hears| hears.keep(&kept));
        for voice in voices() {
            if self.ears.iter().any(|(held, _)| held == voice) {
                continue;
            }
            // hers to hear before the part starts: its first word finds its place
            self.hearing.change(|hears| {
                hears.0.push(HeardVoice::of(&voice.of, voice.opening));
                true
            });
            if let Some(ear) = self.listen(voice) {
                self.ears.push((voice.clone(), ear));
            }
        }
    }
}

impl MindPart for Ears {
    const FAMILY: Family = Family::Sense;
    const SAYS: &'static [Says] = &[Says::her(HEARING)];
}
