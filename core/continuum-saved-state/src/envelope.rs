//! The one envelope every saved value travels in: a fixed little-endian header, then the value's
//! bytes (SAVED-STATE.md section 7).
//!
//! ```text
//! [magic "CSV\x01"][u32 header length][header][u32 body length][body]
//! header = [u32 format][u64 generation][u64 saved_at_ms][u8 len, kind][u8 len, build][u16 len, key][u32 len, contract]
//! ```
//!
//! A load reads the header only: kind and format as bytes and integers, the key as the bytes of the
//! asked key's encoding, the contract decoded and asked which field diverged. The body is decoded
//! only when everything above matched.

use crate::kind::{Contract, Encoded, Retention, SavedState, Unencodable};
use crate::loaded::{CorruptCause, Loaded};
use std::time::Duration;

const MAGIC: &[u8; 4] = b"CSV\x01";

/// The facts written beside a value.
pub(crate) struct Stamp<'a> {
    pub(crate) generation: u64,
    pub(crate) saved_at_ms: u64,
    pub(crate) build: Option<&'a str>,
}

/// The envelope's bytes for `value` under `key` and `contract`.
pub(crate) fn encode<K: SavedState>(key: &K::Key, contract: &K::Contract, value: &K::Value, stamp: &Stamp<'_>) -> Result<Vec<u8>, Unencodable> {
    let mut key_bytes = Vec::new();
    key.encode(&mut key_bytes)?;
    let mut contract_bytes = Vec::new();
    contract.encode(&mut contract_bytes)?;
    let mut body = Vec::new();
    value.encode(&mut body)?;
    let kind = K::KIND.as_bytes();
    let build = stamp.build.map_or(&[][..], str::as_bytes);
    let mut header = Vec::with_capacity(32 + kind.len() + build.len() + key_bytes.len() + contract_bytes.len());
    header.extend_from_slice(&K::FORMAT.to_le_bytes());
    header.extend_from_slice(&stamp.generation.to_le_bytes());
    header.extend_from_slice(&stamp.saved_at_ms.to_le_bytes());
    put_run::<u8>(&mut header, "kind", kind)?;
    put_run::<u8>(&mut header, "build", build)?;
    put_run::<u16>(&mut header, "key", &key_bytes)?;
    put_run::<u32>(&mut header, "contract", &contract_bytes)?;
    let mut out = Vec::with_capacity(MAGIC.len() + 8 + header.len() + body.len());
    out.extend_from_slice(MAGIC);
    put_run::<u32>(&mut out, "header", &header)?;
    put_run::<u32>(&mut out, "body", &body)?;
    Ok(out)
}

/// A length field of the envelope: how many bytes it holds, written little-endian.
trait Length: TryFrom<usize> {
    fn put(self, out: &mut Vec<u8>);
}
impl Length for u8 {
    fn put(self, out: &mut Vec<u8>) {
        out.push(self);
    }
}
impl Length for u16 {
    fn put(self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.to_le_bytes());
    }
}
impl Length for u32 {
    fn put(self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.to_le_bytes());
    }
}

/// `run` behind its length; a run past what its field holds is refused, never cut.
fn put_run<L: Length>(out: &mut Vec<u8>, part: &'static str, run: &[u8]) -> Result<(), Unencodable> {
    let Ok(len) = L::try_from(run.len()) else { return Err(Unencodable::Oversize { part, len: run.len() }) };
    len.put(out);
    out.extend_from_slice(run);
    Ok(())
}

/// The header of an envelope, borrowed from its bytes: nothing in it is copied or decoded.
pub(crate) struct Header<'a> {
    pub(crate) format: u32,
    pub(crate) generation: u64,
    pub(crate) saved_at_ms: u64,
    pub(crate) kind: &'a [u8],
    pub(crate) key: &'a [u8],
    pub(crate) contract: &'a [u8],
    pub(crate) body: &'a [u8],
}

