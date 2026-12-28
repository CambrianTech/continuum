//! A bucket whose competence could not be read. Everything that keeps one competence from being learned twice (join, await,
//! reuse, fork) compares its signature, so without one it waits, its newest gene as it was; it never learns unguarded (the
//! 5090, 2026-12-26: a mint refused for memory left its bucket to learn with no hold and no join).
//!
//! It is read again when that can come out differently: its rows changed, serving is another engine, or the memory the
//! refusal named is there ([`Short::may_have`]). An unchanged board asks nothing again.

use std::sync::{Arc, Weak};

use super::super::{BucketKey, OwnedKind, TrainingTriggerState};
use super::{free_now, OnEngine, RowsSeen};
use crate::inference::learning::LearnPort;
use crate::resources::{Free, ResourceKind};

/// What a refusal for memory asked for, and what there was.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Wanted {
    pub(super) kind: ResourceKind,
    pub(super) requested: u64,
    pub(super) available: u64,
}

/// A bucket short of memory for its reading.
#[derive(Debug, Clone, Copy)]
struct Short {
    wanted: Wanted,
    /// The most that was free when a refused reading began. A reading takes memory of its own, so what it is refused at
    /// is less than what is free once it has ended, and that difference is no reason to read again (Codex on #6608).
    began_with: u64,
    /// Refused twice from about there: someone else's use for a while explains one refusal, not two.
    twice: bool,
}

impl Short {
    fn of(wanted: Wanted, began_with: u64, before: Option<Short>) -> Self {
        match before.filter(|before| before.wanted.kind == wanted.kind) {
            None => Self { wanted, began_with, twice: false },
            Some(before) => Self { wanted, began_with: began_with.max(before.began_with), twice: began_with < before.enough() },
        }
    }

    /// What a reading that began with `began_with` would have needed to begin with.
    fn enough(&self) -> u64 {
        self.began_with.saturating_add(self.wanted.requested.saturating_sub(self.wanted.available).max(1))
    }

    fn may_have(&self, free: &Free) -> bool {
        let Some(now) = free.kind(self.wanted.kind).map(|governed| governed.available) else { return false };
        now >= self.wanted.requested && now > self.wanted.available && (!self.twice || now >= self.enough())
    }
}

/// One reading of a competence: the rows it is read from, while `port` serves, and what was free when it began.
pub(super) struct Reading<'a> {
    pub(super) rows: RowsSeen,
    pub(super) port: &'a Arc<dyn LearnPort>,
    pub(super) free: Free,
}

pub(super) struct Unsigned {
    rows: RowsSeen,
    engine: Weak<dyn LearnPort>,
    /// `None`: refused for something other than memory, which no release answers.
    short: Option<Short>,
    /// Held by the operation that reads it again, for as long as it runs: a burst of releases starts one.
    reading: Weak<()>,
    /// A release that would have started one was said while it ran. It may have looked at the board before that and
    /// found too little, so it looks once more when it ends (Codex on #6608).
    woken: bool,
}

impl Unsigned {
    fn is_of(&self, read: &Reading<'_>) -> bool {
        self.rows == read.rows && std::ptr::addr_eq(self.engine.as_ptr(), Arc::as_ptr(read.port))
    }
}

impl TrainingTriggerState {
    /// Hold `key`, refused at `read`. What a release freed between the refusal and this was said before anything waited
    /// for it, so the board is read once more here; what it says from now on wakes the bucket (`on_free`).
    pub(super) fn hold_unsigned(self: &Arc<Self>, key: &BucketKey, read: Reading<'_>, wanted: Option<Wanted>) {
        let port = read.port;
        self.on_engine.unsigned(key, read, wanted);
        if self.on_engine.may_be_signed(&free_now(&self.authority)).contains(key) {
            self.read_apart(port, key);
        }
    }

