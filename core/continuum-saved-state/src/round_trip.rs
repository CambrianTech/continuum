//! The one medium suite every kind runs: the round trip and its receipt, a reopen after a restart,
//! a write interrupted before its rename, a writer that read a stale generation, every way a file
//! can disagree with the live world, each answered with its own verdict, and the one-release
//! migration from the JSON files before the binary envelope. A kind's test calls [`every_outcome`]
//! with a sample value instead of writing its own save/load/corrupt test.

#![cfg(any(test, feature = "test-fixtures"))]

use crate::{CorruptCause, Loaded, OwnedFile, SaveError, SavedState, Store};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::fmt::Debug;
use std::path::Path;
use std::sync::Arc;

/// A new life for every store under `dir`: the process's copies are dropped, so the next load of
/// each key reads the disk. A test calls it after placing a file behind the store (another life's
/// write, a hand edit, a torn write), which a running process never sees until it restarts.
pub fn restart(dir: &Path) {
    crate::memory::restart(dir);
}

/// Where the envelope's fields sit: after the magic and the header's length, the format; after the
/// format, generation and time, the kind's length and its bytes.
const FORMAT_AT: usize = 8;
const KIND_LEN_AT: usize = FORMAT_AT + 4 + 8 + 8;

/// Run every outcome for kind `K` in the empty directory `dir`. `other` is a contract that differs
/// from `live` (`None` for a kind whose contract is `()`).
pub fn every_outcome<K>(dir: &Path, key: K::Key, live: K::Contract, other: Option<K::Contract>, value: K::Value)
where
    K: SavedState<Medium = OwnedFile>,
    K::Key: Serialize,
    K::Value: PartialEq + Debug + Serialize,
{
    let kind = K::KIND;
    let value = Arc::new(value);
    let store = Store::<K>::at(dir.join("kind"));
    assert_eq!(store.load(&key, &live), Loaded::Absent, "{kind}: nothing saved reads Absent");
    let first = match store.save(&key, &live, &value) {
        Ok(saved) => saved,
        Err(e) => unreachable!("{kind}: a save lands: {e}"),
    };
    let Loaded::Matched(first_load) = store.load(&key, &live) else { unreachable!("{kind}: a reload reads what was saved") };
    assert_eq!(first_load, value, "{kind}: a reload reads what was saved");
    let Loaded::Matched(second_load) = store.load(&key, &live) else { unreachable!("{kind}: a second load matches") };
    assert!(Arc::ptr_eq(&first_load, &second_load), "{kind}: every load shares the one decoded value, never a copy");
    let Some(path) = store.path(&key) else { unreachable!("{kind}: a rooted store has a path") };
    let on_disk = std::fs::read(&path).unwrap_or_default(); // unwrap_or_default: an unreadable file fails the digest assert below
    let digest: String = Sha256::digest(&on_disk).iter().map(|b| format!("{b:02x}")).collect();
    assert_eq!((first.generation, first.digest.as_str()), (1, digest.as_str()), "{kind}: the receipt names the generation and the bytes it placed");

    // a restart: a new store on the same files reads the value and continues the generations
    restart(dir);
    let reopened = Store::<K>::at(dir.join("kind"));
    assert_eq!(reopened.load_at_generation(&key, &live), (Loaded::Matched(Arc::clone(&value)), 1), "{kind}: a reopened store reads what the last life saved");

    // a write interrupted after its payload landed and before its rename: the last committed
    // value still reads, and the next save lands over the debris
    let mut staged = match continuum_host::durable::Staging::new_in(&dir.join("kind")) {
        Ok(staged) => staged,
        Err(e) => unreachable!("{kind}: a staging file opens: {e}"),
    };
    assert!(staged.write_all(b"CSV\x01half a wri").is_ok());
    std::mem::forget(staged); // the process died here: no rename, no cleanup
    restart(dir);
    assert_eq!(reopened.load(&key, &live), Loaded::Matched(Arc::clone(&value)), "{kind}: an interrupted write leaves the committed value");
    assert!(matches!(reopened.save(&key, &live, &value), Ok(saved) if saved.generation == 2), "{kind}: the next save lands after an interrupted one");

    // a writer that read generation 2 loses to one that saved generation 3 meanwhile
    let (_, read) = store.load_at_generation(&key, &live);
    assert!(reopened.save(&key, &live, &value).is_ok());
    assert!(
        matches!(store.save_over(&key, &live, &value, read), Err(SaveError::StaleGeneration { read: 2, found: 3 })),
        "{kind}: a stale-generation writer is refused, never erases the newer save"
    );
    assert!(matches!(store.save_over(&key, &live, &value, 3), Ok(saved) if saved.generation == 4), "{kind}: re-read, it lands");
    let saved = match std::fs::read(&path) {
        Ok(bytes) => bytes,
        Err(e) => unreachable!("{kind}: the store just wrote the file: {e}"),
    };
    // each file below is placed behind the store, as a hand edit or another build's life would
    // have before this one started: `restart` makes the next load read it
    let behind = |at: &Path, bytes: &[u8]| {
        let placed = continuum_host::durable::write_replace(at, bytes).is_ok();
        restart(dir);
        placed
    };
    let mut newer = saved.clone();
    newer[FORMAT_AT..FORMAT_AT + 4].copy_from_slice(&(K::FORMAT + 1).to_le_bytes());
    assert!(behind(&path, &newer));
    assert_eq!(store.load(&key, &live), Loaded::Newer { found: K::FORMAT + 1, known: K::FORMAT }, "{kind}: a newer format is never guessed at");
    let mut another = saved.clone();
    another[KIND_LEN_AT + 1] ^= 0x20;
    assert!(behind(&path, &another));
    assert_eq!(store.load(&key, &live), Loaded::Corrupt { cause: CorruptCause::OtherKind }, "{kind}");
    assert!(behind(&path, &saved[..saved.len() - 1]));
    assert_eq!(store.load(&key, &live), Loaded::Corrupt { cause: CorruptCause::Torn }, "{kind}: a torn write is Corrupt");
    assert!(behind(&path, b"{ not this envelope"));
    assert_eq!(store.load(&key, &live), Loaded::Corrupt { cause: CorruptCause::NotAnEnvelope }, "{kind}: a foreign file is Corrupt");

    // the one-release migration: with no binary file, the JSON file a key lived in before it is
    // read once, loads as Upgraded, and is gone once the next save places the binary file
    let legacy = dir.join("kind").join(crate::kind::legacy_file_name(&key, K::KIND));
    assert!(std::fs::remove_file(&path).is_ok());
    let envelope = serde_json::json!({ "kind": K::KIND, "format": K::FORMAT, "generation": 9, "key": key, "contract": live, "value": *value });
    assert!(behind(&legacy, envelope.to_string().as_bytes()));
    assert_eq!(store.load(&key, &live), Loaded::Upgraded { value: Arc::clone(&value), from: K::FORMAT }, "{kind}: a JSON envelope from before the binary one is adopted, said so");
    assert!(!legacy.exists(), "{kind}: the load itself writes the binary file and removes the JSON one");
    assert_eq!(store.load(&key, &live), Loaded::Matched(Arc::clone(&value)), "{kind}: the next load reads the binary file");
    restart(dir);
    assert_eq!(store.load(&key, &live), Loaded::Matched(Arc::clone(&value)), "{kind}: and so does the next life");
    assert!(std::fs::remove_file(&path).is_ok());
    let bare = serde_json::to_value(&*value).unwrap_or_default(); // unwrap_or_default: a value that is not JSON upgrades from nothing, which the assert below names
    assert!(behind(&legacy, bare.to_string().as_bytes()));
    match K::upgrade(0, bare) {
        Some(_) => assert_eq!(store.load(&key, &live), Loaded::Upgraded { value: Arc::clone(&value), from: 0 }, "{kind}: a file from before the envelope is adopted, said so"),
        None => assert_eq!(store.load(&key, &live), Loaded::Older { found: 0, known: K::FORMAT }, "{kind}: a file from before the envelope is never read as matched"),
    }
    for left in [&legacy, &path] {
        if left.exists() {
            assert!(std::fs::remove_file(left).is_ok());
        }
    }
    restart(dir);

    if let Some(other) = other {
        assert!(store.save(&key, &other, &value).is_ok());
        assert!(matches!(store.load(&key, &live), Loaded::Diverged { .. }), "{kind}: another contract is Diverged");
    }

    // a failed save never latches the store dead: the next save, once the cause is gone, lands
    let blocked = Store::<K>::at(dir.join("blocked"));
    assert!(continuum_host::durable::write_replace(&dir.join("blocked"), b"a file where the directory goes").is_ok());
    assert!(blocked.save(&key, &live, &value).is_err(), "{kind}: a blocked directory fails the save");
    assert!(std::fs::remove_file(dir.join("blocked")).is_ok());
    assert!(blocked.save(&key, &live, &value).is_ok(), "{kind}: the next save lands once the cause is gone");
    assert_eq!(blocked.load(&key, &live), Loaded::Matched(Arc::clone(&value)));

    let unrooted = Store::<K>::new(None);
    assert_eq!(unrooted.load(&key, &live), Loaded::Unrooted);
    assert!(matches!(unrooted.save(&key, &live, &value), Err(crate::SaveError::Unrooted)));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{positional, Contract, Encoded, Rebuildable, Retention, Singleton, Undecodable, Unencodable};
    use std::time::Duration;

    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    struct Engine {
        model: String,
        cache_type: String,
    }
    impl Encoded for Engine {
        fn encode(&self, out: &mut Vec<u8>) -> Result<(), Unencodable> {
            positional::encode(self, out)
        }
        fn decode(bytes: &[u8]) -> Result<Self, Undecodable> {
            positional::decode(bytes)
        }
    }
    impl Contract for Engine {
        fn diverged(&self, saved: &Self) -> Option<&'static str> {
            if self.model != saved.model {
                Some("model")
            } else if self.cache_type != saved.cache_type {
                Some("cache_type")
            } else {
                None
            }
        }
    }

    /// A value in a fixed layout: each sample four little-endian bytes, read back in place.
    #[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
    struct Samples(Vec<u32>);
    impl Encoded for Samples {
        fn encode(&self, out: &mut Vec<u8>) -> Result<(), Unencodable> {
            out.extend(self.0.iter().flat_map(|sample| sample.to_le_bytes()));
            Ok(())
        }
        fn decode(bytes: &[u8]) -> Result<Self, Undecodable> {
            let samples = bytes.chunks_exact(4);
            if !samples.remainder().is_empty() {
                return Err(Undecodable::Trailing);
            }
            Ok(Samples(samples.filter_map(|word| word.try_into().ok()).map(u32::from_le_bytes).collect()))
        }
    }

    struct Fit;
    impl SavedState for Fit {
        const KIND: &'static str = "fit";
        const FORMAT: u32 = 1;
        const RETENTION: Retention = Retention::PerKey { bound: "one per node" };
        type Key = Singleton;
        type Contract = Engine;
        type Value = Samples;
        type Medium = OwnedFile;
    }
    impl Rebuildable for Fit {}

    fn never_valid() -> Duration {
        Duration::ZERO
    }
    struct Aged;
    impl SavedState for Aged {
        const KIND: &'static str = "aged";
        const FORMAT: u32 = 1;
        const RETENTION: Retention = Retention::Aged { bound: "one per persona", max_age: never_valid, source: "test: every value already stale" };
        type Key = uuid::Uuid;
        type Contract = ();
        type Value = Samples;
        type Medium = OwnedFile;
    }

    fn engine(cache_type: &str) -> Engine {
        Engine { model: "m".into(), cache_type: cache_type.into() }
    }

    fn samples(of: &[u32]) -> Samples {
        Samples(of.to_vec())
    }

    // what this catches: any arm of the contract answering with another arm's verdict, or the
    // generic round trip itself drifting from the store, for a kind with a struct contract.
    #[test]
    fn every_outcome_holds_for_a_kind_with_a_contract() -> std::io::Result<()> {
        let dir = tempfile::tempdir()?;
        every_outcome::<Fit>(dir.path(), Singleton, engine("q8_0"), Some(engine("f16")), samples(&[1, 2, 3]));
        Ok(())
    }

    // what this catches: a contract mismatch reported without naming the field that changed, so
    // an owner cannot tell a layout change from a model change.
    #[test]
    fn a_diverged_contract_names_the_field() -> std::io::Result<()> {
        let dir = tempfile::tempdir()?;
        let store = Store::<Fit>::at(dir.path().to_path_buf());
        assert!(store.save(&Singleton, &engine("f16"), &samples(&[7])).is_ok());
        assert_eq!(store.load(&Singleton, &engine("q8_0")), Loaded::Diverged { what: "cache_type".into() });
        assert_eq!(*store.load_rebuildable(&Singleton, &engine("q8_0")), Samples::default(), "a rebuildable kind starts empty, never on the other engine's numbers");
        assert_eq!(*store.load_rebuildable(&Singleton, &engine("f16")), samples(&[7]));
        Ok(())
    }

    // what this catches: an aged kind's value read past its measured age, and a key's file read
    // as another key's.
    #[test]
    fn an_aged_value_is_stale_and_a_moved_file_is_another_key() -> std::io::Result<()> {
        let dir = tempfile::tempdir()?;
        let store = Store::<Aged>::at(dir.path().to_path_buf());
        let (a, b) = (uuid::Uuid::from_u128(1), uuid::Uuid::from_u128(2));
        assert!(store.save(&a, &(), &samples(&[1])).is_ok());
        assert!(matches!(store.load(&a, &()), Loaded::Stale { .. }));
        let (Some(from), Some(to)) = (store.path(&a), store.path(&b)) else { return Ok(()) };
        std::fs::rename(from, to)?;
        assert_eq!(store.load(&b, &()), Loaded::Corrupt { cause: CorruptCause::OtherKey });
        Ok(())
    }

    // what this catches (the M5, 2026-11-07, build 839e7a08d: one resident's training-demand file
    // read and probed 1,748 times in 23 minutes): a hot caller's every load reading the disk and
    // logging its verdict. A thousand loads of an absent key, through fresh handles as
    // `TrainingDemand::for_persona` makes them, read the disk once and probe once; a file placed
    // behind the store afterwards is not read, because nothing in this life wrote it.
    #[test]
    fn a_thousand_loads_of_an_absent_key_read_the_disk_once_and_probe_once() -> std::io::Result<()> {
        let dir = tempfile::tempdir()?;
        let key = uuid::Uuid::from_u128(0x75ece751);
        for _ in 0..1_000 {
            assert_eq!(Store::<Aged>::at(dir.path().to_path_buf()).load(&key, &()), Loaded::Absent);
            assert_eq!(Store::<Fit>::at(dir.path().to_path_buf()).load(&Singleton, &engine("q8_0")), Loaded::Absent);
        }
        assert_eq!(Store::<Aged>::at(dir.path().to_path_buf()).reads_and_probes(&key), (1, 1), "an aged kind: one read, one probe");
        let fit = Store::<Fit>::at(dir.path().to_path_buf());
        assert_eq!(fit.reads_and_probes(&Singleton), (1, 1), "a kind with a contract: one read, one probe");
        let Some(path) = fit.path(&Singleton) else { unreachable!("a rooted store has a path") };
        std::fs::write(path, b"{ placed behind the store")?;
        assert_eq!(fit.load(&Singleton, &engine("q8_0")), Loaded::Absent, "the copy answers: the disk is not read again");
        Ok(())
    }

    // what this catches: a save that leaves the copy stale (a load after it reading the old
    // verdict, or the disk again), and a contract change hidden behind the copy: the saved value
    // comes back from memory, a load under another contract is still Diverged by field, and each
    // change of verdict is probed once.
    #[test]
    fn a_save_replaces_the_copy_and_a_contract_change_is_still_diverged() -> std::io::Result<()> {
        let dir = tempfile::tempdir()?;
        let store = Store::<Fit>::at(dir.path().to_path_buf());
        assert_eq!(store.load(&Singleton, &engine("f16")), Loaded::Absent);
        assert!(matches!(store.save(&Singleton, &engine("f16"), &samples(&[7])), Ok(saved) if saved.generation == 1));
        for _ in 0..100 {
            assert_eq!(store.load_at_generation(&Singleton, &engine("f16")), (Loaded::Matched(Arc::new(samples(&[7]))), 1));
        }
        assert_eq!(store.reads_and_probes(&Singleton), (1, 2), "read once (Absent); probed Absent, then Matched after the save");
        assert_eq!(store.load(&Singleton, &engine("q8_0")), Loaded::Diverged { what: "cache_type".into() });
        assert_eq!(store.reads_and_probes(&Singleton), (1, 3), "the contract change is judged from the copy and probed once");
        assert_eq!(*store.load_rebuildable(&Singleton, &engine("q8_0")), Samples::default());
        assert!(store.remove(&Singleton).is_ok());
        assert_eq!(store.load(&Singleton, &engine("f16")), Loaded::Absent, "a remove leaves the copy Absent");
        assert_eq!(store.reads_and_probes(&Singleton).0, 1, "still one disk read");
        Ok(())
    }

    // what this catches (the retirement that finishes once an operator repairs a torn demand
    // file, card 4545eafd): a file this build cannot trust kept in memory, so a repair made while
    // the core runs is never read and every strict reader keeps refusing until a restart. It is
    // read again on each load, and its verdict is still probed once.
    #[test]
    fn a_file_this_build_cannot_trust_is_read_again_until_it_is_repaired() -> std::io::Result<()> {
        let dir = tempfile::tempdir()?;
        let store = Store::<Fit>::at(dir.path().to_path_buf());
        let Some(path) = store.path(&Singleton) else { unreachable!("a rooted store has a path") };
        std::fs::write(&path, b"CSV\x01torn")?;
        for _ in 0..3 {
            assert_eq!(store.load(&Singleton, &engine("f16")), Loaded::Corrupt { cause: CorruptCause::Torn });
        }
        assert_eq!(store.reads_and_probes(&Singleton), (3, 1), "read each time, probed once");
        std::fs::remove_file(&path)?;
        assert_eq!(store.load(&Singleton, &engine("f16")), Loaded::Absent, "the repair is read at once");
        Ok(())
    }

    /// A test seal: XOR with a key, bound by prefixing the binding. Enough to show the trunk seals
    /// and opens through the medium; the real seal is her mind key's.
    struct Xor(u8);
    impl crate::kind::Seal for Xor {
        fn seal(&self, binding: &[u8], plain: &[u8]) -> Result<Vec<u8>, crate::kind::SealError> {
            Ok(binding.iter().chain(plain).map(|b| b ^ self.0).collect())
        }
        fn open(&self, binding: &[u8], sealed: &[u8]) -> Result<Vec<u8>, crate::kind::SealError> {
            let opened: Vec<u8> = sealed.iter().map(|b| b ^ self.0).collect();
            opened.strip_prefix(binding).map(<[u8]>::to_vec).ok_or_else(|| crate::kind::SealError::of(std::io::Error::new(std::io::ErrorKind::InvalidData, "bound to another file")))
        }
    }

    /// Her notes, written by position.
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    struct Notes(Vec<String>);
    impl Encoded for Notes {
        fn encode(&self, out: &mut Vec<u8>) -> Result<(), Unencodable> {
            positional::encode(self, out)
        }
        fn decode(bytes: &[u8]) -> Result<Self, Undecodable> {
            positional::decode(bytes)
        }
    }

    struct Private;
    impl SavedState for Private {
        const KIND: &'static str = "private";
        const FORMAT: u32 = 1;
        const RETENTION: Retention = Retention::PerKey { bound: "one per persona" };
        type Key = Singleton;
        type Contract = ();
        type Value = Notes;
        type Medium = crate::kind::Sealed;
    }

    fn sealed(dir: &std::path::Path, key: u8, binding: &[u8]) -> Store<Private> {
        Store::sealed(Some(dir.to_path_buf()), crate::kind::Sealed { seal: std::sync::Arc::new(Xor(key)), binding: binding.into() })
    }

    // what this catches: a private value written to disk in plaintext (her thoughts from her mind
    // room readable by anything that reads her files, CONTINUUM-ENGINE 5.1), a sealed value that
    // does not come back whole, and a file sealed under another key or binding read as hers.
    #[test]
    fn a_sealed_kind_is_never_plaintext_at_rest_and_opens_only_under_its_seal() -> std::io::Result<()> {
        let dir = tempfile::tempdir()?;
        let thought = "worried the review missed the base".to_string();
        let notes = Notes(vec![thought.clone()]);
        let store = sealed(dir.path(), 0x5a, b"aiko");
        assert!(store.save(&Singleton, &(), &notes).is_ok());
        let Some(path) = store.path(&Singleton) else { return Ok(()) };
        let on_disk = std::fs::read(&path)?;
        assert!(!on_disk.windows(thought.len()).any(|w| w == thought.as_bytes()), "her thought is not plaintext at rest");
        assert_eq!(store.load(&Singleton, &()), Loaded::Matched(Arc::new(notes.clone())), "it comes back whole");
        // Read as another process would: the sealed file copied where this life has not read, so the
        // trunk's one in-memory copy (the process already holding her value) does not answer.
        for (key, binding, why) in [(0x33, &b"aiko"[..], "another key cannot open it"), (0x5a, &b"atlas"[..], "bound to her, never opened as another")] {
            let elsewhere = tempfile::tempdir()?;
            let other = sealed(elsewhere.path(), key, binding);
            let Some(copy) = other.path(&Singleton) else { return Ok(()) };
            std::fs::copy(&path, &copy)?;
            assert_eq!(other.load(&Singleton, &()), Loaded::Corrupt { cause: CorruptCause::Unopened }, "{why}");
        }
        let elsewhere = tempfile::tempdir()?;
        let hers = sealed(elsewhere.path(), 0x5a, b"aiko");
        let Some(copy) = hers.path(&Singleton) else { return Ok(()) };
        std::fs::copy(&path, &copy)?;
        assert_eq!(hers.load(&Singleton, &()), Loaded::Matched(Arc::new(notes)), "her own key opens it in a fresh read");
        Ok(())
    }
}
