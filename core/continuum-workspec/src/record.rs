//! A run record: entries one per line, append-only, each naming the one before (spec, "Run record" and "Proof").
//!
//! For an entry: take it without `id` and `sig`; those canonical bytes are what is hashed and signed. `id` is their
//! identity, `sig.value` the Ed25519 signature of them by `sig.key`, `prev` the id of the entry before, and the
//! first entry has `seq` 0 and `prev` null.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::admission::{Admission, Binding, Holding, Kind, Refused, Resting, Written};
use crate::canonical::{canonical, NotCanonical};
use crate::id::Id;
use crate::proof::{Alg, Proof, Unpadded};
use crate::signs::{signed_by, Signs, PUBLIC_KEY_LEN};
use crate::time::Time;

/// The last entry of a record: what the next one is chained to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Head {
    pub seq: u64,
    pub id: Id,
}

impl Head {
    /// The `seq` of the entry that follows `before`: the spec's first entry has `seq` 0.
    fn following(before: Option<&Head>) -> u64 {
        match before {
            None => 0,
            Some(head) => head.seq + 1,
        }
    }
}

/// A record whose every id, link and signature holds, and whose every entry is by a key the record admits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Verified {
    /// The run every entry names: one record is one run.
    pub run: String,
    pub head: Head,
    /// The order and recipe its `opened` entry names: compare them with the documents in hand ([`document`]).
    pub opened: Opened,
    /// The key that signed each entry, in order. Whose the keeper's is, is the trust file's to say; every other
    /// key was admitted by the record itself.
    pub signers: Vec<[u8; PUBLIC_KEY_LEN]>,
    /// Who may write next ([`Verified::admits`]).
    pub admission: Admission,
}

impl Verified {
    /// Would `line` hold as the next entry? Judged exactly as [`verify`] would judge it once written: its id,
    /// link, run, signature, and whether its signer may write it. A writer asks this before it writes.
    pub fn admits(&self, line: &str) -> Result<Admitted, Why> {
        let held = entry(line, Some(&self.head))?;
        if held.run != self.run {
            return Err(Why::OtherRun);
        }
        let resting = self.admission.clone().take(&held.written())?; // cold: one small state per entry being written
        Ok(Admitted { head: held.head, resting })
    }

    /// How the vouches `admitted` rests on stand to `held`, the work its writer holds now
    /// ([`Admission::binding`]): only the vouches the rule admitted that entry by are asked.
    pub fn binding(&self, admitted: &Admitted, held: &Holding) -> Binding {
        self.admission.binding(&admitted.resting, held)
    }
}

/// An entry the record would take next: where it would stand, and what the rule admitted it by.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Admitted {
    pub head: Head,
    pub resting: Resting,
}

/// What a run began on: the `opened` entry's body.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Opened {
    pub order: Id,
    pub recipe: Id,
    /// The seats the recipe lets decide, copied here so the record alone says who besides the keeper may
    /// vouch. None: the keeper alone.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub decides: Vec<String>,
}

/// The record does not hold, at this line (counted from 1; 0 for a record with no lines).
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
#[error("line {line}: {why}")]
pub struct Broken {
    pub line: usize,
    pub why: Why,
    /// The last entry before it, where the record held that far: what a keeper recovers from.
    pub held: Option<Head>,
}

