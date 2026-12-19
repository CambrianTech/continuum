//! Moving a kind's files from one format to the next, offline (SAVED-STATE.md, "A format change").
//!
//! A load never reads an older format ([`crate::Loaded::Older`]), so a kind whose value must survive a format change
//! is moved by this one owner, with the core down, before a build of the new format starts. A kind declares its move
//! ([`Move`]): the old and new kinds (same name, key and contract), how a value maps, and the files beside the record
//! that each value names. The mover does the rest once, for every kind:
//!
//! 1. **Preflight.** Every record file of the kind is read and must be whole, of this kind, named for its own key, of
//!    the old or the new format, with a generation that has room for one more, and every file it names present.
//!    Their digests are written to a durable manifest and every old record is copied to a backup. Nothing of the
//!    kind's has changed yet; a file that fails any check stops the move here.
//! 2. **Stage.** Each old record's new envelope (same key and contract, the next generation, the mapped value) is
//!    written beside it and read back.
//! 3. **Cut over.** Each staged file replaces its record. From the first replacement the only ways out are forward,
//!    to every record verified at the new format, or [`restore`] of the backup for the old build.
//!
//! A run that was interrupted is resumed against the manifest it left: digests are never taken again, so a file that
//! changed since preflight is refused, never accepted as the new baseline. While a manifest stands the kind is
//! [`moving`], and its owner serves nothing from it.

use crate::envelope::{self, Read, Stamp};
use crate::kind::{Encoded, Key, OwnedFile, Positional, SavedState};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

/// One kind's move from its old format to its new one.
pub trait Move {
    type Old: SavedState<Medium = OwnedFile>;
    type New: SavedState<Key = <Self::Old as SavedState>::Key, Contract = <Self::Old as SavedState>::Contract, Medium = OwnedFile, Value: PartialEq>;
    /// The new value for an old one.
    fn map(old: <Self::Old as SavedState>::Value) -> <Self::New as SavedState>::Value;
    /// The files in the kind's directory an old value names (a pair's weights and moments): they must be there and
    /// must not change while the kind moves.
    fn named_by_old(old: &<Self::Old as SavedState>::Value) -> Vec<String>;
    /// The same, for a value already at the new format.
    fn named_by_new(new: &<Self::New as SavedState>::Value) -> Vec<String>;
}

type Sha = [u8; 32];

/// One record as preflight found it.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
struct Entry {
    file: String,
    /// Whether it was at the old format (it moves) or already at the new one (it is only verified).
    old: bool,
    record: Sha,
    generation: u64,
    named: Vec<(String, Sha)>,
}

/// What preflight verified, kept until the move is whole.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
struct Manifest {
    from: u32,
    to: u32,
    entries: Vec<Entry>,
}

/// What a finished move did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Moved {
    /// Records moved to the new format (by this run or an interrupted one before it).
    pub moved: usize,
    /// Records that were already at the new format and verified.
    pub current: usize,
}

