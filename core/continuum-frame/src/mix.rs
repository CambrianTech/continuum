//! Voices summed into one thing to hear (SAGE-MEDIA.md, "The mixer").
//!
//! Every voice is laid on one timeline, counted in sample frames, and read where it lies: a span is added to the slot it
//! falls in, or to the two it straddles. A listener never hears her own voice: it is taken out of the sum by whose it is,
//! before the sum is brought into a sample's range, so a sum that was too loud for a sample leaves no echo of her in it.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::num::NonZeroU16;

/// One slot of the timeline as a sum. An `i32` holds 65,536 voices at full scale.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Slot {
    from: u64,
    sums: Vec<i32>,
}

impl Slot {
    /// A silent slot of `frames`, mono.
    pub fn new(frames: NonZeroU16) -> Self {
        Self { from: 0, sums: vec![0; usize::from(frames.get())] }
    }

    /// Silent again, from sample frame `from` of the timeline.
    pub fn begins(&mut self, from: u64) {
        self.from = from;
        self.sums.fill(0);
    }

    /// What `whole` is so far: to take a voice out of it.
    pub fn like(&mut self, whole: &Self) {
        self.from = whole.from;
        self.sums.clone_from(&whole.sums);
    }

    pub fn from(&self) -> u64 {
        self.from
    }

    /// The first sample frame after it.
    pub fn end(&self) -> u64 {
        self.from + self.sums.len() as u64
    }

    /// A voice's `samples`, the first of them at sample frame `at`: what of them is in this slot.
    pub fn add(&mut self, at: u64, samples: &[i16]) {
        self.each(at, samples, |sum, sample| *sum += i32::from(sample));
    }

    /// The same samples taken out again, exactly.
    pub fn take_out(&mut self, at: u64, samples: &[i16]) {
        self.each(at, samples, |sum, sample| *sum -= i32::from(sample));
    }

    fn each(&mut self, at: u64, samples: &[i16], apply: impl Fn(&mut i32, i16)) {
        let (from, to) = (at.max(self.from), (at + samples.len() as u64).min(self.end()));
        if from >= to {
            return;
        }
        let sums = self.sums.iter_mut().skip((from - self.from) as usize);
        let samples = samples.iter().skip((from - at) as usize).take((to - from) as usize);
        sums.zip(samples).for_each(|(sum, sample)| apply(sum, *sample));
    }

    /// Write it as samples: the one place a sum is brought into a sample's range.
    pub fn write(&self, out: &mut [i16]) {
        for (out, sum) in out.iter_mut().zip(&self.sums) {
            *out = (*sum).clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16;
        }
    }
}

/// Which voices have sounded, and when each last did.
///
/// It says who may share a mix. Two listeners hear the same samples until a voice that only one of them takes sounds; so
/// a mix is named by the voices that sounded and are left out of it, and everyone who leaves out only silence has the
/// whole.
#[derive(Clone, Debug)]
pub struct Sounded<V>(BTreeMap<V, u64>);

impl<V> Default for Sounded<V> {
    fn default() -> Self {
        Self(BTreeMap::new())
    }
}

impl<V: Ord + Clone> Sounded<V> {
    /// `voice` sounded, up to sample frame `until`.
    pub fn sounds(&mut self, voice: &V, until: u64) {
        match self.0.get_mut(voice) {
            Some(last) => *last = until.max(*last),
            None => drop(self.0.insert(voice.clone(), until)),
        }
    }

    /// The name of the mix for a listener who `takes` these voices (never her own). `remembers` is the sample frame
    /// before which whoever reads the mix has forgotten everything: a voice silent since then no longer tells two apart.
    pub fn left_out(&self, takes: impl Fn(&V) -> bool, remembers: u64) -> BTreeSet<V> {
        self.0.iter().filter(|(voice, last)| **last > remembers && !takes(voice)).map(|(voice, _)| voice.clone()).collect()
    }
}