/// Reads fixed fields off the front of a byte slice; `None` when it runs short.
struct Cursor<'a>(&'a [u8]);

impl<'a> Cursor<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        if self.0.len() < n {
            return None;
        }
        let (head, rest) = self.0.split_at(n);
        self.0 = rest;
        Some(head)
    }
    /// A fixed field: its width is its type's, so no length is spelled and no slice is converted.
    fn array<const N: usize>(&mut self) -> Option<[u8; N]> {
        let (head, rest) = self.0.split_first_chunk::<N>()?;
        self.0 = rest;
        Some(*head)
    }
    fn u8(&mut self) -> Option<u8> {
        self.array().map(u8::from_le_bytes)
    }
    fn u16(&mut self) -> Option<u16> {
        self.array().map(u16::from_le_bytes)
    }
    fn u32(&mut self) -> Option<u32> {
        self.array().map(u32::from_le_bytes)
    }
    fn u64(&mut self) -> Option<u64> {
        self.array().map(u64::from_le_bytes)
    }
    fn run_u8(&mut self) -> Option<&'a [u8]> {
        let len = self.u8()?;
        self.take(usize::from(len))
    }
    fn run_u16(&mut self) -> Option<&'a [u8]> {
        let len = self.u16()?;
        self.take(usize::from(len))
    }
    fn run_u32(&mut self) -> Option<&'a [u8]> {
        let len = self.u32()?;
        self.take(len as usize)
    }
}

/// What the bytes on disk are.
pub(crate) enum Read<'a> {
    Binary(Header<'a>),
    /// Not this envelope: a JSON file from before it (`legacy`), or debris.
    Foreign,
    /// The magic and then bytes that do not hold a whole envelope: a torn write.
    Torn,
}

pub(crate) fn read(bytes: &[u8]) -> Read<'_> {
    let Some(rest) = bytes.strip_prefix(MAGIC.as_slice()) else { return Read::Foreign };
    let mut outer = Cursor(rest);
    let (Some(header), Some(body)) = (outer.run_u32(), outer.run_u32()) else { return Read::Torn };
    if !outer.0.is_empty() {
        return Read::Torn;
    }
    let mut at = Cursor(header);
    let parsed = (|| {
        Some(Header {
            format: at.u32()?,
            generation: at.u64()?,
            saved_at_ms: at.u64()?,
            kind: at.run_u8()?,
            key: {
                let _build = at.run_u8()?; // provenance: recorded, never compared
                at.run_u16()?
            },
            contract: at.run_u32()?,
            body,
        })
    })();
    match parsed {
        Some(header) if at.0.is_empty() => Read::Binary(header),
        _ => Read::Torn,
    }
}

/// The generation of the envelope in `bytes`; 0 for anything that is not one (absent, torn, a file
/// from before the binary envelope), which the next write supersedes.
pub(crate) fn generation_of(bytes: &[u8]) -> u64 {
    match read(bytes) {
        Read::Binary(header) => header.generation,
        Read::Foreign | Read::Torn => 0,
    }
}

/// The verdict on the envelope `header` read for `key` under the `live` contract at `now_ms`.
/// Checked in the order a reader can trust: kind, format, key, contract, age, then the body, which
/// is decoded only here, once everything above matched.
pub(crate) fn verdict<K: SavedState>(header: &Header<'_>, key: &K::Key, live: &K::Contract, now_ms: u64) -> Loaded<K::Value> {
    if header.kind != K::KIND.as_bytes() {
        return Loaded::Corrupt { cause: CorruptCause::OtherKind };
    }
    if header.format > K::FORMAT {
        return Loaded::Newer { found: header.format, known: K::FORMAT };
    }
    let mut asked = Vec::new();
    if key.encode(&mut asked).is_err() || header.key != asked.as_slice() {
        return Loaded::Corrupt { cause: CorruptCause::OtherKey };
    }
    let saved = match K::Contract::decode(header.contract) {
        Ok(saved) => saved,
        Err(_) => return Loaded::Corrupt { cause: CorruptCause::Undecodable },
    };
    if let Some(what) = live.diverged(&saved) {
        return Loaded::Diverged { what: what.into() };
    }
    if let Retention::Aged { max_age, .. } = K::RETENTION {
        let max_age = max_age();
        let age = Duration::from_millis(now_ms.saturating_sub(header.saved_at_ms));
        if age >= max_age {
            return Loaded::Stale { age, max_age };
        }
    }
    if header.format < K::FORMAT {
        return match K::upgrade_body(header.format, header.body) {
            Some(value) => Loaded::Upgraded { value, from: header.format },
            None => Loaded::Older { found: header.format, known: K::FORMAT },
        };
    }
    match K::Value::decode(header.body) {
        Ok(value) => Loaded::Matched(value),
        Err(_) => Loaded::Corrupt { cause: CorruptCause::Undecodable },
    }
}

