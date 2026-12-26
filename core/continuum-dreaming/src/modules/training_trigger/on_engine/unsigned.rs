//! A bucket whose competence could not be read. Everything that keeps one competence from being learned twice (join, await,
//! reuse, fork) compares its signature, so without one it waits, its newest gene as it was; it never learns unguarded (the
//! 5090, 2026-12-26: a mint refused for memory left its bucket to learn with no hold and no join).
//!
//! It is read again when that can come out differently: its rows changed, serving is another engine, or the memory the
//! refusal named is free and more of it than there was then. An unchanged board asks nothing again.

use std::sync::{Arc, Weak};

use super::super::BucketKey;
use super::super::{OwnedKind, TrainingTriggerState};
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

impl Wanted {
    fn may_have(self, free: &Free) -> bool {
        free.kind(self.kind).is_some_and(|now| now.available >= self.requested && now.available > self.available)
    }
}

/// One reading of a competence: the rows it is read from, while `port` serves.
pub(super) struct Reading<'a> {
    pub(super) rows: RowsSeen,
    pub(super) port: &'a Arc<dyn LearnPort>,
}

pub(super) struct Unsigned {
    rows: RowsSeen,
    engine: Weak<dyn LearnPort>,
    /// `None`: refused for something other than memory, which no release answers.
    wanted: Option<Wanted>,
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
        let (state, port, key) = (Arc::clone(self), Arc::clone(port), key.clone());
        let persona = Some(key.persona_id);
        match self.begin_operation(OwnedKind::Replan, persona, async move { state.seat_again(&port, &key).await }) {
            Ok(_answer) => {} // seat_again says what came of it
            Err(refused) => continuum_base::probe!(class = "training.on_engine.refused", persona = ?persona, refused = %refused,
                "a bucket could read its competence again as the trigger stopped; it stays pending for the next start"),
        }
    }
}

impl OnEngine {
    /// `key`'s signature was refused at `read`.
    pub(super) fn unsigned(&self, key: &BucketKey, read: Reading<'_>, wanted: Option<Wanted>) {
        let key = key.clone();
        self.unsigned.lock().insert(key, Unsigned { rows: read.rows, engine: Arc::downgrade(read.port), wanted });
    }

    /// Whether `read`, with what is `free` now, would only be refused again.
    pub(super) fn still_unsigned(&self, key: &BucketKey, read: &Reading<'_>, free: &Free) -> bool {
        let mut held = self.unsigned.lock();
        let Some(refused) = held.get(key) else { return false };
        let as_it_was = refused.rows == read.rows && std::ptr::addr_eq(refused.engine.as_ptr(), Arc::as_ptr(read.port)) && !refused.wanted.is_some_and(|wanted| wanted.may_have(free));
        if !as_it_was {
            held.remove(key);
        }
        as_it_was
    }

    /// Whether any bucket waits for memory to read its competence in.
    pub(super) fn signatures_wait_for_memory(&self) -> bool {
        self.unsigned.lock().values().any(|refused| refused.wanted.is_some())
    }

    /// The buckets whose competence may be read in what is `free` now.
    pub(super) fn may_be_signed(&self, free: &Free) -> Vec<BucketKey> {
        self.unsigned.lock().iter().filter(|(_, refused)| refused.wanted.is_some_and(|wanted| wanted.may_have(free))).map(|(key, _)| key).cloned().collect()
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

    // what this catches (the 5090, 2026-12-26: 792 texts embedded over 141.8 s to be refused): a refused competence read
    // again on every wake while nothing changed, or one never read again when the memory it wanted is there, its rows
    // changed, or another engine serves.
    #[test]
    fn a_refused_competence_is_read_again_only_when_it_may_come_out_differently() {
        let key = BucketKey { persona_id: Uuid::nil(), trait_kind: "geography".into(), base_model: "qwen".into() };
                let (port, another): (Arc<dyn LearnPort>, Arc<dyn LearnPort>) = (Arc::new(Deaf), Arc::new(Deaf));
        fn read(examples: u64, port: &Arc<dyn LearnPort>) -> Reading<'_> {
            Reading { rows: RowsSeen(vec![(Uuid::nil(), examples)]), port }
        }
        let engine = OnEngine::default();
        let refuse = |wanted| engine.unsigned(&key, read(3, &port), wanted);
        let short = Some(Wanted { kind: ResourceKind::Vram, requested: 400, available: 100 });

        assert!(!engine.still_unsigned(&key, &read(3, &port), &free(0)), "nothing was refused");
        refuse(short);
        assert!(engine.signatures_wait_for_memory());
        for too_little in [100, 0, 399] {
            assert!(engine.still_unsigned(&key, &read(3, &port), &free(too_little)), "{too_little} is less than it asked for");
            assert!(engine.may_be_signed(&free(too_little)).is_empty());
        }
        assert_eq!(engine.may_be_signed(&free(400)), vec![key.clone()]);
        assert!(!engine.still_unsigned(&key, &read(3, &port), &free(400)), "what it asked for is free");

        // refused with what it asked for free: the same board is no reason to ask again
        refuse(Some(Wanted { kind: ResourceKind::Vram, requested: 400, available: 500 }));
        assert!(engine.still_unsigned(&key, &read(3, &port), &free(500)));
        assert!(!engine.still_unsigned(&key, &read(3, &port), &free(501)));

        refuse(short);
        assert!(!engine.still_unsigned(&key, &read(4, &port), &free(0)), "a new example is a new competence");
        refuse(None);
        assert!(!engine.signatures_wait_for_memory(), "no release answers a refusal that was not for memory");
        assert!(engine.still_unsigned(&key, &read(3, &port), &free(1_000)));
        assert!(!engine.still_unsigned(&key, &read(3, &another), &free(0)), "another engine serves");
    }
}
