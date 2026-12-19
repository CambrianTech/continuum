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

/// Where the steps in a kept shadow came from: her open activities or her private stream (her mind room), counted in
/// optimizer steps, for the whole lineage of the pair they are kept with (IN-PROCESS-LEARNING, "One shadow for all of
/// her streams"). A lineage with a private step, or one whose history from its first step is not recorded, is sealed:
/// hers alone until she chooses to share that generation (PRIVACY-OF-THOUGHT §5).
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(in crate::inference::backends::persona_scheduler) struct Provenance {
    open_steps: u64,
    private_steps: u64,
    /// Whether the counts cover every step of the lineage. A pair kept before provenance was recorded is migrated with
    /// this false, and it stays false through every later commit: what came before is never known to be open.
    complete: bool,
}

impl Provenance {
    /// A shadow grown now: nothing learned yet, and everything it learns counted.
    pub(super) const FRESH: Self = Self { open_steps: 0, private_steps: 0, complete: true };

    /// This lineage with its history before now not recorded: what an offline move from a record without provenance
    /// writes, and it never becomes complete again.
    pub(in crate::inference::backends::persona_scheduler) fn unrecorded(self) -> Self {
        Self { complete: false, ..self }
    }

    /// `steps` optimizer steps were committed, `private` when any gradient in them came from her private stream.
    pub(super) fn stepped(&mut self, steps: u64, private: bool) {
        let counted = if private { &mut self.private_steps } else { &mut self.open_steps };
        *counted = counted.saturating_add(steps);
    }

    /// Whether this lineage may leave her only by her choice.
    pub(in crate::inference::backends::persona_scheduler) fn sealed(&self) -> bool {
        !self.complete || self.private_steps > 0
    }
}

/// What her record holds: the pair of her last commit and where its lineage's steps came from, one value, so neither
/// is ever kept without the other.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
struct Kept {
    pair: Pair,
    provenance: Provenance,
    /// Her optimizer's step count at this commit: where counting resumes. `None` only in a record moved from format 1,
    /// which never held it.
    steps: Option<u64>,
}

/// The kind: the pair of one mind's last commit under one model, with its lineage's provenance.
struct KeptShadow;

impl SavedState for KeptShadow {
    const KIND: &'static str = "kept-shadows";
    /// 2: the pair with its provenance. A format-1 record is moved to this one offline, never read here.
    const FORMAT: u32 = 2;
    const RETENTION: Retention = Retention::PerKey { bound: "one pair per mind and model: a commit removes the pair it replaced" };
    /// The mind and the model together ([`KeptShadows::key`]): what she learned on one model is never replaced by what
    /// she learns on another.
    type Key = Uuid;
    type Contract = ServedModel;
    type Value = Positional<Kept>;
    type Medium = OwnedFile;
}

/// Where a kept pair's two files are, and where its lineage's steps came from.
pub(super) struct PairPaths {
    pub(super) weights: PathBuf,
    pub(super) moments: PathBuf,
    pub(super) provenance: Provenance,
    /// Her optimizer's step count when this pair was kept, when its record holds it.
    pub(super) steps: Option<u64>,
}

/// What her record says of her last commit. Only `Nothing` lets her grow a fresh shadow: anything else that is not a
/// whole pair is evidence of what she learned, kept as it is, and she does not learn over it (Codex, 2026-12-19).
pub(super) enum Last {
    /// Nothing was ever kept for her under this model.
    Nothing,
    Pair(PairPaths),
    /// Her record is there and is not one this build can resume: an older or newer format, another contract, corrupt.
    Unread(Loaded<std::convert::Infallible>),
    /// Her record names a pair, and a file of it is not there.
    PairMissing(PathBuf),
}

/// What a commit keeps beside her weights: her optimizer's live block and her lineage's provenance at this commit.
pub(super) struct Lived<'b> {
    pub(super) block: &'b Path,
    pub(super) provenance: Provenance,
    /// Her optimizer's step count at this commit.
    pub(super) steps: u64,
}

