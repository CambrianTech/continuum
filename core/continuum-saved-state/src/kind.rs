//! What an owner declares about one kind of saved state. Implemented once per kind; the trunk
//! ([`crate::Store`]) owns placement, the envelope, validation, the verdict and its probe.
//!
//! Every part a kind saves writes its own bytes and reads them back ([`Encoded`]); its contract also
//! names the field that diverged ([`Contract`]). None of these has a default: a kind that does not
//! implement them does not compile (SAVED-STATE.md section 7).

use serde::de::DeserializeOwned;
use serde::Serialize;
use std::time::Duration;

/// Why bytes did not read back as the part that should have written them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Undecodable {
    /// Fewer bytes than the part's layout needs.
    Short,
    /// Bytes past the end of the part's layout.
    Trailing,
    /// A positional encoding whose shape is not the part's (`positional`).
    Shape,
}

/// Why a part could not be written.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum Unencodable {
    /// A part longer than its length field in the envelope holds (a key past 64 KiB, a kind name
    /// past 255 bytes, a body past 4 GiB).
    #[error("the {part} is {len} bytes, past what its length field holds")]
    Oversize { part: &'static str, len: usize },
    /// A value whose shape the positional encoding cannot express (a map keyed by a struct).
    #[error("the value has a shape the positional encoding cannot express")]
    Shape,
}

/// A part of a saved value that writes its own bytes and reads them back exactly.
pub trait Encoded: Sized {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), Unencodable>;
    fn decode(bytes: &[u8]) -> Result<Self, Undecodable>;
}

/// The facts a value is valid under, compared at load: the first field that differs, by name.
pub trait Contract: Encoded + PartialEq {
    fn diverged(&self, saved: &Self) -> Option<&'static str>;
}

/// A value of no bytes: a kind valid under any world, a key of one file.
impl Encoded for () {
    fn encode(&self, _out: &mut Vec<u8>) -> Result<(), Unencodable> {
        Ok(())
    }
    fn decode(bytes: &[u8]) -> Result<Self, Undecodable> {
        if bytes.is_empty() { Ok(()) } else { Err(Undecodable::Trailing) }
    }
}
impl Contract for () {
    fn diverged(&self, _saved: &Self) -> Option<&'static str> {
        None
    }
}

/// Bytes are their own encoding: copied in, copied out, never walked.
impl Encoded for Vec<u8> {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), Unencodable> {
        out.extend_from_slice(self);
        Ok(())
    }
    fn decode(bytes: &[u8]) -> Result<Self, Undecodable> {
        Ok(bytes.to_vec())
    }
}

impl Encoded for uuid::Uuid {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), Unencodable> {
        out.extend_from_slice(self.as_bytes());
        Ok(())
    }
    fn decode(bytes: &[u8]) -> Result<Self, Undecodable> {
        uuid::Uuid::from_slice(bytes).map_err(|_| if bytes.len() < 16 { Undecodable::Short } else { Undecodable::Trailing })
    }
}

/// A container the kind cannot implement [`Encoded`] on (a `BTreeMap`, a `Vec` of its records),
/// written by position. The kind names it in its own `type Value`, so the choice of encoding is
/// in its declaration. `transparent` keeps the JSON files from before the binary envelope readable
/// by the one-release migration.
#[derive(Debug, Clone, Default, PartialEq, Serialize, serde::Deserialize)]
#[serde(transparent)]
pub struct Positional<T>(pub T);

impl<T: Serialize + DeserializeOwned> Encoded for Positional<T> {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), Unencodable> {
        positional::encode(&self.0, out)
    }
    fn decode(bytes: &[u8]) -> Result<Self, Undecodable> {
        positional::decode(bytes).map(Positional)
    }
}

/// A structured value written by position: MessagePack arrays, so no field name is written. A kind
/// whose value is a tree of fields calls these from its own [`Encoded`] impl, and says so there.
pub mod positional {
    use super::{Undecodable, Unencodable};
    use serde::de::DeserializeOwned;
    use serde::Serialize;

    /// Writing into a `Vec` fails only for a shape serde cannot express here: a defect of the
    /// kind's type, which its round trip finds.
    pub fn encode<T: Serialize>(value: &T, out: &mut Vec<u8>) -> Result<(), Unencodable> {
        rmp_serde::encode::write(out, value).map_err(|_| Unencodable::Shape)
    }