/// Why a kind was not moved. Before `Changed` and `Io` can follow a cutover that began, nothing of the kind's changed.
#[derive(Debug, thiserror::Error)]
pub enum Unmoved {
    #[error("{file}: {why}")]
    Refused { file: String, why: Refusal },
    #[error("{file} changed since preflight: {what}")]
    Changed { file: String, what: &'static str },
    #[error("the manifest left by an earlier run is for formats {from} to {to}, or cannot be read")]
    OtherMove { from: u32, to: u32 },
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

/// Why preflight refused a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum Refusal {
    #[error("not a whole envelope")]
    NotAnEnvelope,
    #[error("an envelope of another kind")]
    OtherKind,
    #[error("format {0}, neither the old nor the new")]
    OtherFormat(u32),
    #[error("its key does not decode, or is not the key its file is named for")]
    KeyNotItsFile,
    #[error("its contract does not decode")]
    Contract,
    #[error("its value does not decode at its format")]
    Value,
    #[error("its generation has no room for the next")]
    GenerationFull,
    #[error("a file it names is not there")]
    NamedMissing,
}

fn sha(bytes: &[u8]) -> Sha {
    Sha256::digest(bytes).into()
}

fn manifest_path<M: Move>(dir: &Path) -> PathBuf {
    dir.join(format!(".{}.move", M::New::KIND))
}

fn backup_dir<M: Move>(dir: &Path) -> PathBuf {
    dir.join(format!(".{}.before-move", M::New::KIND))
}

fn staged(record: &Path) -> PathBuf {
    let mut name = record.as_os_str().to_owned();
    name.push(".moving");
    PathBuf::from(name)
}

/// Whether a move of `kind` in `dir` began and is not whole: its owner serves nothing from the kind until it is.
pub fn moving(dir: &Path, kind: &'static str) -> bool {
    dir.join(format!(".{kind}.move")).exists()
}

/// A record's parts at whichever of the two formats it holds.
struct Parsed<M: Move> {
    key: <M::Old as SavedState>::Key,
    contract: <M::Old as SavedState>::Contract,
    generation: u64,
    saved_at_ms: u64,
    value: Value<M>,
}

enum Value<M: Move> {
    Old(<M::Old as SavedState>::Value),
    New(<M::New as SavedState>::Value),
}

impl<M: Move> Value<M> {
    fn named(&self) -> Vec<String> {
        match self {
            Value::Old(old) => M::named_by_old(old),
            Value::New(new) => M::named_by_new(new),
        }
    }
}

fn parse<M: Move>(file: &str, bytes: &[u8]) -> Result<Parsed<M>, Refusal> {
    let Read::Binary(header) = envelope::read(bytes) else { return Err(Refusal::NotAnEnvelope) };
    if header.kind != M::New::KIND.as_bytes() || M::Old::KIND != M::New::KIND {
        return Err(Refusal::OtherKind);
    }
    let key = <M::Old as SavedState>::Key::decode(header.key).map_err(|_| Refusal::KeyNotItsFile)?;
    if key.file_name(M::New::KIND) != file {
        return Err(Refusal::KeyNotItsFile);
    }
    let contract = <M::Old as SavedState>::Contract::decode(header.contract).map_err(|_| Refusal::Contract)?;
    let value = if header.format == M::Old::FORMAT {
        Value::Old(<M::Old as SavedState>::Value::decode(header.body).map_err(|_| Refusal::Value)?)
    } else if header.format == M::New::FORMAT {
        Value::New(<M::New as SavedState>::Value::decode(header.body).map_err(|_| Refusal::Value)?)
    } else {
        return Err(Refusal::OtherFormat(header.format));
    };
    Ok(Parsed { key, contract, generation: header.generation, saved_at_ms: header.saved_at_ms, value })
}

/// The kind's record files in `dir`, by name, in name order.
fn records(dir: &Path) -> std::io::Result<Vec<String>> {
    let mut names = Vec::new();
    for entry in std::fs::read_dir(dir)? {
        let name = entry?.file_name();
        // every record of ours is named in UTF-8 and ends `.state`: anything else is not a record
        if let Some(name) = name.to_str().filter(|name| name.ends_with(".state") && !name.starts_with('.')) {
            names.push(name.to_owned());
        }
    }
    names.sort_unstable();
    Ok(names)
}

/// Every record checked and digested, old records backed up, and the manifest made durable. Nothing of the kind's own
/// is changed: only this mover's staging files from a run that never reached a manifest are removed.
fn preflight<M: Move>(dir: &Path) -> Result<Manifest, Unmoved> {
    let names = records(dir)?;
    for name in &names {
        match std::fs::remove_file(staged(&dir.join(name))) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
            _ => {}
        }
    }
    let backup = backup_dir::<M>(dir);
    std::fs::create_dir_all(&backup)?;
    let mut entries = Vec::with_capacity(names.len());
    for file in names {
        let refused = |why| Unmoved::Refused { file: file.clone(), why };
        let bytes = std::fs::read(dir.join(&file))?;
        let parsed = parse::<M>(&file, &bytes).map_err(refused)?;
        if parsed.generation == u64::MAX {
            return Err(refused(Refusal::GenerationFull));
        }
        let mut named = Vec::new();
        for name in parsed.value.named() {
            match std::fs::read(dir.join(&name)) {
                Ok(bytes) => named.push((name, sha(&bytes))),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Err(refused(Refusal::NamedMissing)),
                Err(e) => return Err(e.into()),
            }
        }
        let old = matches!(parsed.value, Value::Old(_));
        if old {
            continuum_host::durable::write_replace(&backup.join(&file), &bytes)?;
        }
        entries.push(Entry { file, old, record: sha(&bytes), generation: parsed.generation, named });
    }
    let manifest = Manifest { from: M::Old::FORMAT, to: M::New::FORMAT, entries };
    let mut bytes = Vec::new();
    Positional(manifest.clone()).encode(&mut bytes).map_err(|e| std::io::Error::other(e))?;
    continuum_host::durable::write_replace(&manifest_path::<M>(dir), &bytes)?;
    Ok(manifest)
}

