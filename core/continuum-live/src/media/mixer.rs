//! One call's voices mixed for the minds who hear them (SAGE-MEDIA.md, "The mixer"): each hears every voice she has open and
//! never her own, and minds who hear the same samples read the same ring.
//!
//! The arithmetic is `continuum_frame::Desk`. This part hands it each span where it lies, wakes when a slot is due, and
//! writes each mix as a voice of its own, so whatever hears a voice hears a mix. While nobody speaks it does not wake.

use std::collections::{BTreeMap, BTreeSet};
use std::num::NonZeroU32;
use std::sync::Arc;
use std::time::{Duration, Instant};

use continuum_flow::dataflow::{Snapshot, TopicName};
use continuum_flow::Qos;
use continuum_frame::{CaptureTime, Cut, Desk, Track, VoiceGeometry};
use continuum_frame_block::voice::VoiceWriter;
use continuum_sage::component::{Component, Ctx, Key, Source, State, StateReader, Wiring};
use tokio::sync::oneshot;
use uuid::Uuid;

use super::clock::{node_time, own_clock};
use super::frame_block::{Node, Opening, VoiceHeld, VoiceReader};
use super::rings::{Mark, Notes, Publication};
use super::voice_file::{Offers, Unoffered, VoiceFile};
use super::voice_ring::{Voice, VoiceRings};
use super::voice_ring_file::Place;

/// Which mix is hers.
#[derive(Clone, Debug, Default)]
pub struct HerMix {
    /// Where to hear it and from when; `None` until something she hears is said.
    pub at: Option<MixAt>,
    /// The voices she has open that are not in it, because they are not at the call's rate.
    pub unmixed: Vec<Publication>,
    /// Why there is none, when its ring was refused.
    pub refused: Option<Arc<Unoffered>>,
}

/// A mix's ring. Another one is another history: whoever encodes it begins anew.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MixAt {
    pub of: Publication,
    pub opening: Opening,
    pub since: CaptureTime,
}

pub enum Hears {
    /// `mind` hears these voices, which are never her own. Said again when what she has open changes.
    Opens { mind: Uuid, takes: BTreeSet<Publication>, answer: oneshot::Sender<StateReader<HerMix>> },
    Leaves(Uuid),
    /// Something was said somewhere, or a slot is due.
    Look,
}

impl From<Snapshot<Mark>> for Hears {
    fn from(_: Snapshot<Mark>) -> Self {
        Self::Look
    }
}

struct Ear {
    takes: BTreeSet<Publication>,
    mix: State<HerMix>,
}

/// A voice of the call as it is read.
struct Followed {
    opening: Opening,
    reader: VoiceReader,
    notes: Notes<Voice>,
    track: Track,
    /// The first sample frame not read yet; `None` when nothing had been said, and all of it is to come.
    next: Option<u64>,
}

struct Mix {
    writer: VoiceWriter,
    file: VoiceFile,
}

/// One call's mixer. It works for as long as it is held, and is held while someone hears the call.
pub struct Mixing {
    activity: Uuid,
    /// How every voice and every mix of the call is cut.
    shape: VoiceGeometry,
    /// How far back an encoder remembers, in sample frames.
    remembers: u64,
    voices: &'static VoiceRings,
    mixes: &'static VoiceRings,
    regions: Node,
    place: Place,
    desk: Desk<Publication, VoiceHeld>,
    followed: BTreeMap<Publication, Followed>,
    ears: BTreeMap<Uuid, Ear>,
    made: BTreeMap<BTreeSet<Publication>, Mix>,
    /// Names each mix: the next one's number.
    nth: u64,
}

/// What a call's mixer is made with.
pub struct Mixes {
    pub activity: Uuid,
    pub shape: VoiceGeometry,
    /// How long a slot waits for a late voice: everyone hears everything this much later, so it is measured.
    pub waits: Duration,
    /// How far back what encodes a mix remembers: a mind silent that long shares the whole again.
    pub remembers: Duration,
    pub voices: &'static VoiceRings,
    pub mixes: &'static VoiceRings,
    pub regions: Node,
    pub place: Place,
}

const HER_MIX: TopicName = TopicName("live/mix");

fn frames(rate: NonZeroU32, micros: u64) -> u64 {
    (u128::from(micros) * u128::from(rate.get()) / 1_000_000) as u64 // less than `micros` at any rate below a megahertz
}

impl Mixing {
    pub fn new(Mixes { activity, shape, waits, remembers, voices, mixes, regions, place }: Mixes) -> Self {
        let within = |time: Duration| frames(shape.rate, time.as_micros() as u64); // 2^64 us is 584,000 years
        let cut = Cut { slot: shape.span, waits: within(waits) };
        let (desk, remembers) = (Desk::new(cut), within(remembers));
        let (followed, ears, made) = Default::default();
        Self { activity, shape, remembers, voices, mixes, regions, place, desk, followed, ears, made, nth: 0 }
    }

