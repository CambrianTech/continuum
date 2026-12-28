//! Voices summed into one thing to hear (SAGE-MEDIA.md, "The mixer").
//!
//! Every voice is laid on one timeline, counted in sample frames, and read where it lies: a span is added to the slot it
//! falls in, or to the two it straddles. A listener never hears her own voice: it is taken out of the sum by whose it is,
//! before the sum is brought into a sample's range, so a sum that was too loud for a sample leaves no echo of her in it.

use std::collections::{BTreeMap, BTreeSet};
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
}