    pub fn decode<T: DeserializeOwned>(bytes: &[u8]) -> Result<T, Undecodable> {
        rmp_serde::from_slice(bytes).map_err(|_| Undecodable::Shape)
    }
}

/// One kind of state that outlives a process.
pub trait SavedState {
    /// The kind's name: its file stem when it has one file, and the `kind` field of every probe.
    const KIND: &'static str;
    /// The envelope format. Bumped on any incompatible change to `Value`, `Key` or `Contract`; a
    /// file of another format loads as `Newer` or `Older`, never as a guess.
    const FORMAT: u32;
    /// How long a saved value stays valid and what bounds the files.
    const RETENTION: Retention;
    /// Whose state this is. Typed, never a formatted string.
    type Key: Key;
    /// The facts the value is valid under (model revision, engine incarnation, a cursor). Saved
    /// with the value and compared at load: a mismatch names the field. `()` for a kind whose value
    /// holds under any world the node can be in. `Serialize` only to read a JSON file from before
    /// the binary envelope (`crate::envelope::legacy`, removed with card bf0574a4).
    type Contract: Contract + Serialize;
    /// The state itself. The process decodes it once per key and hands every load the same
    /// `Arc` (`crate::memory`). `DeserializeOwned` only for the JSON migration, as above.
    type Value: Encoded + DeserializeOwned + Send + Sync + 'static;
    /// Who places the bytes. Only [`OwnedFile`] exists in this slice.
    type Medium: Medium;

    /// The one migration seam: a file of format `found` (0 is a file from before the envelope,
    /// `old` the whole file; otherwise `old` is its value) read into the current value, or `None`
    /// to leave it `Older`. Loaded as `Upgraded`, probed, and rewritten at the current format by
    /// the next save; deleted once no node holds a file that old.
    fn upgrade(_found: u32, _old: serde_json::Value) -> Option<Self::Value> {
        None
    }

    /// The binary envelope's migration seam: the body of an envelope of format `found` (older than
    /// [`Self::FORMAT`], its key and contract already matched) read into the current value, or `None` to
    /// leave it `Older`. Loaded as `Upgraded` and rewritten at the current format by the next save. A
    /// kind that adds a field upgrades here instead of starting every saved value over.
    fn upgrade_body(_found: u32, _body: &[u8]) -> Option<Self::Value> {
        None
    }
}

/// An upgrade for a kind whose file before the envelope was exactly its value: adopts format 0,
/// refuses every other. One line in each kind that moved onto the contract without changing shape.
/// Removed by card bf0574a4 once no node reports `state.load.upgraded` over a deploy cycle.
pub fn adopt_bare<V: DeserializeOwned>(found: u32, old: serde_json::Value) -> Option<V> {
    if found != 0 {
        return None;
    }
    serde_json::from_value(old).ok() // disk boundary: a pre-envelope file is the value itself; undecodable stays Older
}

/// A kind whose value can be measured again from nothing: a curve, a rate, a demand the next
/// partition re-records. Only such a kind may read anything but `Matched` as an empty value
/// ([`crate::Store::load_rebuildable`]); the trunk has already probed what was found. Every
/// other kind matches [`crate::Loaded`] itself, so the compiler, not a comment, decides who may
/// start empty.
pub trait Rebuildable: SavedState<Value: Default> {}