/// Why a commit's pair was not kept. Her record names the pair it named before.
#[derive(Debug, thiserror::Error)]
pub(super) enum Unkept {
    #[error("she has no shadow learning: there is no lineage to keep")]
    NotLearning,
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

    /// Her record's key: her id naming the model.
    fn key(&self, persona: Uuid) -> Uuid {
        Uuid::new_v5(&persona, self.served.model.as_bytes())
    }

    /// Her last commit's pair, or why there is none to resume (the store has probed what it found).
    pub(super) fn last(&self, persona: Uuid) -> Last {
        let kept = match Loaded::clone(&self.store.load(&self.key(persona), &self.served)).matched() {
            Ok(kept) => kept,
            Err(Loaded::Absent) => return Last::Nothing,
            Err(unread) => return Last::Unread(unread),
        };
        let Kept { pair, provenance, steps } = &kept.0;
        let paths = PairPaths { weights: self.dir.join(&pair.adapter), moments: self.dir.join(&pair.optimizer), provenance: *provenance, steps: *steps };
        match [&paths.weights, &paths.moments].into_iter().find(|file| !file.is_file()) {
            Some(missing) => Last::PairMissing(missing.clone()), // cold: only for a record whose pair is gone, a defect
            None => Last::Pair(paths),
        }
    }