    fn opens(&mut self, mind: Uuid, takes: BTreeSet<Publication>, answer: oneshot::Sender<StateReader<HerMix>>) {
        let begins = || Ear { takes: BTreeSet::new(), mix: State::of(Source::unnamed(HER_MIX, "live-mix"), HerMix::default()) };
        let ear = self.ears.entry(mind).or_insert_with(begins);
        ear.takes = takes;
        drop(answer.send(ear.mix.reader())); // one who no longer waits has gone, and will say so
    }

    /// Follow every voice the call has now, each from its newest span on, and read what each has said.
    fn read(&mut self) {
        let offered = self.voices.of_activity(self.activity);
        self.followed.retain(|of, voice| offered.iter().any(|ring| ring.of == *of && ring.opening == voice.opening));
        let mut unmixed = BTreeSet::new();
        for ring in offered {
            if (ring.reader.geometry().rate, ring.reader.geometry().channels) != (self.shape.rate, self.shape.channels) {
                unmixed.insert(ring.of);
                continue;
            }
            let of = ring.of.clone();
            let newest = ring.notes.lock().back().map(|newest| newest.span.first);
            let voice = self.followed.entry(of).or_insert_with(|| Followed {
                opening: ring.opening,
                next: newest,
                track: Track::new(self.shape.rate, ring.clock),
                reader: ring.reader,
                notes: ring.notes,
            });
            let said: Vec<_> = voice.notes.lock().iter().copied().filter(|note| voice.next.is_none_or(|next| note.span.first >= next)).collect();
            for note in said {
                voice.next = Some(note.span.end());
                // written over before it was read: it is in no mix, as a sound that did not arrive
                if let Some(held) = voice.reader.hold(note) {
                    self.desk.lay(&ring.of, voice.track.place(note.span), held);
                }
            }
        }
        for ear in self.ears.values_mut() {
            let hers: Vec<_> = ear.takes.intersection(&unmixed).cloned().collect();
            ear.mix.change(|mix| {
                let other = mix.unmixed != hers;
                mix.unmixed = hers;
                other
            });
        }
    }

    /// Write every slot that is due into each mix, and tell each mind whose mix is now another.
    fn write(&mut self, now: u64) {
        let Self { activity, shape, remembers, mixes, regions, place, desk, ears, made, nth, .. } = self;
        let ears: Vec<&Ear> = ears.values().collect();
        let takes: Vec<BTreeSet<Publication>> = ears.iter().map(|ear| ear.takes.clone()).collect();
        let takes: Vec<_> = takes.iter().map(|takes| move |voice: &Publication| takes.contains(voice)).collect();
        let mut used: Option<BTreeSet<_>> = None;
        desk.mix(now, &takes, *remembers, |mix| {
            let name = mix.left_out.clone();
            used.get_or_insert_default().insert(name);
            let Some(sum) = mix.sum else { return };
            let since = CaptureTime((u128::from(sum.from()) * 1_000_000 / u128::from(shape.rate.get())) as u64); // a time of this node's clock
            if !made.contains_key(mix.left_out) {
                *nth += 1;
                let of = Publication { activity: *activity, channel: format!("mix-{nth}").into() };
                match VoiceFile::open(Offers { of, rings: *mixes, regions: *regions, place: *place }, *shape, own_clock(Instant::now())) {
                    Ok((writer, file)) => {
                        let name = mix.left_out.clone();
                        made.insert(name, Mix { writer, file });
                    }
                    Err(why) => {
                        let why = Arc::new(why);
                        for place in mix.ears {
                            ears[*place].mix.change(|mix| {
                                (mix.at, mix.refused) = (None, Some(Arc::clone(&why)));
                                true
                            });
                        }
                        return;
                    }
                }
            }
            let Some(Mix { writer, file }) = made.get_mut(mix.left_out) else { return };
            // every slot held by a listener: this one is unsaid, and the next one's count tells each of them
            if let Ok(mut open) = writer.open(shape.span, since) {
                sum.write(open.samples());
                file.note(open.commit());
            }
            for place in mix.ears {
                ears[*place].mix.change(|mix| {
                    let another = mix.at.as_ref().is_none_or(|at| at.opening != file.opening());
                    if another {
                        (mix.at, mix.refused) = (Some(MixAt { of: file.of().clone(), opening: file.opening(), since }), None);
                    }
                    another
                });
            }
        });
        if let Some(used) = used {
            made.retain(|left_out, _| used.contains(left_out));
        }
    }
}

impl Component for Mixing {
    type Input = Hears;
    const NAME: &'static str = "live.mixer";
    const QOS: Qos = Qos::Interactive;

