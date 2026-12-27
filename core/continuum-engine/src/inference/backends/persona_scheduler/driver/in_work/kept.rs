//! What she learned, kept across a restart (MIND-PARTS §8c, "Kept with her across a restart"): her shadow's weights and
//! her optimizer's flushed block, written as one pair at every commit and named by her own saved record, one per mind
//! and model. Her record is hers alone. Her context's entry (`preserve.rs`) is another object with another life: it is
//! gone whenever a core ends without a stop, because her KV file was moved out to be served from. While her pair hung
//! from that entry it went with it, and every later commit was refused for want of an entry (the M5, 2026-12-17
//! 01:23Z: 96 committed steps lost, then 34 commits never published, then those lost too at 05:29Z).

use std::io;
use std::path::{Path, PathBuf};

use continuum_saved_state::{Loaded, OwnedFile, Positional, Retention, SaveError, SavedState, Store};
use uuid::Uuid;

use crate::inference::backends::persona_scheduler::preserve::ServedModel;

/// The files of one commit: her weights (GGUF) and her optimizer's block, of one generation always.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub(in crate::inference::backends::persona_scheduler) struct Pair {
    adapter: String,
    optimizer: String,
}

/// The kind: the pair of one mind's last commit under one model.
struct KeptShadow;

impl SavedState for KeptShadow {
    const KIND: &'static str = "kept-shadows";
    const FORMAT: u32 = 1;
    const RETENTION: Retention = Retention::PerKey { bound: "one pair per mind and model: a commit removes the pair it replaced" };
    /// The mind and the model together ([`KeptShadows::key`]): what she learned on one model is never replaced by what
    /// she learns on another.
    type Key = Uuid;
    type Contract = ServedModel;
    type Value = Positional<Pair>;
    type Medium = OwnedFile;
}

/// Where a kept pair's two files are.
pub(super) struct PairPaths {
    pub(super) weights: PathBuf,
    pub(super) moments: PathBuf,
}

/// Why a commit's pair was not kept. Her record names the pair it named before.
#[derive(Debug, thiserror::Error)]
pub(super) enum Unkept {
    #[error("another core holds her custody: {0}")]
    Custody(io::Error),
    #[error("her optimizer's block could not be flushed: {0}")]
    Flush(io::Error),
    #[error("her shadow's weights were not written: {0}")]
    Weights(llama::LearnRefusal),
    #[error("her pair was not made durable: {0}")]
    Durable(io::Error),
    #[error("her record was not saved: {0}")]
    Record(#[from] SaveError),
}

/// Every mind's kept pair under the model this engine serves.
pub(in crate::inference::backends::persona_scheduler) struct KeptShadows {
    store: Store<KeptShadow>,
    dir: PathBuf,
    served: ServedModel,
}

impl KeptShadows {
    /// Those kept in `home` (the preserved minds' directory) under `model`.
    pub(in crate::inference::backends::persona_scheduler) fn at(home: &Path, model: &str) -> Self {
        let dir = home.join(KeptShadow::KIND);
        Self { store: Store::at(dir.clone()), dir, served: ServedModel { model: model.to_owned() } } // cold: once, at start
    }

    // The old namespace has no lineage and may contain pre-correction optimizer
    // state. Never let a successful commit sweep its files or overwrite its record.
    fn before_lineage(&self, persona: Uuid) -> Uuid {
        Uuid::new_v5(&persona, self.served.model.as_bytes())
    }

    fn key(&self, persona: Uuid) -> Uuid {
        Uuid::new_v5(&self.before_lineage(persona), b"adapter.lineage")
    }

    /// Her last commit's pair; `None` when her record names none (the store has probed what it found).
    pub(super) fn last(&self, persona: Uuid) -> Result<Option<PairPaths>, Loaded<std::convert::Infallible>> {
        match self.store.load(&self.key(persona), &self.served).matched() {
            Ok(pair) => Ok(Some(PairPaths { weights: self.dir.join(&pair.0.adapter), moments: self.dir.join(&pair.0.optimizer) })),
            Err(Loaded::Absent) => {
                let old = self.before_lineage(persona);
                if let Ok(pair) = self.store.load(&old, &self.served).matched() {
                    continuum_base::probe!(class = "learning.in_work.lineage_started", persona = %persona, previous = %old,
                        weights = %self.dir.join(&pair.0.adapter).display(), moments = %self.dir.join(&pair.0.optimizer).display(),
                        "pre-lineage generation preserved separately; new learning starts under a distinct key");
                }
                Ok(None)
            }
            Err(reason) => Err(reason),
        }
    }