fn manifest_of<M: Move>(dir: &Path) -> Result<Option<Manifest>, Unmoved> {
    let bytes = match std::fs::read(manifest_path::<M>(dir)) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    match Positional::<Manifest>::decode(&bytes) {
        Ok(Positional(manifest)) if manifest.from == M::Old::FORMAT && manifest.to == M::New::FORMAT => Ok(Some(manifest)),
        Ok(Positional(other)) => Err(Unmoved::OtherMove { from: other.from, to: other.to }),
        Err(_) => Err(Unmoved::OtherMove { from: 0, to: 0 }),
    }
}

/// The new envelope for the old record backed up as `entry`.
fn next<M: Move>(dir: &Path, entry: &Entry) -> Result<Vec<u8>, Unmoved> {
    let changed = |what| Unmoved::Changed { file: entry.file.clone(), what };
    let backed = std::fs::read(backup_dir::<M>(dir).join(&entry.file))?;
    if sha(&backed) != entry.record {
        return Err(changed("its backup is not the record preflight read"));
    }
    let Ok(Parsed { key, contract, generation, saved_at_ms, value: Value::Old(old) }) = parse::<M>(&entry.file, &backed) else {
        return Err(changed("its backup no longer reads as the old record"));
    };
    let stamp = Stamp { generation: generation.saturating_add(1), saved_at_ms, build: crate::provenance::build() }; // saturating: preflight refused a full generation
    envelope::encode::<M::New>(&key, &contract, &M::map(old), &stamp).map_err(|e| Unmoved::Io(std::io::Error::other(e)))
}

/// Every file `entry` names still holds the bytes preflight digested.
fn named_unchanged(dir: &Path, entry: &Entry) -> Result<(), Unmoved> {
    for (name, digest) in &entry.named {
        let bytes = std::fs::read(dir.join(name)).map_err(|_| Unmoved::Changed { file: entry.file.clone(), what: "a file it names is gone" })?;
        if sha(&bytes) != *digest {
            return Err(Unmoved::Changed { file: entry.file.clone(), what: "a file it names holds other bytes" });
        }
    }
    Ok(())
}

/// Move the kind's files in `dir`, or finish a move an earlier run began. `Ok` only when every record is verified at
/// the new format, every file each names is unchanged, and the manifest and backup are gone.
pub fn run<M: Move>(dir: &Path) -> Result<Moved, Unmoved> {
    if !dir.exists() {
        return Ok(Moved { moved: 0, current: 0 }); // nothing was ever saved of this kind
    }
    let _mover = continuum_host::durable::lock_path(&dir.join(format!(".{}.move.lock", M::New::KIND)), true)?;
    let manifest = match manifest_of::<M>(dir)? {
        Some(left) => left,
        None => preflight::<M>(dir)?,
    };
    // every check and every staged file before the first replacement
    let mut cutover = Vec::new();
    for entry in &manifest.entries {
        named_unchanged(dir, entry)?;
        let path = dir.join(&entry.file);
        let now = std::fs::read(&path).map_err(|_| Unmoved::Changed { file: entry.file.clone(), what: "the record is gone" })?;
        if !entry.old {
            if sha(&now) != entry.record {
                return Err(Unmoved::Changed { file: entry.file.clone(), what: "a record already at the new format holds other bytes" });
            }
            continue;
        }
        let new = next::<M>(dir, entry)?;
        if now == new {
            continue; // an earlier run replaced it
        }
        if sha(&now) != entry.record {
            return Err(Unmoved::Changed { file: entry.file.clone(), what: "the record is neither what preflight read nor what it moves to" });
        }
        let staging = staged(&path);
        continuum_host::durable::write_replace(&staging, &new)?;
        if std::fs::read(&staging)? != new {
            return Err(Unmoved::Changed { file: entry.file.clone(), what: "its staged file did not read back" });
        }
        cutover.push((staging, path));
    }
    for (staging, path) in cutover {
        continuum_host::durable::replace(&staging, &path)?;
    }
    // whole: every record reads at the new format, as the value its old one maps to
    for entry in &manifest.entries {
        let now = std::fs::read(dir.join(&entry.file))?;
        let whole = match parse::<M>(&entry.file, &now) {
            Ok(Parsed { value: Value::New(_), .. }) => !entry.old || now == next::<M>(dir, entry)?,
            _ => false,
        };
        if !whole {
            return Err(Unmoved::Changed { file: entry.file.clone(), what: "after the cutover it does not read as its new record" });
        }
        named_unchanged(dir, entry)?;
    }
    std::fs::remove_file(manifest_path::<M>(dir))?;
    continuum_host::durable::fence_directory_chain(dir)?;
    std::fs::remove_dir_all(backup_dir::<M>(dir))?;
    let moved = manifest.entries.iter().filter(|entry| entry.old).count();
    Ok(Moved { moved, current: manifest.entries.len() - moved })
}