    /// Seat `key` again as an operation of its own: a mint may embed for minutes, and neither another bucket nor the
    /// engine's answers wait for it (Codex on #6608). Its gate keeps two of them off one bucket.
    pub(super) fn read_apart(self: &Arc<Self>, port: &Arc<dyn LearnPort>, key: &BucketKey) {
        let Some(reading) = self.on_engine.begin_reading(key) else { return };
        let (state, port, key) = (Arc::clone(self), Arc::clone(port), key.clone());
        let persona = Some(key.persona_id);
        let operation = async move {
            state.seat_again(&port, &key).await;
            state.end_reading(&port, &key, reading);
        };
        match self.begin_operation(OwnedKind::Replan, persona, operation) {
            Ok(_answer) => {} // seat_again says what came of it
            Err(refused) => continuum_base::probe!(class = "training.on_engine.refused", persona = ?persona, refused = %refused,
                "a bucket could read its competence again as the trigger stopped; it stays pending for the next start"),
        }
    }
}

impl TrainingTriggerState {
    /// The reading of `key` that held `reading` is over: begun again only if a release was said meanwhile and the board
    /// still has what it wants. A board that did not move begins nothing.
    pub(super) fn end_reading(self: &Arc<Self>, port: &Arc<dyn LearnPort>, key: &BucketKey, reading: Arc<()>) {
        if self.on_engine.woken_while(key, reading) && self.on_engine.may_be_signed(&free_now(&self.authority)).contains(key) {
            self.read_apart(port, key);
        }
    }
}

impl OnEngine {
    /// `key`'s signature was refused at `read`.
    pub(super) fn unsigned(&self, key: &BucketKey, read: Reading<'_>, wanted: Option<Wanted>) {
        let mut held = self.unsigned.lock();
        let before = held.get(key).filter(|refused| refused.is_of(&read)).and_then(|refused| refused.short);
        let short = wanted.map(|wanted| {
            let began_with = read.free.kind(wanted.kind).map_or(wanted.available, |governed| governed.available); // a kind not governed is as free as its refusal said
            Short::of(wanted, began_with, before)
        });
        let (key, engine) = (key.clone(), Arc::downgrade(read.port));
        held.insert(key, Unsigned { rows: read.rows, engine, short, reading: Weak::new(), woken: false });
    }

    /// `key`'s competence was read.
    pub(super) fn signed(&self, key: &BucketKey) {
        self.unsigned.lock().remove(key);
    }

    /// Whether `read` would only be refused again.
    pub(super) fn still_unsigned(&self, key: &BucketKey, read: &Reading<'_>) -> bool {
        self.unsigned.lock().get(key).is_some_and(|refused| refused.is_of(read) && !refused.short.is_some_and(|short| short.may_have(&read.free)))
    }

    /// Whether any bucket waits for memory to read its competence in.
    pub(super) fn signatures_wait_for_memory(&self) -> bool {
        self.unsigned.lock().values().any(|refused| refused.short.is_some())
    }

    /// The buckets whose competence may be read in what is `free` now and that nothing reads yet.
    pub(super) fn may_be_signed(&self, free: &Free) -> Vec<BucketKey> {
        let held = self.unsigned.lock();
        let ready = held.iter().filter(|(_, refused)| refused.reading.strong_count() == 0 && refused.short.is_some_and(|short| short.may_have(free)));
        ready.map(|(key, _)| key).cloned().collect()
    }

    /// The buckets a release that leaves `free` wakes, each judged once under the one lock. One being read is not started
    /// again beside itself, and is told.
    pub(super) fn woken_by(&self, free: &Free) -> Vec<BucketKey> {
        let mut held = self.unsigned.lock();
        let ready = held.iter_mut().filter(|(_, refused)| refused.short.is_some_and(|short| short.may_have(free)));
        ready
            .filter_map(|(key, refused)| {
                refused.woken = refused.reading.strong_count() > 0;
                (!refused.woken).then_some(key)
            })
            .cloned()
            .collect()
    }