    fn wire(&self, wiring: &mut Wiring<'_, Self>) {
        wiring.watch_reader(self.voices.any());
        wiring.watch_reader(self.voices.offered());
    }

    async fn handle(&mut self, input: Hears, ctx: &mut Ctx<Self>) {
        match input {
            Hears::Opens { mind, takes, answer } => self.opens(mind, takes, answer),
            Hears::Leaves(mind) => drop(self.ears.remove(&mind)),
            Hears::Look => {}
        }
        self.read();
        let now = frames(self.shape.rate, node_time(Instant::now()).0);
        self.write(now);
        if let Some(due) = self.desk.due() {
            let left = due.saturating_sub(now) * 1_000_000 / u64::from(self.shape.rate.get()) + 1; // rounded up: woken early it would only look again
            ctx.after(Key::ONE, Duration::from_micros(left), Hears::Look);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::live::audio::mouth::Line;
    use crate::live::audio::own_voice::{Opens, OwnVoice};
    use crate::live::transport::bridge_client::Speaking;
    use crate::media::perception_registry::audience;
    use crate::media::rings::Ask;
    use crate::media::voice_file::cut;
    use crate::media::voice_ring_file::test_place;
    use continuum_blocks::{fixtures::Pages, TierKind};
    use continuum_bridge_protocol::Utterance;
    use continuum_flow::dataflow::OwnerId;
    use continuum_sage::component::{node, start};

    const REGIONS: Node = || Ok(Box::new(Pages(TierKind::Ram)));

    // what this catches: a mind who hears herself in a call, or not all of the others; two who are quiet given two mixes; and
    // a mix no mind can listen to as she does to a voice.
    #[tokio::test]
    async fn each_hears_the_others_and_never_herself_and_the_quiet_share_one_mix() {
        let (voices, mixes): (&'static VoiceRings, &'static VoiceRings) = (Box::leak(Box::default()), Box::leak(Box::default()));
        let (room, minds) = (Uuid::new_v4(), [(); 4].map(|()| Uuid::new_v4()));
        minds.map(|mind| audience::enters(room, mind));
        let [asha, benchy, delia, eitan] = minds;
        let of = |name: &str| Publication { activity: room, channel: name.into() };
        let opens = |mind: Uuid, name| {
            let by = Speaking { call: room.to_string(), user: mind.to_string() };
            OwnVoice::open(Opens { by, of: of(name), rings: voices, regions: REGIONS, place: test_place }, 16_000).expect("test: a voice")
        };
        let (ashas, benchys) = (opens(asha, "asha"), opens(benchy, "benchy"));
        let shape = cut(16_000).expect("test: a rate");
        let (waits, remembers) = (Duration::from_millis(40), Duration::from_secs(60));
        let mixer = start(Mixing::new(Mixes { activity: room, shape, waits, remembers, voices, mixes, regions: REGIONS, place: test_place }), node(), OwnerId(room), 0);
        let mut hears = Vec::new();
        for (mind, takes) in [(asha, vec!["benchy"]), (benchy, vec!["asha"]), (delia, vec!["asha", "benchy"]), (eitan, vec!["asha", "benchy"])] {
            let (answer, told) = oneshot::channel();
            assert!(mixer.teller().tell(Hears::Opens { mind, takes: takes.into_iter().map(of).collect(), answer }).await);
            hears.push((mind, told.await.expect("test: told")));
        }
        let line = |id, value| Line { utterance: Utterance(id), text: "said".into(), line: None, samples: vec![value; 16 * 400], tells: false };
        assert!(ashas.say(line(1, 700)).await && benchys.say(line(2, 90)).await);
        let mut heard = Vec::new();
        for (mind, mix) in &mut hears {
            let at = mix.wait_for(|mix| mix.at.is_some()).await.expect("test: the mixer works").at.clone().expect("test: waited for");
            let mut listen = mixes.listen(Ask { reader: *mind, of: at.of.clone() }, at.since).expect("test: she may listen");
            let (mut values, mut frames) = (BTreeSet::new(), 0);
            // a quarter of a second of it: both speak in all of that
            while frames < 4_000 {
                match listen.next().expect("test: still hers") {
                    Some(one) => {
                        frames += one.span.samples().len();
                        values.extend(one.span.samples().iter().copied().filter(|sample| *sample != 0));
                    }
                    None => tokio::time::sleep(Duration::from_millis(5)).await,
                }
            }
            heard.push((at.of, values));
        }
        assert_eq!((&heard[0].1, &heard[1].1), (&[90].into(), &[700].into()), "each of the two, the other alone");
        assert!(heard[2].1.contains(&790), "both at once: {:?}", heard[2].1);
        assert_eq!(heard[2], heard[3], "the same mix for the two who were quiet");
    }
}