    /// Keep one commit: her weights through `save`, then the block at `block` (her optimizer's, flushed first), both
    /// durable before her record names them, and then the pair they replaced removed. The process may end between any
    /// two of these: her record names a whole pair either way.
    pub(super) fn keep(&self, persona: Uuid, block: &Path, flush: impl FnOnce() -> io::Result<()>, save: impl FnOnce(&Path) -> Result<(), llama::LearnRefusal>) -> Result<(), Unkept> {
        let (key, commit) = (self.key(persona), Uuid::now_v7());
        let pair = Pair { adapter: format!("{key}.{commit}.iwa"), optimizer: format!("{key}.{commit}.iwo") };
        let (weights, moments) = (self.dir.join(&pair.adapter), self.dir.join(&pair.optimizer));
        std::fs::create_dir_all(&self.dir).map_err(Unkept::Durable)?;
        let written = (|| {
            flush().map_err(Unkept::Flush)?;
            save(&weights).map_err(Unkept::Weights)?;
            continuum_host::durable::fence_path(&weights).map_err(Unkept::Durable)?;
            // read, never cloned: Metal writes her moments through the block's mapping, and a clone carries none of them
            continuum_host::durable::copy_read_new(block, &moments).map_err(Unkept::Durable)?;
            self.store.save(&key, &self.served, &Positional(pair.clone()))?; // cold: a durable commit of her learning, beside two fsyncs, never per step
            Ok(())
        })();
        // kept: what her record no longer names goes. Not kept: her record stands, and what was just written goes
        match &written {
            Ok(()) => self.sweep(key, |name| name != pair.adapter && name != pair.optimizer),
            Err(_) => self.sweep(key, |name| name == pair.adapter || name == pair.optimizer),
        }
        written
    }