    /// End `key`'s `reading`: whether a release was said to it while it ran and `key` is still held. Under the one lock,
    /// so a release is either told to it or finds it over. A reading whose refusal was recorded meanwhile ends an entry
    /// that is gone; what stands there now is another's, with its own wakes, and is left alone.
    fn woken_while(&self, key: &BucketKey, reading: Arc<()>) -> bool {
        let mut held = self.unsigned.lock();
        let Some(refused) = held.get_mut(key).filter(|refused| refused.reading.ptr_eq(&Arc::downgrade(&reading))) else { return false };
        drop(reading);
        std::mem::take(&mut refused.woken)
    }

    /// The one reading of held `key`; `None` while another runs, or when it is held no longer.
    pub(super) fn begin_reading(&self, key: &BucketKey) -> Option<Arc<()>> {
        let mut held = self.unsigned.lock();
        let refused = held.get_mut(key).filter(|refused| refused.reading.strong_count() == 0)?;
        let reading = Arc::new(());
        refused.reading = Arc::downgrade(&reading);
        Some(reading)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::inference::learning::{Learning, Unavailable};
    use crate::resources::KindFree;
    use uuid::Uuid;

    struct Deaf;
    impl LearnPort for Deaf {
        fn tell(&self, _: Learning) -> Result<(), Unavailable> {
            Ok(())
        }
    }

    fn free(available: u64) -> Free {
        Free(vec![KindFree { kind: ResourceKind::Vram, capacity: 1_000, available, ceiling: 1_000 }])
    }

    fn key() -> BucketKey {
        BucketKey { persona_id: Uuid::nil(), trait_kind: "geography".into(), base_model: "qwen".into() }
    }

    /// `examples` read while `port` serves, begun with `available` free.
    fn read(examples: u64, port: &Arc<dyn LearnPort>, available: u64) -> Reading<'_> {
        Reading { rows: RowsSeen(vec![(Uuid::nil(), examples)]), port, free: free(available) }
    }

    fn wanted(available: u64) -> Option<Wanted> {
        Some(Wanted { kind: ResourceKind::Vram, requested: 400, available })
    }

    // what this catches (the 5090, 2026-12-26: 792 texts embedded over 141.8 s to be refused): a refused competence read
    // again on every wake while nothing changed, or one never read again when the memory it wanted is there, its rows
    // changed, or another engine serves.
    #[test]
    fn a_refused_competence_is_read_again_only_when_it_may_come_out_differently() {
        let (key, engine) = (key(), OnEngine::default());
        let (port, another): (Arc<dyn LearnPort>, Arc<dyn LearnPort>) = (Arc::new(Deaf), Arc::new(Deaf));

        assert!(!engine.still_unsigned(&key, &read(3, &port, 0)), "nothing was refused");
        engine.unsigned(&key, read(3, &port, 100), wanted(100));
        assert!(engine.signatures_wait_for_memory());
        for too_little in [100, 0, 399] {
            assert!(engine.still_unsigned(&key, &read(3, &port, too_little)), "{too_little} is less than it asked for");
            assert!(engine.may_be_signed(&free(too_little)).is_empty());
        }
        assert_eq!(engine.may_be_signed(&free(400)), vec![key.clone()]);
        assert!(!engine.still_unsigned(&key, &read(3, &port, 400)), "what it asked for is free");
        assert!(!engine.still_unsigned(&key, &read(4, &port, 0)), "a new example is a new competence");
        assert!(!engine.still_unsigned(&key, &read(3, &another, 0)), "another engine serves");

        engine.unsigned(&key, read(3, &port, 0), None);
        assert!(!engine.signatures_wait_for_memory(), "no release answers a refusal that was not for memory");
        assert!(engine.still_unsigned(&key, &read(3, &port, 1_000)));
        engine.signed(&key);
        assert!(!engine.still_unsigned(&key, &read(3, &port, 0)), "read: nothing is held");
    }