    /// Keep one commit: her weights through `save`, then her live block (her optimizer's, flushed first), both durable
    /// before her record names them with their provenance in one save, and then the pair they replaced removed. The
    /// process may end between any two of these: her record names a whole pair and its own provenance either way.
    pub(super) fn keep(&self, persona: Uuid, lived: Lived<'_>, flush: impl FnOnce() -> io::Result<()>, save: impl FnOnce(&Path) -> Result<(), llama::LearnRefusal>) -> Result<(), Unkept> {
        let Lived { block, provenance, steps } = lived;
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
            self.store.save(&key, &self.served, &Positional(Kept { pair: pair.clone(), provenance, steps: Some(steps) }))?; // cold: a durable commit of her learning, beside two fsyncs, never per step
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

    /// A commit of `learned`, weights and moments alike, of a lineage with `provenance`.
    fn commit_of(kept: &KeptShadows, home: &Path, persona: Uuid, learned: &[u8], provenance: Provenance) -> Result<(), Unkept> {
        let block = home.join("live.opt");
        std::fs::write(&block, learned).expect("test: her live block"); // expect: the test's own precondition
        kept.keep(persona, Lived { block: &block, provenance, steps: provenance.open_steps + provenance.private_steps }, || Ok(()), |path| { std::fs::write(path, learned).expect("test: weights"); Ok(()) }) // expect: the test's own precondition
    }

    /// A commit of `learned` of a fresh, open lineage.
    fn commit(kept: &KeptShadows, home: &Path, persona: Uuid, learned: &[u8]) -> Result<(), Unkept> {
        commit_of(kept, home, persona, learned, Provenance::FRESH)
    }

    /// What a core started after this one reads as hers: weights, then moments.
    fn next_start(home: &Path, model: &str, persona: Uuid) -> Option<(Vec<u8>, Vec<u8>)> {
        continuum_saved_state::round_trip::restart(home);
        let Last::Pair(pair) = KeptShadows::at(home, model).last(persona) else { return None };
        Some((std::fs::read(pair.weights).ok()?, std::fs::read(pair.moments).ok()?))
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
        assert!(matches!(kept.last(HER), Last::Nothing), "nothing learned yet");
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
        let private = Provenance { open_steps: 0, private_steps: 3, complete: true };
        let no_block = kept.keep(HER, Lived { block: &home.path().join("gone.opt"), provenance: private, steps: 3 }, || Ok(()), |path| { std::fs::write(path, b"two").expect("test: weights"); Ok(()) }); // expect: the test's own precondition
        assert!(matches!(no_block, Err(Unkept::Durable(_))), "{no_block:?}");
        assert_eq!(next_start(home.path(), "m", HER).as_ref().map(|(weights, moments)| (weights.as_slice(), moments.as_slice())), Some((&b"one"[..], &b"one"[..])));
        assert_eq!(pair_files(home.path()), 2, "the half it wrote is gone");
        assert!(matches!(KeptShadows::at(home.path(), "m").last(HER), Last::Pair(pair) if pair.provenance == Provenance::FRESH), "and the provenance it carried was not kept either");
    }

    // what this catches: a pair resumed without where its steps came from, so a lineage that learned in her private
    // stream, or one whose history was never recorded, would read as open after a restart and could be shared
    // without her choosing. Its provenance is kept in the same record as the pair and comes back with it; later open
    // steps never unseal it.
    #[test]
    fn a_lineages_provenance_is_kept_with_its_pair_and_stays_sealed() {
        let home = tempfile::tempdir().expect("test: a temp dir"); // expect: the test's own precondition
        let kept = KeptShadows::at(home.path(), "m");
        let mut lineage = Provenance::FRESH;
        assert!(!lineage.sealed(), "nothing learned, nothing private");
        lineage.stepped(4, false);
        assert!(!lineage.sealed(), "open steps alone are hers to share");
        lineage.stepped(2, true);
        commit_of(&kept, home.path(), HER, b"one", lineage).expect("test: kept"); // expect: the test's own precondition
        continuum_saved_state::round_trip::restart(home.path());
        let Last::Pair(pair) = KeptShadows::at(home.path(), "m").last(HER) else { panic!("test: her pair") }; // panic: the test's own precondition
        let mut resumed = pair.provenance;
        assert_eq!((resumed, pair.steps), (Provenance { open_steps: 4, private_steps: 2, complete: true }, Some(6)), "what a restart reads is what was kept, and where counting resumes");
        resumed.stepped(100, false);
        assert!(resumed.sealed(), "open steps after a private one do not unseal her lineage");
        let mut migrated = Provenance::FRESH.unrecorded();
        migrated.stepped(100, false);
        assert!(migrated.sealed(), "a lineage whose history was not recorded stays sealed whatever it learns after");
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

    // what this catches (Codex, 2026-12-19): a mind growing a fresh shadow over what she learned because her record
    // could not be resumed. Only a record that was never written reads as nothing; a record whose pair file is gone,
    // or one this build cannot read, is said as what it is and left where it is.
    #[test]
    fn only_a_record_never_written_reads_as_nothing() {
        let home = tempfile::tempdir().expect("test: a temp dir"); // expect: the test's own precondition
        let kept = KeptShadows::at(home.path(), "m");
        assert!(matches!(kept.last(HER), Last::Nothing));
        commit(&kept, home.path(), HER, b"one").expect("test: kept"); // expect: the test's own precondition
        let Last::Pair(pair) = kept.last(HER) else { panic!("test: her pair") }; // panic: the test's own precondition
        std::fs::remove_file(&pair.moments).expect("test: remove her moments"); // expect: the test's own precondition
        assert!(matches!(kept.last(HER), Last::PairMissing(file) if file == pair.moments), "a pair with a file gone is not nothing");
        let record = home.path().join(KeptShadow::KIND).join(format!("{}.state", kept.key(HER)));
        std::fs::write(&record, b"not an envelope").expect("test: damage her record"); // expect: the test's own precondition
        continuum_saved_state::round_trip::restart(home.path());
        assert!(matches!(KeptShadows::at(home.path(), "m").last(HER), Last::Unread(Loaded::Corrupt { .. })), "a damaged record is not nothing");
        assert!(record.exists() && pair.weights.exists(), "and what is there stays there");
    }

    // what this catches: the kind's record misreading what it saved, or another model's read as hers.
    #[test]
    fn every_outcome_of_her_record() {
        let dir = tempfile::tempdir().expect("test: a temp dir"); // expect: the test's own precondition
        let pair = Positional(Kept { pair: Pair { adapter: "a.iwa".into(), optimizer: "a.iwo".into() }, provenance: Provenance { open_steps: 5, private_steps: 1, complete: true }, steps: Some(6) });
        continuum_saved_state::round_trip::every_outcome::<KeptShadow>(dir.path(), HER, ServedModel { model: "m".into() }, Some(ServedModel { model: "n".into() }), pair);
    }
}