/// The id an entry says it has, and the one its bytes give.
#[derive(Debug, PartialEq, Eq)]
pub struct Mismatch {
    pub recorded: Id,
    pub computed: Id,
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum Why {
    #[error("the record has no entries")]
    Empty,
    #[error("not one JSON object with an `id` and an ed25519 `sig`")]
    NotAnEntry,
    #[error("{0}")]
    NotCanonical(#[from] NotCanonical),
    #[error("its id is {} and it says {}", .0.computed, .0.recorded)]
    Id(Box<Mismatch>),
    #[error("no `seq`, `prev` and `kind` of the form the chain needs")]
    NotChained,
    #[error("seq {found} where {expected} follows")]
    Seq { expected: u64, found: u64 },
    #[error("prev does not name the entry before")]
    Prev,
    #[error("the signature is not this key's over this entry")]
    Signature,
    #[error("the first entry is not `opened` naming an order and a recipe")]
    NotOpened,
    #[error("entry of another run")]
    OtherRun,
    #[error("no `at` that is a time as the spec writes one")]
    NotATime,
    #[error("{0}")]
    Refused(#[from] Refused),
}

/// The identity of a JSON document (a recipe, an order, a trust file): the hash of its canonical form.
pub fn document(json: &[u8]) -> Result<Id, Why> {
    let value: Value = serde_json::from_slice(json).map_err(|_| Why::NotAnEntry)?;
    Ok(Id::of(&canonical(&value)?))
}

/// Checks the whole record from the file alone: its chain, its signatures, and that each entry is by a key the
/// record itself admits.
pub fn verify(record: &str) -> Result<Verified, Broken> {
    let mut so_far: Option<Verified> = None;
    for (line, text) in record.split_terminator('\n').enumerate() {
        let before = so_far.as_ref().map(|so_far| so_far.head);
        let broken = |why| Broken { line: line + 1, why, held: before };
        let mut held = entry(text, before.as_ref()).map_err(broken)?;
        so_far = Some(match (so_far, held.opened.take()) {
            (None, Some(opened)) => Verified { admission: Admission::begun(held.key, held.at, &opened.decides), run: held.run, head: held.head, opened, signers: vec![held.key] },
            (None, None) => return Err(broken(Why::NotOpened)),
            // the chain orders entries; only this ties each of them to the run the first one opened
            (Some(so_far), _) if so_far.run != held.run => return Err(broken(Why::OtherRun)),
            (Some(mut so_far), _) => {
                so_far.admission.take(&held.written()).map_err(|refused| broken(refused.into()))?;
                so_far.head = held.head;
                so_far.signers.push(held.key);
                so_far
            }
        });
    }
    so_far.ok_or(Broken { line: 0, why: Why::Empty, held: None })
}

/// A line as it is written: its proof, and everything else exactly as it was signed.
#[derive(Deserialize)]
struct Line {
    id: Id,
    sig: Proof,
    #[serde(flatten)]
    signed: Map<String, Value>,
}

/// What the chain reads of an entry. `prev` must be written, as null or an id: an entry without one is not chained.
#[derive(Deserialize)]
struct Chained {
    run: String,
    #[serde(default, deserialize_with = "timed")]
    at: Option<Time>,
    /// An earlier entry this one takes the place of.
    #[serde(default)]
    replaces: Option<Id>,
    seq: u64,
    #[serde(default, deserialize_with = "written")]
    prev: Option<Option<Id>>,
    kind: Kind,
}

/// A time that is there and is not one reads as none, and the entry is refused for it by name.
fn timed<'de, D: serde::Deserializer<'de>>(from: D) -> Result<Option<Time>, D::Error> {
    Ok(Option::<std::borrow::Cow<'de, str>>::deserialize(from)?.and_then(|text| Time::read(&text)))
}

fn written<'de, D: serde::Deserializer<'de>>(from: D) -> Result<Option<Option<Id>>, D::Error> {
    Option::<Id>::deserialize(from).map(Some)
}

#[derive(Deserialize)]
struct Opening {
    body: Opened,
}

/// One entry that holds against the one before it.
#[derive(Debug)]
pub(crate) struct Held {
    pub(crate) head: Head,
    pub(crate) run: String,
    at: Time,
    replaces: Option<Id>,
    kind: Kind,
    /// The entry's `body`: an object, empty where the entry has none.
    body: Value,
    key: [u8; PUBLIC_KEY_LEN],
    /// What it opened, when it is the first entry.
    opened: Option<Opened>,
}

impl Held {
    fn written(&self) -> Written<'_> {
        Written { id: self.head.id, key: self.key, at: self.at, replaces: self.replaces, kind: self.kind, body: &self.body }
    }
}

/// One line against the entry before it: the cheap checks first (id, seq, prev), the signature last.
pub(crate) fn entry(line: &str, before: Option<&Head>) -> Result<Held, Why> {
    let Line { id: recorded, sig, signed } = serde_json::from_str(line).map_err(|_| Why::NotAnEntry)?;
    let signed = Value::Object(signed);
    let bytes = canonical(&signed)?;
    let computed = Id::of(&bytes);
    if computed != recorded {
        return Err(Why::Id(Box::new(Mismatch { recorded, computed })));
    }
    let Chained { run, at, replaces, seq, prev: Some(prev), kind } = Chained::deserialize(&signed).map_err(|_| Why::NotChained)? else { return Err(Why::NotChained) };
    let expected = Head::following(before);
    if seq != expected {
        return Err(Why::Seq { expected, found: seq });
    }
    if prev != before.map(|before| before.id) {
        return Err(Why::Prev);
    }
    if !signed_by(&sig.key.0, &bytes, &sig.value.0) {
        return Err(Why::Signature);
    }
    let opened = match (before, kind) {
        (None, Kind::Opened) => Some(Opening::deserialize(&signed).map_err(|_| Why::NotOpened)?.body),
        (None, _) => return Err(Why::NotOpened),
        (Some(_), _) => None,
    };
    let at = at.ok_or(Why::NotATime)?;
    // an entry with no body has nothing in it to read, which each kind then judges
    let body = match signed {
        Value::Object(mut fields) => match fields.remove("body") {
            Some(body) => body,
            None => Value::Object(Map::new()),
        },
        _ => Value::Object(Map::new()),
    };
    Ok(Held { head: Head { seq, id: computed }, run, at, replaces, kind, body, key: sig.key.0, opened })
}

/// What an identity wants to add to a run: everything of an entry but its place in the chain and its proof.
#[derive(Debug)]
pub struct Draft<'a> {
    pub run: &'a str,
    /// UTC, as the spec writes times (`2026-12-16T09:00:00Z`). The caller's clock: this crate has none.
    pub at: &'a str,
    pub by: &'a str,
    pub kind: &'a str,
    pub body: Map<String, Value>,
}

/// An entry as it is signed: the spec's fields, in no particular order (the canonical form orders them).
#[derive(Serialize)]
struct Unsigned<'a> {
    #[serde(rename = "forge-alloy")]
    spec: &'static str,
    is: &'static str,
    run: &'a str,
    seq: u64,
    prev: Option<Id>,
    at: &'a str,
    by: &'a str,
    kind: &'a str,
    body: Map<String, Value>,
}

#[derive(Serialize)]
struct Proved<'a> {
    #[serde(flatten)]
    entry: &'a Unsigned<'a>,
    id: Id,
    sig: Proof,
}

/// The next entry of a run after `head` (`None` opens it), signed by `signer`: its line for the record, and the
/// record's new head. The line is written canonically, id and proof included.
pub fn next(head: Option<&Head>, draft: Draft<'_>, signer: &dyn Signs) -> Result<(String, Head), NotCanonical> {
    let seq = Head::following(head);
    let entry = Unsigned { spec: "1", is: "entry", run: draft.run, seq, prev: head.map(|head| head.id), at: draft.at, by: draft.by, kind: draft.kind, body: draft.body };
    let signed = canonical(&as_value(&entry)?)?;
    let id = Id::of(&signed);
    let sig = Proof { alg: Alg::Ed25519, key: Unpadded(signer.key()), value: Unpadded(signer.sign(&signed)) };
    let line = canonical(&as_value(&Proved { entry: &entry, id, sig })?)?;
    let line = String::from_utf8(line).map_err(|why| NotCanonical::Write(why.to_string()))?; // cold: canonical JSON is UTF-8
    Ok((line, Head { seq, id }))
}

fn as_value(entry: &impl Serialize) -> Result<Value, NotCanonical> {
    serde_json::to_value(entry).map_err(|why| NotCanonical::Write(why.to_string())) // cold: one entry being written; these types do not fail to serialize
}