    // what this catches (Codex on #6608): a reading that takes memory of its own, is refused at 300 and leaves 500 free as
    // it began. 500 is all it asked for and more than it was refused at, so it was read again, and again, for ever.
    #[test]
    fn a_reading_refused_by_its_own_use_is_not_repeated_for_ever() {
        let (key, engine) = (key(), OnEngine::default());
        let port: Arc<dyn LearnPort> = Arc::new(Deaf);
        let mut readings = 0;
        engine.unsigned(&key, read(3, &port, 500), wanted(300));
        while !engine.still_unsigned(&key, &read(3, &port, 500)) {
            readings += 1;
            assert!(readings < 10, "it spins");
            engine.unsigned(&key, read(3, &port, 500), wanted(300));
        }
        assert_eq!(readings, 1, "once more, for another's use that may have ended, and no further");
        assert!(engine.may_be_signed(&free(599)).is_empty(), "100 short from 500");
        assert_eq!(engine.may_be_signed(&free(600)), vec![key], "as much more as it was short of");
    }

    // what this catches: memory another took for a while. The board comes back to what the reading began with and no more.
    #[test]
    fn a_reading_refused_by_anothers_use_is_repeated_when_that_ends() {
        let (key, engine) = (key(), OnEngine::default());
        let port: Arc<dyn LearnPort> = Arc::new(Deaf);
        engine.unsigned(&key, read(3, &port, 800), wanted(100));
        assert!(engine.may_be_signed(&free(300)).is_empty());
        assert_eq!(engine.may_be_signed(&free(800)), vec![key]);
    }

    // what this catches (Codex on #6608): an operation started for every release said while the first waits for its gate.
    #[test]
    fn a_burst_of_releases_starts_one_reading() {
        let (key, engine) = (key(), OnEngine::default());
        let port: Arc<dyn LearnPort> = Arc::new(Deaf);
        engine.unsigned(&key, read(3, &port, 100), wanted(100));
        let reading = engine.begin_reading(&key).expect("test: nothing reads it");
        assert!(engine.may_be_signed(&free(900)).is_empty() && engine.begin_reading(&key).is_none(), "one reads it");
        drop(reading); // ended, or cancelled by a stop, without coming to an answer
        assert_eq!(engine.may_be_signed(&free(900)), vec![key], "it may be read again");
    }

    // what this catches (Codex on #6608): a release said while a bucket is read, dropped as a repeat of the one that
    // started it; and a reading that begins itself again with nothing said.
    #[test]
    fn a_release_said_during_a_reading_is_told_to_it_once() {
        let (key, engine) = (key(), OnEngine::default());
        let port: Arc<dyn LearnPort> = Arc::new(Deaf);
        engine.unsigned(&key, read(3, &port, 100), wanted(100));
        let reading = engine.begin_reading(&key).expect("test: nothing reads it");
        assert!(engine.woken_by(&free(300)).is_empty());
        assert!(!engine.woken_while(&key, reading), "that release had too little for it");
        let reading = engine.begin_reading(&key).expect("test: the first is over");
        assert!(engine.woken_by(&free(500)).is_empty() && engine.woken_by(&free(500)).is_empty(), "it is being read");
        assert!(engine.woken_while(&key, reading), "told");
        let reading = engine.begin_reading(&key).expect("test: the second is over");
        assert!(!engine.woken_while(&key, reading), "once: nothing was said during this one");
    }

    // what this catches (Codex on #6608): a reading refused and recorded, its bucket already read again by another, that
    // takes the other's wake as it ends. It then finds the bucket busy and starts nothing, and the other was never told.
    #[test]
    fn a_reading_that_was_replaced_takes_no_wake_of_the_one_after_it() {
        let (key, engine) = (key(), OnEngine::default());
        let port: Arc<dyn LearnPort> = Arc::new(Deaf);
        engine.unsigned(&key, read(3, &port, 100), wanted(100));
        let first = engine.begin_reading(&key).expect("test: nothing reads it");
        engine.unsigned(&key, read(3, &port, 100), wanted(100)); // the first was refused, and has not ended
        let second = engine.begin_reading(&key).expect("test: the refusal is a hold of its own");
        assert!(engine.woken_by(&free(900)).is_empty(), "the second reads it");
        assert!(!engine.woken_while(&key, first), "said to the second");
        assert!(engine.woken_while(&key, second), "and still there for it");
    }
}