/// Put back every record a move began on, for the old build: each old record's verified backup replaces whatever
/// stands in its place, then the manifest and backup go. Records that were already at the new format are left.
pub fn restore<M: Move>(dir: &Path) -> Result<usize, Unmoved> {
    let _mover = continuum_host::durable::lock_path(&dir.join(format!(".{}.move.lock", M::New::KIND)), true)?;
    let Some(manifest) = manifest_of::<M>(dir)? else { return Ok(0) };
    let backup = backup_dir::<M>(dir);
    let old: Vec<&Entry> = manifest.entries.iter().filter(|entry| entry.old).collect();
    // the whole backup verified before any record is put back
    for entry in &old {
        if sha(&std::fs::read(backup.join(&entry.file))?) != entry.record {
            return Err(Unmoved::Changed { file: entry.file.clone(), what: "its backup is not the record preflight read" });
        }
    }
    for entry in &old {
        let bytes = std::fs::read(backup.join(&entry.file))?;
        continuum_host::durable::write_replace(&dir.join(&entry.file), &bytes)?;
        match std::fs::remove_file(staged(&dir.join(&entry.file))) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
            _ => {}
        }
    }
    std::fs::remove_file(manifest_path::<M>(dir))?;
    continuum_host::durable::fence_directory_chain(dir)?;
    std::fs::remove_dir_all(&backup)?;
    Ok(old.len())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kind::{Contract, Retention, Undecodable, Unencodable};
    use crate::{Loaded, Store};
    use uuid::Uuid;

    #[derive(Debug, Clone, PartialEq)]
    struct Model(String);
    impl Encoded for Model {
        fn encode(&self, out: &mut Vec<u8>) -> Result<(), Unencodable> {
            out.extend_from_slice(self.0.as_bytes());
            Ok(())
        }
        fn decode(bytes: &[u8]) -> Result<Self, Undecodable> {
            String::from_utf8(bytes.to_vec()).map(Model).map_err(|_| Undecodable::Shape)
        }
    }
    impl Contract for Model {
        fn diverged(&self, saved: &Self) -> Option<&'static str> {
            (self != saved).then_some("model")
        }
    }

    struct Old;
    impl SavedState for Old {
        const KIND: &'static str = "moved-fixture";
        const FORMAT: u32 = 1;
        const RETENTION: Retention = Retention::PerKey { bound: "the test's keys" };
        type Key = Uuid;
        type Contract = Model;
        type Value = Positional<String>;
        type Medium = OwnedFile;
    }
    struct New;
    impl SavedState for New {
        const KIND: &'static str = "moved-fixture";
        const FORMAT: u32 = 2;
        const RETENTION: Retention = Retention::PerKey { bound: "the test's keys" };
        type Key = Uuid;
        type Contract = Model;
        type Value = Positional<(String, bool)>;
        type Medium = OwnedFile;
    }
    struct Fixture;
    impl Move for Fixture {
        type Old = Old;
        type New = New;
        fn map(old: Positional<String>) -> Positional<(String, bool)> {
            Positional((old.0, false))
        }
        fn named_by_old(old: &Positional<String>) -> Vec<String> {
            vec![old.0.clone()]
        }
        fn named_by_new(new: &Positional<(String, bool)>) -> Vec<String> {
            vec![new.0 .0.clone()]
        }
    }

    const A: Uuid = Uuid::from_u128(1);
    const B: Uuid = Uuid::from_u128(2);
    const C: Uuid = Uuid::from_u128(3);

    fn model() -> Model {
        Model("m".into())
    }

    /// A directory holding old records for A and B and one already new for C, each naming a file of its own.
    fn seeded() -> tempfile::TempDir {
        let home = tempfile::tempdir().expect("test: a temp dir"); // expect: the test's own precondition
        let dir = home.path();
        for (key, named) in [(A, "a.bin"), (B, "b.bin")] {
            std::fs::write(dir.join(named), named).expect("test: a named file"); // expect: the test's own precondition
            Store::<Old>::at(dir.to_owned()).save(&key, &model(), &Positional(named.to_owned())).expect("test: an old record"); // expect: the test's own precondition
        }
        std::fs::write(dir.join("c.bin"), "c.bin").expect("test: a named file"); // expect: the test's own precondition
        Store::<New>::at(dir.to_owned()).save(&C, &model(), &Positional(("c.bin".to_owned(), true))).expect("test: a new record"); // expect: the test's own precondition
        crate::round_trip::restart(dir);
        home
    }

    fn read_new(dir: &Path, key: Uuid) -> Loaded<(String, bool)> {
        crate::round_trip::restart(dir);
        Store::<New>::at(dir.to_owned()).load(&key, &model()).map(|value| value.0.clone())
    }

    fn leftovers(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(dir).expect("test: list").filter_map(|e| e.ok()?.file_name().into_string().ok()).filter(|n| n.contains("move") || n.ends_with(".moving")).collect(); // expect: the test's own precondition
        names.retain(|name| !name.ends_with(".lock"));
        names
    }

    // what this catches: a format bump that drops what a kind saved. Old records read at the new format as the value
    // they map to, under the same key and contract; a record already new is untouched; the files they name are never
    // written; nothing of the mover's is left; and a second run finds nothing to do.
    #[test]
    fn a_move_carries_every_record_to_the_new_format_and_is_idempotent() {
        let home = seeded();
        let dir = home.path();
        assert!(matches!(read_new(dir, A), Loaded::Older { found: 1, known: 2 }), "precondition: the new build does not read the old record");
        assert_eq!(run::<Fixture>(dir).expect("test: moved"), Moved { moved: 2, current: 1 }); // expect: the test's own precondition
        assert_eq!(read_new(dir, A), Loaded::Matched(("a.bin".into(), false)));
        assert_eq!(read_new(dir, B), Loaded::Matched(("b.bin".into(), false)));
        assert_eq!(read_new(dir, C), Loaded::Matched(("c.bin".into(), true)), "a record already new keeps its own value");
        assert_eq!(std::fs::read(dir.join("a.bin")).expect("test: named"), b"a.bin", "a named file is never written"); // expect: the test's own precondition
        assert!(leftovers(dir).is_empty() && !moving(dir, New::KIND), "{:?}", leftovers(dir));
        assert_eq!(run::<Fixture>(dir).expect("test: again"), Moved { moved: 0, current: 3 }); // expect: the test's own precondition
    }

    // what this catches: a move that starts on a directory it cannot finish. A record of a third format, debris, a
    // record renamed to another key's file, or one naming a file that is gone stops preflight with every record as it
    // was and no manifest, so the old build still starts.
    #[test]
    fn a_file_preflight_cannot_vouch_for_stops_the_move_with_nothing_changed() {
        for damage in ["debris", "renamed", "named file gone"] {
            let home = seeded();
            let dir = home.path();
            let a = dir.join(A.file_name(Old::KIND));
            let before = std::fs::read(&a).expect("test: A's record"); // expect: the test's own precondition
            match damage {
                "debris" => std::fs::write(dir.join(format!("{}.state", Uuid::from_u128(9))), b"not an envelope").expect("test: debris"), // expect: the test's own precondition
                "renamed" => std::fs::copy(&a, dir.join(format!("{}.state", Uuid::from_u128(9)))).map(|_| ()).expect("test: a copy under another key's name"), // expect: the test's own precondition
                _ => std::fs::remove_file(dir.join("b.bin")).expect("test: remove a named file"), // expect: the test's own precondition
            }
            assert!(matches!(run::<Fixture>(dir), Err(Unmoved::Refused { .. })), "{damage}");
            assert_eq!(std::fs::read(&a).expect("test: A's record"), before, "{damage}: her record is as it was"); // expect: the test's own precondition
            assert!(!moving(dir, New::KIND), "{damage}: no move began");
        }
    }

    // what this catches (Codex, 2026-12-19): a retry after an interrupted cutover accepting what changed meanwhile by
    // digesting it again. One record is replaced as an interrupted run would leave it; then a named file changes, and
    // separately the record already at the new format is damaged. Each retry refuses, the kind stays `moving`, and
    // the old build gets every old record back from the verified backup.
    #[test]
    fn a_retry_after_an_interrupted_cutover_never_rebaselines_what_changed() {
        for damage in ["a named file changed", "a current record damaged"] {
            let home = seeded();
            let dir = home.path();
            let a = dir.join(A.file_name(Old::KIND));
            let old_a = std::fs::read(&a).expect("test: A's record"); // expect: the test's own precondition
            // an interrupted run: preflight done, A replaced, B not yet
            let manifest = preflight::<Fixture>(dir).expect("test: preflight"); // expect: the test's own precondition
            let entry = manifest.entries.iter().find(|entry| entry.file == A.file_name(Old::KIND)).expect("test: A's entry"); // expect: the test's own precondition
            std::fs::write(&a, next::<Fixture>(dir, entry).expect("test: A's new envelope")).expect("test: replace A"); // expect: the test's own precondition
            assert!(moving(dir, New::KIND), "precondition: a move began");
            match damage {
                "a named file changed" => std::fs::write(dir.join("b.bin"), b"other bytes").expect("test: change a named file"), // expect: the test's own precondition
                _ => std::fs::write(dir.join(C.file_name(Old::KIND)), b"damaged").expect("test: damage C"), // expect: the test's own precondition
            }
            assert!(matches!(run::<Fixture>(dir), Err(Unmoved::Changed { .. })), "{damage}");
            assert!(moving(dir, New::KIND), "{damage}: the move is not whole, and says so");
            assert!(matches!(run::<Fixture>(dir), Err(Unmoved::Changed { .. })), "{damage}: a second retry refuses the same way");
            assert_eq!(restore::<Fixture>(dir).expect("test: restored"), 2, "{damage}"); // expect: the test's own precondition
            assert_eq!(std::fs::read(&a).expect("test: A's record"), old_a, "{damage}: the old build reads what it wrote"); // expect: the test's own precondition
            assert!(leftovers(dir).is_empty(), "{damage}: {:?}", leftovers(dir));
        }
    }

    // what this catches: an interrupted cutover that a rerun cannot finish. With A already replaced and B only
    // staged, the rerun completes both and leaves nothing behind.
    #[test]
    fn a_rerun_finishes_an_interrupted_cutover() {
        let home = seeded();
        let dir = home.path();
        let manifest = preflight::<Fixture>(dir).expect("test: preflight"); // expect: the test's own precondition
        for (key, replace) in [(A, true), (B, false)] {
            let file = key.file_name(Old::KIND);
            let entry = manifest.entries.iter().find(|entry| entry.file == file).expect("test: its entry"); // expect: the test's own precondition
            let new = next::<Fixture>(dir, entry).expect("test: its new envelope"); // expect: the test's own precondition
            let target = if replace { dir.join(&file) } else { staged(&dir.join(&file)) };
            std::fs::write(target, new).expect("test: as an interrupted run left it"); // expect: the test's own precondition
        }
        assert_eq!(run::<Fixture>(dir).expect("test: finished"), Moved { moved: 2, current: 1 }); // expect: the test's own precondition
        assert_eq!(read_new(dir, B), Loaded::Matched(("b.bin".into(), false)));
        assert!(leftovers(dir).is_empty(), "{:?}", leftovers(dir));
    }
}