    /// Remove her pair files whose name is `unnamed`. One that stays is said, and her next commit sweeps it.
    fn sweep(&self, key: Uuid, unnamed: impl Fn(&str) -> bool) {
        let hers = format!("{key}.");
        let left = |path: &Path, error: &io::Error| continuum_base::probe!(class = "learning.in_work.file_left", path = %path.display(), error = %error,
            "a pair file her record does not name was not removed: her next commit tries again");
        let entries = match std::fs::read_dir(&self.dir) {
            Ok(entries) => entries,
            Err(unlisted) => return left(&self.dir, &unlisted),
        };
        for path in entries.filter_map(|entry| entry.inspect_err(|error| left(&self.dir, error)).ok()).map(|entry| entry.path()) {
            // every file of ours is named in UTF-8: any other name is not ours to sweep
            let Some(name) = path.file_name().and_then(|name| name.to_str()) else { continue };
            if name.starts_with(&hers) && (name.ends_with(".iwa") || name.ends_with(".iwo")) && unnamed(name) {
                if let Err(error) = std::fs::remove_file(&path) {
                    left(&path, &error);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HER: Uuid = Uuid::from_u128(1);

    /// A commit of `learned`, weights and moments alike.
    fn commit(kept: &KeptShadows, home: &Path, persona: Uuid, learned: &[u8]) -> Result<(), Unkept> {
        let block = home.join("live.opt");
        std::fs::write(&block, learned).expect("test: her live block"); // expect: the test's own precondition
        kept.keep(persona, &block, || Ok(()), |path| { std::fs::write(path, learned).expect("test: weights"); Ok(()) }) // expect: the test's own precondition
    }

    /// What a core started after this one reads as hers: weights, then moments.
    fn next_start(home: &Path, model: &str, persona: Uuid) -> Option<(Vec<u8>, Vec<u8>)> {
        continuum_saved_state::round_trip::restart(home);
        let pair = KeptShadows::at(home, model).last(persona).expect("test: readable record")?;
        Some((std::fs::read(pair.weights).ok()?, std::fs::read(pair.moments).ok()?))
    }

    #[test]
    fn a_new_lineage_never_overwrites_the_pre_lineage_record_or_pair() {
        let dir = tempfile::tempdir().expect("test: home");
        let kept = KeptShadows::at(dir.path(), "m");
        let old = kept.before_lineage(HER);
        let pair = Pair { adapter: format!("{old}.before.iwa"), optimizer: format!("{old}.before.iwo") };
        std::fs::create_dir_all(&kept.dir).expect("test: dir");
        for name in [&pair.adapter, &pair.optimizer] {
            std::fs::write(kept.dir.join(name), b"old").expect("test: previous file");
        }
        let saved = Positional(pair);
        kept.store.save(&old, &kept.served, &saved).expect("test: previous record");
        let Positional(pair) = saved;
        assert!(kept.last(HER).expect("test: first start").is_none());
        commit(&kept, dir.path(), HER, b"new").expect("test: commit");
        assert_eq!(kept.store.load(&old, &kept.served).matched().expect("test: previous record").0, pair);
        for name in [&pair.adapter, &pair.optimizer] {
            assert_eq!(std::fs::read(kept.dir.join(name)).expect("test: previous file"), b"old");
        }
        assert_eq!(next_start(dir.path(), "m", HER).expect("test: new pair").0, b"new");
    }

    #[test]
    fn unreadable_generation_is_never_a_first_start() {
        let home = tempfile::tempdir().expect("test: temp dir");
        let kept = KeptShadows::at(home.path(), "m");
        commit(&kept, home.path(), HER, b"kept").expect("test: a saved pair");
        let record = kept.store.path(&kept.key(HER)).expect("test: saved record");
        std::fs::write(record, b"truncated").expect("test: damage the fixture record");
        continuum_saved_state::round_trip::restart(home.path());
        let restarted = KeptShadows::at(home.path(), "m");
        assert!(matches!(restarted.last(HER), Err(Loaded::Corrupt { .. })));
        assert_eq!(pair_files(home.path()), 2);
    }

    fn pair_files(home: &Path) -> usize {
        let files = std::fs::read_dir(home.join(KeptShadow::KIND)).expect("test: list"); // expect: the test's own precondition
        files.filter_map(|file| file.ok()?.file_name().into_string().ok()).filter(|name| name.ends_with(".iwa") || name.ends_with(".iwo")).count()
    }

    // what this catches: a restart losing what she learned. Regression for the M5, 2026-12-17 01:23Z and 05:29Z: a core
    // that ended without a stop took her pair with her context's entry, and a mind with no entry could keep no commit
    // at all. Here nothing but commits happens: no stop, no entry, and the next start reads the last one, whole.
    #[test]
    fn the_last_commit_is_hers_at_the_next_start_with_no_stop_and_no_saved_context() {
        let home = tempfile::tempdir().expect("test: a temp dir"); // expect: the test's own precondition
        let kept = KeptShadows::at(home.path(), "m");
        assert!(matches!(kept.last(HER), Ok(None)), "nothing learned yet");
        commit(&kept, home.path(), HER, b"one").expect("test: kept"); // expect: the test's own precondition
        commit(&kept, home.path(), HER, b"two").expect("test: kept"); // expect: the test's own precondition
        assert_eq!(next_start(home.path(), "m", HER).as_ref().map(|(weights, moments)| (weights.as_slice(), moments.as_slice())), Some((&b"two"[..], &b"two"[..])));
        assert_eq!(pair_files(home.path()), 2, "the pair it replaced is gone");
    }

    // what this catches: a commit that fails partway naming half a pair, or losing the one before it.
    #[test]
    fn a_commit_that_fails_leaves_the_pair_before_it() {
        let home = tempfile::tempdir().expect("test: a temp dir"); // expect: the test's own precondition
        let kept = KeptShadows::at(home.path(), "m");
        commit(&kept, home.path(), HER, b"one").expect("test: kept"); // expect: the test's own precondition
        let no_block = kept.keep(HER, &home.path().join("gone.opt"), || Ok(()), |path| { std::fs::write(path, b"two").expect("test: weights"); Ok(()) }); // expect: the test's own precondition
        assert!(matches!(no_block, Err(Unkept::Durable(_))), "{no_block:?}");
        assert_eq!(next_start(home.path(), "m", HER).as_ref().map(|(weights, moments)| (weights.as_slice(), moments.as_slice())), Some((&b"one"[..], &b"one"[..])));
        assert_eq!(pair_files(home.path()), 2, "the half it wrote is gone");
    }

    // what this catches: one mind's commit, or another model's, replacing or sweeping a pair that is not its own.
    #[test]
    fn a_pair_is_one_minds_under_one_model() {
        let home = tempfile::tempdir().expect("test: a temp dir"); // expect: the test's own precondition
        let (here, other) = (KeptShadows::at(home.path(), "m"), KeptShadows::at(home.path(), "n"));
        let peer = Uuid::from_u128(2);
        commit(&here, home.path(), HER, b"hers").expect("test: kept"); // expect: the test's own precondition
        commit(&here, home.path(), peer, b"a peer's").expect("test: kept"); // expect: the test's own precondition
        commit(&other, home.path(), HER, b"on another model").expect("test: kept"); // expect: the test's own precondition
        for (model, persona, learned) in [("m", HER, &b"hers"[..]), ("m", peer, b"a peer's"), ("n", HER, b"on another model")] {
            assert_eq!(next_start(home.path(), model, persona).as_ref().map(|(weights, moments)| (weights.as_slice(), moments.as_slice())), Some((learned, learned)), "{model} {persona}");
        }
    }

    // what this catches: the kind's record misreading what it saved, or another model's read as hers.
    #[test]
    fn every_outcome_of_her_record() {
        let dir = tempfile::tempdir().expect("test: a temp dir"); // expect: the test's own precondition
        let pair = Positional(Pair { adapter: "a.iwa".into(), optimizer: "a.iwo".into() });
        continuum_saved_state::round_trip::every_outcome::<KeptShadow>(dir.path(), HER, ServedModel { model: "m".into() }, Some(ServedModel { model: "n".into() }), pair);
    }
}