/// A held span of a voice: its samples where the speaker wrote them.
pub trait Laid {
    fn samples(&self) -> &[i16];
}

/// How a mix is cut and how long it waits, in sample frames.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cut {
    pub slot: NonZeroU16,
    /// How long after a slot is over it is summed. A voice that comes later than this is not in it, and every listener
    /// hears everything this much later: it is measured from how far apart arrivals are, never chosen.
    pub waits: u64,
}

/// One slot of one mix.
pub struct Mixed<'a, V> {
    pub sum: &'a Slot,
    /// Which mix ([`Sounded`]): empty is the whole.
    pub left_out: &'a BTreeSet<V>,
    /// Who is in it: a sum has no speakers, so they are told beside it.
    pub speaking: Vec<&'a V>,
}

/// The voices of one call laid on its timeline, and the mixes made of them.
///
/// PURE: told the time. It holds each span only until its slot is summed, and copies none. A slot nobody spoke in is not
/// a slot of any mix: silence is the time between two, and costs nothing.
pub struct Desk<V, H> {
    cut: Cut,
    voices: BTreeMap<V, VecDeque<(u64, H)>>,
    sounded: Sounded<V>,
    /// Every slot that starts before this was summed.
    next: u64,
    whole: Slot,
    part: Slot,
}

impl<V: Ord + Clone, H: Laid> Desk<V, H> {
    pub fn new(cut: Cut) -> Self {
        Self { cut, voices: BTreeMap::new(), sounded: Sounded::default(), next: 0, whole: Slot::new(cut.slot), part: Slot::new(cut.slot) }
    }

    /// Lay a span of `voice`, its first sample at `at`. How many of its sample frames came too late to be heard.
    pub fn lay(&mut self, voice: &V, at: u64, span: H) -> u64 {
        let (len, late) = (span.samples().len() as u64, self.next.saturating_sub(at));
        if late >= len {
            return len;
        }
        match self.voices.get_mut(voice) {
            Some(spans) => spans.push_back((at, span)),
            None => drop(self.voices.insert(voice.clone(), VecDeque::from([(at, span)]))),
        }
        late
    }

    /// The start of the first slot anything is laid in.
    fn first(&self) -> Option<u64> {
        let slot = u64::from(self.cut.slot.get());
        let earliest = self.voices.values().flatten().map(|(at, _)| *at).min()?;
        Some((earliest / slot * slot).max(self.next))
    }

    /// When the next slot is to be summed; `None` while nothing is laid.
    pub fn due(&self) -> Option<u64> {
        Some(self.first()? + u64::from(self.cut.slot.get()) + self.cut.waits)
    }