/// MIGRATION, ONE RELEASE (card bf0574a4): the JSON envelope every kind wrote before the binary one,
/// read once, loaded as `Upgraded`, and replaced by the next save. Deleted with `adopt_bare`.
pub(crate) mod legacy {
    use crate::kind::SavedState;
    use crate::loaded::{CorruptCause, Loaded};
    use serde_json::Value;

    /// The verdict on a JSON file for `key` under `live`: its value when it was this kind's envelope
    /// at this format for this key under this contract (or the kind's own upgrade of an older one).
    pub(crate) fn verdict<K: SavedState>(bytes: &[u8], key: &K::Key, live: &K::Contract) -> Loaded<K::Value> {
        let mut doc = match serde_json::from_slice::<Value>(bytes) { // disk boundary: a file from before the binary envelope, read once
            Ok(Value::Object(doc)) => doc,
            Ok(bare) => return older::<K>(0, bare),
            Err(_) => return Loaded::Corrupt { cause: CorruptCause::NotAnEnvelope },
        };
        let (Some(Value::String(kind)), Some(format)) = (doc.get("kind"), doc.get("format").and_then(Value::as_u64)) else {
            return older::<K>(0, Value::Object(doc));
        };
        if kind != K::KIND {
            return Loaded::Corrupt { cause: CorruptCause::OtherKind };
        }
        let found = u32::try_from(format).unwrap_or(u32::MAX); // unwrap_or: a format past u32 is newer than any build
        if found > K::FORMAT {
            return Loaded::Newer { found, known: K::FORMAT };
        }
        let value = doc.remove("value").unwrap_or(Value::Null); // unwrap_or: an envelope with no value upgrades from nothing, which the kind refuses
        if found < K::FORMAT {
            return older::<K>(found, value);
        }
        match doc.remove("key").map(serde_json::from_value::<K::Key>) { // disk boundary: the legacy envelope's key
            Some(Ok(stored)) if stored == *key => {}
            Some(Ok(_)) => return Loaded::Corrupt { cause: CorruptCause::OtherKey },
            Some(Err(_)) | None => return Loaded::Corrupt { cause: CorruptCause::Undecodable },
        }
        let Ok(live_doc) = serde_json::to_value(live) else { return Loaded::Corrupt { cause: CorruptCause::Undecodable } }; // disk boundary: the live contract in the legacy envelope's shape
        if doc.get("contract") != Some(&live_doc) {
            return Loaded::Diverged { what: "contract".into() };
        }
        match serde_json::from_value::<K::Value>(value) { // disk boundary: the legacy envelope's value
            Ok(value) => Loaded::Upgraded { value, from: found },
            Err(_) => Loaded::Corrupt { cause: CorruptCause::Undecodable },
        }
    }

    fn older<K: SavedState>(found: u32, old: Value) -> Loaded<K::Value> {
        match K::upgrade(found, old) {
            Some(value) => Loaded::Upgraded { value, from: found },
            None => Loaded::Older { found, known: K::FORMAT },
        }
    }
}