/// Whose state a file holds, and the file it lives in under the kind's directory. A load compares
/// the saved key's bytes with the asked key's encoding: nothing is decoded to check it.
pub trait Key: Encoded + DeserializeOwned + PartialEq {
    fn file_name(&self, kind: &'static str) -> String;
}

/// The key of a kind with one value per node: its file is `<kind>.state`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Singleton;

impl Encoded for Singleton {
    fn encode(&self, _out: &mut Vec<u8>) -> Result<(), Unencodable> {
        Ok(())
    }
    fn decode(bytes: &[u8]) -> Result<Self, Undecodable> {
        if bytes.is_empty() { Ok(Singleton) } else { Err(Undecodable::Trailing) }
    }
}

impl Key for Singleton {
    fn file_name(&self, kind: &'static str) -> String {
        format!("{kind}.state")
    }
}

/// A persona's (or any uuid-identified owner's) state: its file is `<uuid>.state`.
impl Key for uuid::Uuid {
    fn file_name(&self, _kind: &'static str) -> String {
        format!("{self}.state")
    }
}

/// The JSON file a key's state lived in before the binary envelope: read once by the migration,
/// removed when the binary file is placed (card bf0574a4).
pub(crate) fn legacy_file_name<K: Key>(key: &K, kind: &'static str) -> String {
    let name = key.file_name(kind);
    match name.strip_suffix(".state") {
        Some(stem) => format!("{stem}.json"),
        None => name,
    }
}

/// How a kind's envelope crosses to disk: the store hands it the envelope's bytes to place and
/// takes back the envelope's bytes it read. Everything else (the envelope, placement under the
/// key's lock, generations, verdicts, the one in-memory copy) is the trunk's, once, whatever the
/// medium. A kind names its medium; the store holds one.
pub trait Medium: Clone + Send + Sync {
    /// The bytes placed on disk for an envelope's `plain` bytes.
    fn to_disk(&self, plain: &[u8]) -> Result<Vec<u8>, SealError>;
    /// An envelope's bytes from what is on disk; `Err` when they cannot be had (a seal that does
    /// not open), which loads as [`crate::loaded::CorruptCause::Unopened`].
    fn from_disk(&self, placed: Vec<u8>) -> Result<Vec<u8>, SealError>;
}

/// The core writes the whole value as one small file, replaced atomically on every save.
#[derive(Clone, Copy, Debug)]
pub struct OwnedFile;
impl Medium for OwnedFile {
    fn to_disk(&self, plain: &[u8]) -> Result<Vec<u8>, SealError> {
        Ok(plain.to_vec())
    }
    fn from_disk(&self, placed: Vec<u8>) -> Result<Vec<u8>, SealError> {
        Ok(placed)
    }
}

/// Why a seal could not seal or open: the seal's own error, kept typed (its owner's key store, a
/// binding that does not match), never flattened to text.
#[derive(Debug, thiserror::Error)]
#[error(transparent)]
pub struct SealError(Box<dyn std::error::Error + Send + Sync + 'static>);

impl SealError {
    pub fn of(cause: impl std::error::Error + Send + Sync + 'static) -> Self {
        Self(Box::new(cause))
    }
}

/// Who seals a value at rest: her own key (her mind store's, PRIVACY-OF-THOUGHT §3-4), handed in
/// by the owner, so this floor names no key or cipher. Sealing binds the bytes to `binding`
/// (the kind and key), so a sealed file can never be opened as another.
pub trait Seal: Send + Sync {
    fn seal(&self, binding: &[u8], plain: &[u8]) -> Result<Vec<u8>, SealError>;
    fn open(&self, binding: &[u8], sealed: &[u8]) -> Result<Vec<u8>, SealError>;
}

/// A value hers alone (CONTINUUM-ENGINE 5.1): the same one small file, sealed, so nothing private
/// is plaintext at rest. Any owner with private state declares a kind of this medium and gets the
/// whole contract with it.
#[derive(Clone)]
pub struct Sealed {
    pub seal: std::sync::Arc<dyn Seal>,
    /// What the seal binds every file of this store to.
    pub binding: std::sync::Arc<[u8]>,
}
impl Medium for Sealed {
    fn to_disk(&self, plain: &[u8]) -> Result<Vec<u8>, SealError> {
        self.seal.seal(&self.binding, plain)
    }
    fn from_disk(&self, placed: Vec<u8>) -> Result<Vec<u8>, SealError> {
        self.seal.open(&self.binding, &placed)
    }
}

/// How long a saved value is valid and what bounds its files: declared data, never a constant
/// in the owner's code.
#[derive(Debug, Clone, Copy)]
pub enum Retention {
    /// One file per key, replaced in place: the files are bounded by the keys `bound` names, and
    /// a value never ages out by time alone.
    PerKey { bound: &'static str },
    /// One file per key, and a value older than `max_age()` loads as `Stale`. `max_age` answers
    /// from a measurement (a resident's return gap, a rotation window); `source` names it.
    Aged { bound: &'static str, max_age: fn() -> Duration, source: &'static str },
}

impl Retention {
    /// What bounds the files, for a reader of the registry.
    pub const fn bound(&self) -> &'static str {
        match self {
            Retention::PerKey { bound } | Retention::Aged { bound, .. } => bound,
        }
    }
}