    /// Sum every slot due at `now`, each once for every mix some of `ears` has: an ear is told by which voices it takes,
    /// never its owner's own. `remembers` as in [`Sounded::left_out`], in sample frames back from the slot.
    pub fn mix<E: Fn(&V) -> bool>(&mut self, now: u64, ears: &[E], remembers: u64, mut out: impl FnMut(Mixed<'_, V>)) {
        while let Some(from) = self.first().filter(|from| from + u64::from(self.cut.slot.get()) + self.cut.waits <= now) {
            self.whole.begins(from);
            let end = self.whole.end();
            let mut speaking = Vec::new();
            for (voice, spans) in &self.voices {
                let mut here = spans.iter().filter(|(at, span)| *at < end && at + span.samples().len() as u64 > from).peekable();
                if here.peek().is_some() {
                    speaking.push(voice);
                    self.sounded.sounds(voice, end);
                }
                here.for_each(|(at, span)| self.whole.add(*at, span.samples()));
            }
            let mixes: BTreeSet<_> = ears.iter().map(|ear| self.sounded.left_out(ear, from.saturating_sub(remembers))).collect();
            for left_out in &mixes {
                let heard: Vec<&V> = speaking.iter().copied().filter(|voice| !left_out.contains(voice)).collect();
                if heard.is_empty() {
                    continue;
                }
                let sum = if heard.len() == speaking.len() {
                    &self.whole
                } else {
                    self.part.like(&self.whole);
                    let out_of_it = left_out.iter().filter_map(|voice| self.voices.get(voice)).flatten();
                    out_of_it.for_each(|(at, span)| self.part.take_out(*at, span.samples()));
                    &self.part
                };
                out(Mixed { sum, left_out, speaking: heard });
            }
            self.next = end;
            self.voices.retain(|_, spans| {
                spans.retain(|(at, span)| at + span.samples().len() as u64 > end);
                !spans.is_empty()
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FRAMES: u16 = 320;

    fn slot(from: u64) -> Slot {
        let mut slot = Slot::new(NonZeroU16::new(FRAMES).expect("test: not zero"));
        slot.begins(from);
        slot
    }

    fn heard(slot: &Slot) -> Vec<i16> {
        let mut out = vec![0; usize::from(FRAMES)];
        slot.write(&mut out);
        out
    }

    /// A tone of `every` sample frames a period.
    fn tone(every: usize, loud: i16, frames: usize) -> Vec<i16> {
        (0..frames).map(|at| if at % every < every / 2 { loud } else { -loud }).collect()
    }

    // what this catches: a listener who hears any of herself, or less than all of the others.
    #[test]
    fn each_of_three_hears_exactly_the_other_two() {
        let voices = [tone(10, 900, 320), tone(16, 700, 320), tone(40, 500, 320)];
        let mut whole = slot(960);
        voices.iter().for_each(|voice| whole.add(960, voice));
        for (mine, voice) in voices.iter().enumerate() {
            let mut hers = slot(0);
            hers.like(&whole);
            hers.take_out(960, voice);
            let others: Vec<i16> = (0..320).map(|at| voices.iter().enumerate().filter(|(of, _)| *of != mine).map(|(_, voice)| voice[at]).sum()).collect();
            assert_eq!(heard(&hers), others);
        }
    }

    // what this catches: the sum clipped before her voice is taken out, which leaves her a distorted echo of herself.
    #[test]
    fn a_voice_at_full_scale_leaves_no_echo_of_itself() {
        let (loud, quiet) = (tone(10, i16::MAX, 320), tone(16, 300, 320));
        let mut whole = slot(0);
        whole.add(0, &loud);
        whole.add(0, &quiet);
        assert!(heard(&whole).contains(&i16::MAX), "too loud for a sample: brought into range where it is written");
        whole.take_out(0, &loud);
        assert_eq!(heard(&whole), quiet);
    }

    // what this catches: a span placed by when it arrived, one that straddles two slots losing a part of itself or said
    // twice, and one wholly outside a slot changing it.
    #[test]
    fn a_span_lands_where_it_was_said() {
        let said = tone(10, 100, 320);
        let (mut first, mut second, mut later) = (slot(0), slot(320), slot(640));
        for slot in [&mut first, &mut second, &mut later] {
            slot.add(200, &said);
        }
        assert_eq!([&heard(&first)[200..], &heard(&second)[..200]].concat(), said);
        assert!(heard(&first)[..200].iter().chain(&heard(&second)[200..]).chain(&heard(&later)).all(|sample| *sample == 0));
    }

    // what this catches: a mix for every listener where silent ones could share, a speaker given the mix that has her in
    // it, a listener with only some voices open given one she did not open, and one never let back to the whole.
    #[test]
    fn listeners_share_a_mix_until_a_voice_only_one_of_them_takes_sounds() {
        let mut sounded = Sounded::default();
        let everyone = 0..14u8;
        let names = |sounded: &Sounded<u8>, remembers| everyone.clone().map(|me| sounded.left_out(|voice| *voice != me, remembers)).collect::<BTreeSet<_>>();
        assert_eq!(names(&sounded, 0).len(), 1, "nobody has spoken");
        sounded.sounds(&3, 640);
        assert_eq!(names(&sounded, 0), [BTreeSet::new(), [3].into()].into(), "two, not fourteen");
        sounded.sounds(&5, 960);
        assert_eq!(sounded.left_out(|voice| *voice == 5, 0), [3].into(), "she opened only the fifth");
        assert_eq!(names(&sounded, 640), [BTreeSet::new(), [5].into()].into(), "the third is forgotten");
    }

    impl Laid for Vec<i16> {
        fn samples(&self) -> &[i16] {
            self
        }
    }

    /// Who is left out, who is in it, when, and its samples.
    type Made = (BTreeSet<u8>, Vec<u8>, u64, Vec<i16>);

    /// Every slot of every mix made by `now`.
    fn made(desk: &mut Desk<u8, Vec<i16>>, ears: &[u8], now: u64) -> Vec<Made> {
        let mut made = Vec::new();
        let ears: Vec<_> = ears.iter().map(|me| move |voice: &u8| voice != me).collect();
        desk.mix(now, &ears, u64::MAX, |mix| made.push((mix.left_out.clone(), mix.speaking.iter().map(|voice| **voice).collect(), mix.sum.from(), heard(mix.sum))));
        made
    }

    // what this catches: a mix that waits for a silent voice, one summed before a late voice is in, a late span moved to
    // the slot it came in, a mix per listener, and a speaker given spans of silence for her own speech.
    #[test]
    fn a_slot_is_summed_once_when_it_is_due_for_each_mix_there_is() {
        let slot = NonZeroU16::new(FRAMES).expect("test: not zero");
        let mut desk = Desk::new(Cut { slot, waits: 640 });
        let ears: Vec<u8> = (0..14).collect();
        assert_eq!(desk.due(), None, "nobody speaks: nothing to wake for");
        let (third, fifth) = (tone(10, 100, 320), tone(16, 70, 320));
        assert_eq!(desk.lay(&3, 3200, third.clone()), 0);
        assert_eq!(desk.due(), Some(3200 + 320 + 640));
        assert!(made(&mut desk, &ears, 4159).is_empty(), "not due");
        assert_eq!(desk.lay(&5, 3200, fifth.clone()), 0, "it came later and was said then");
        let sum: Vec<i16> = third.iter().zip(&fifth).map(|(a, b)| a + b).collect();
        assert_eq!(
            made(&mut desk, &ears, 4160),
            [
                ([].into(), vec![3, 5], 3200, sum),
                ([3].into(), vec![5], 3200, fifth.clone()),
                ([5].into(), vec![3], 3200, third.clone()),
            ],
        );
        assert_eq!((desk.due(), desk.lay(&5, 3000, fifth)), (None, 320), "all of it came after its slots were summed");
        assert_eq!(desk.lay(&3, 6400, third.clone()), 0);
        assert_eq!(made(&mut desk, &ears, 9000), [([].into(), vec![3], 6400, third.clone()), ([5].into(), vec![3], 6400, third)], "she alone speaks: hers has nothing");
    }

    // what this catches: a cost that grows with the square of the voices, reported where it is run.
    #[test]
    fn what_a_slot_costs() {
        for voices in [3u8, 7, 14] {
            let mut desk = Desk::new(Cut { slot: NonZeroU16::new(FRAMES).expect("test: not zero"), waits: 0 });
            let ears: Vec<u8> = (0..voices).collect();
            let slots = 500u64;
            let began = std::time::Instant::now();
            let mut mixes = 0;
            for slot in 0..slots {
                (0..voices).for_each(|voice| assert_eq!(desk.lay(&voice, slot * 320, tone(10, 100, 320)), 0));
                let ears: Vec<_> = ears.iter().map(|me| move |voice: &u8| voice != me).collect();
                desk.mix((slot + 1) * 320, &ears, u64::MAX, |_| mixes += 1);
            }
            assert_eq!(mixes, slots * u64::from(voices + 1).min(u64::from(voices)), "everyone speaks: one each");
            println!("{voices} voices all speaking: {:?} a slot, tones made included", began.elapsed() / slots as u32);
        }
    }
}
