//! A checkpointed entry this build cannot read stands aside, and the rest of her memory restores. One act saved with a
//! verdict another build added kept all twelve of a resident's entries from restoring, on every retry (the 5090,
//! 2026-12-26). It stands aside in memory only: every save writes its own bytes back INTO ITS LIST, where it was. So the
//! build that knows it reads it with no help, and one that neither knows it nor stands entries aside refuses the restore
//! with her file untouched, never calling the rest complete (Codex on #6610). It is never shown as something else and
//! never acted on.
//!
//! Her identity and her dependencies are read, not guessed: each list names the fields that carry them
//! ([`List::envelope`]), and an entry whose own do not read refuses the restore as before.

use std::collections::BTreeMap;
use std::io;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;

use super::action_log::ActionRecord;
use super::{PrivatePart, ThoughtRecord, VolatileSnapshot, WmEntry};
use crate::cognition::open_views::OpenView;

/// An entry this build could not read, as it was written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unread {
    /// The list it stands aside from.
    list: List,
    /// Its number in that list's own sequence.
    id: u64,
    /// How many of its list with its number came before it: every file one receipt opened has that receipt's.
    tie: usize,
    /// The saved results it keeps reachable, as her receipts are keyed.
    keeps: Vec<String>,
    /// The build whose save it was first missed in.
    build: String,
    written: Written,
}

/// An entry's own bytes, in the codec of the part it came from: her sealed part is MessagePack, so a row of it is never
/// written outside the seal.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Written {
    Json(String),
    MessagePack(Vec<u8>),
}

/// Where a row that stands aside was first missed, written beside the lists of its part. The row itself is in its list.
#[derive(Serialize, Deserialize)]
struct FirstMissed {
    list: String,
    id: u64,
    tie: usize,
    build: String,
}

/// A list of her checkpoint whose entries stand alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum List {
    Entries,
    ActionStatements,
    Actions,
    Thoughts,
    OpenViews,
}

/// What an entry of the working ring is known by.
#[derive(Deserialize)]
struct EntryEnvelope {
    occurrence: u64,
}

/// What an act is known by, and the saved results it names.
#[derive(Deserialize)]
struct ActEnvelope {
    seq: u64,
    handle: Option<String>,
    body: Option<String>,
}

#[derive(Deserialize)]
struct ThoughtEnvelope {
    occurrence: u64,
    handle: Option<String>,
}

#[derive(Deserialize)]
struct ViewEnvelope {
    touched_seq: u64,
    handle: Option<String>,
}

impl List {
    const ALL: [Self; 5] = [Self::Entries, Self::ActionStatements, Self::Actions, Self::Thoughts, Self::OpenViews];

    /// Its field in the checkpoint.
    fn name(self) -> &'static str {
        match self {
            Self::Entries => "entries",
            Self::ActionStatements => "action_statements",
            Self::Actions => "actions",
            Self::Thoughts => "thoughts",
            Self::OpenViews => "open_views",
        }
    }

    fn reads<F: Format>(self, entry: &F) -> bool {
        match self {
            Self::Entries | Self::ActionStatements => entry.read::<WmEntry>().is_ok(),
            Self::Actions => entry.read::<ActionRecord>().is_ok(),
            Self::Thoughts => entry.read::<ThoughtRecord>().is_ok(),
            Self::OpenViews => entry.read::<OpenView>().is_ok(),
        }
    }

    /// Its number and what it keeps reachable, from the fields that carry them and no others.
    fn envelope<F: Format>(self, entry: &F) -> io::Result<(u64, Vec<String>)> {
        Ok(match self {
            Self::Entries | Self::ActionStatements => (entry.read::<EntryEnvelope>()?.occurrence, Vec::new()),
            Self::Actions => {
                let ActEnvelope { seq, handle, body } = entry.read()?;
                (seq, std::iter::once(super::receipt_key(seq, handle.as_deref())).chain(body).collect())
            }
            Self::Thoughts => {
                let ThoughtEnvelope { occurrence, handle } = entry.read()?;
                (occurrence, handle.into_iter().collect())
            }
            Self::OpenViews => {
                let ViewEnvelope { touched_seq, handle } = entry.read()?;
                (touched_seq, handle.into_iter().collect())
            }
        })
    }

    /// Its element's position is written before the entry.
    fn is_positioned(self) -> bool {
        self == Self::ActionStatements
    }
}

/// One codec her checkpoint is written in: a value of it, held whole.
trait Format: Clone {
    fn read<T: DeserializeOwned>(&self) -> io::Result<T>;
    fn of<T: Serialize>(value: &T) -> io::Result<Self>;
    fn fields(&self) -> io::Result<BTreeMap<String, Self>>;
    fn of_fields(fields: BTreeMap<String, Self>) -> io::Result<Self>;
    fn items(&self) -> io::Result<Vec<Self>>;
    fn of_items(items: Vec<Self>) -> io::Result<Self>;
    fn written(&self) -> io::Result<Written>;
    /// An entry as [`Self::written`] kept it; the other codec's is refused, so a private row never leaves the seal.
    fn of_written(written: &Written) -> io::Result<Self>;
}

fn invalid(error: impl Into<Box<dyn std::error::Error + Send + Sync>>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, error)
}

impl Format for Box<RawValue> {
    fn read<T: DeserializeOwned>(&self) -> io::Result<T> {
        serde_json::from_str(self.get()).map_err(invalid) // disk boundary: an entry of her checkpoint's JSON
    }
    fn of<T: Serialize>(value: &T) -> io::Result<Self> {
        serde_json::value::to_raw_value(value).map_err(invalid) // disk boundary: the same
    }
    fn fields(&self) -> io::Result<BTreeMap<String, Self>> {
        self.read()
    }
    fn of_fields(fields: BTreeMap<String, Self>) -> io::Result<Self> {
        Self::of(&fields)
    }
    fn items(&self) -> io::Result<Vec<Self>> {
        self.read()
    }
    fn of_items(items: Vec<Self>) -> io::Result<Self> {
        Self::of(&items)
    }
    fn written(&self) -> io::Result<Written> {
        Ok(Written::Json(self.get().to_owned()))
    }
    fn of_written(written: &Written) -> io::Result<Self> {
        match written {
            Written::Json(text) => serde_json::from_str(text).map_err(invalid), // disk boundary: an entry back in her checkpoint, as it was written
            Written::MessagePack(_) => Err(invalid("a private entry was offered to her shared checkpoint")),
        }
    }
}

fn packed(value: &rmpv::Value) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    rmpv::encode::write_value(&mut bytes, value).map_err(invalid)?;
    Ok(bytes)
}

impl Format for rmpv::Value {
    fn read<T: DeserializeOwned>(&self) -> io::Result<T> {
        rmp_serde::from_slice(&packed(self)?).map_err(invalid)
    }
    fn of<T: Serialize>(value: &T) -> io::Result<Self> {
        rmpv::decode::read_value(&mut rmp_serde::to_vec_named(value).map_err(invalid)?.as_slice()).map_err(invalid)
    }
    fn fields(&self) -> io::Result<BTreeMap<String, Self>> {
        let fields = self.as_map().ok_or_else(|| invalid("a part of her checkpoint is not a record"))?;
        fields.iter().map(|(name, value)| Ok((name.as_str().ok_or_else(|| invalid("a field of her checkpoint has no name"))?.to_owned(), value.clone()))).collect()
    }
    fn of_fields(fields: BTreeMap<String, Self>) -> io::Result<Self> {
        Ok(Self::Map(fields.into_iter().map(|(name, value)| (name.into(), value)).collect()))
    }
    fn items(&self) -> io::Result<Vec<Self>> {
        Ok(self.as_array().ok_or_else(|| invalid("a list of her checkpoint is not one"))?.clone())
    }
    fn of_items(items: Vec<Self>) -> io::Result<Self> {
        Ok(Self::Array(items))
    }
    fn written(&self) -> io::Result<Written> {
        packed(self).map(Written::MessagePack)
    }
    fn of_written(written: &Written) -> io::Result<Self> {
        match written {
            Written::MessagePack(bytes) => rmpv::decode::read_value(&mut bytes.as_slice()).map_err(invalid),
            Written::Json(_) => Err(invalid("a shared entry was offered to her sealed part")),
        }
    }
}

/// How a part of her checkpoint holds its lists.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Part {
    /// A snapshot of one memory: the entries themselves.
    Memory,
    /// Her private part: each entry behind the position it was taken from, and her mind cycle's memory beside them.
    Private,
}

/// The entry inside an element that writes `positions` before it.
fn within<F: Format>(element: &F, positions: usize) -> io::Result<F> {
    let mut entry = element.clone();
    for _position in 0..positions {
        entry = entry.items()?.pop().ok_or_else(|| invalid("an entry of her checkpoint is empty"))?;
    }
    Ok(entry)
}

/// The parts of her checkpoint that hold others, and where first misses are written.
const MEMORY: &str = "wm";
const MIND: &str = "mind";
const FIRST_MISSED: &str = "first_missed";

/// What a part says of itself beside its lists.
#[derive(Deserialize)]
struct Header {
    /// `None` in her private part: it is sealed in a checkpoint that says it.
    build_sha: Option<String>,
    /// `None` when nothing stood aside at its save.
    first_missed: Option<Vec<FirstMissed>>,
}

impl Part {
    /// How many positions an element of `list` writes before its entry.
    fn positions(self, list: List) -> usize {
        usize::from(list.is_positioned()) + usize::from(self == Self::Private)
    }
}

/// `whole` without the entries this build cannot read, and those entries.
fn set_aside<F: Format>(whole: &F, part: Part, build: &str) -> io::Result<(F, Vec<Unread>)> {
    let mut fields = whole.fields()?;
    let Header { build_sha, first_missed } = whole.read()?;
    let build = match &build_sha {
        Some(own) => own.as_str(),
        None => build,
    };
    let mut aside: Vec<Unread> = Vec::new();
    for list in List::ALL {
        let Some(field) = fields.get(list.name()) else { continue };
        let (mut kept, mut numbers) = (Vec::new(), Vec::new());
        for element in field.items()? {
            let entry = within(&element, part.positions(list))?;
            let (id, keeps) = list.envelope(&entry)?;
            let tie = numbers.iter().filter(|number| **number == id).count();
            numbers.push(id);
            if list.reads(&entry) {
                kept.push(element);
                continue;
            }
            let missed = first_missed.iter().flatten().find(|missed| (missed.list.as_str(), missed.id, missed.tie) == (list.name(), id, tie));
            let build = missed.map_or(build, |missed| missed.build.as_str()).to_owned();
            aside.push(Unread { list, id, tie, keeps, build, written: entry.written()? });
        }
        fields.insert(list.name().to_owned(), F::of_items(kept)?);
    }
    Ok((F::of_fields(fields)?, aside))
}

/// `whole` with each of `unread` in its list again, by its number.
fn put_back<F: Format>(whole: &F, part: Part, unread: &[Unread]) -> io::Result<F> {
    let mut fields = whole.fields()?;
    for list in List::ALL {
        let rows = unread.iter().filter(|row| row.list == list);
        let mut elements = match fields.get(list.name()) {
            Some(field) => field.items()?,
            None => Vec::new(),
        };
        let mut numbers = elements.iter().map(|element| Ok(list.envelope(&within(element, part.positions(list))?)?.0)).collect::<io::Result<Vec<u64>>>()?;
        for row in rows {
            let first = numbers.partition_point(|number| *number < row.id);
            let alike = numbers.iter().skip(first).take_while(|number| **number == row.id).count();
            let at = first + row.tie.min(alike);
            let mut element = F::of_written(&row.written)?;
            for _position in 0..part.positions(list) {
                element = F::of_items(vec![F::of(&at)?, element])?;
            }
            elements.insert(at, element);
            numbers.insert(at, row.id);
        }
        if !elements.is_empty() {
            fields.insert(list.name().to_owned(), F::of_items(elements)?);
        }
    }
    let missed: Vec<FirstMissed> = unread.iter().map(|row| FirstMissed { list: row.list.name().to_owned(), id: row.id, tie: row.tie, build: row.build.clone() }).collect();
    fields.insert(FIRST_MISSED.to_owned(), F::of(&missed)?);
    F::of_fields(fields)
}

/// Her checkpoint's shared part from its file's bytes, and the entries of it this build cannot read. When none is the cause
/// of a refusal, the refusal stands.
pub(crate) fn read_checkpoint<T: DeserializeOwned>(bytes: &[u8]) -> io::Result<(T, Vec<Unread>)> {
    let refused = match serde_json::from_slice(bytes) { // disk boundary: her checkpoint
        Ok(whole) => return Ok((whole, Vec::new())),
        Err(refused) => invalid(refused),
    };
    let whole: Box<RawValue> = serde_json::from_slice(bytes).map_err(invalid)?; // disk boundary: the same bytes, held as written
    let mut fields = whole.fields()?;
    let Some(memory) = fields.get(MEMORY) else { return Err(refused) };
    let (memory, unread) = set_aside(memory, Part::Memory, "")?;
    if unread.is_empty() {
        return Err(refused);
    }
    fields.insert(MEMORY.to_owned(), memory);
    let whole: Box<RawValue> = Format::of_fields(fields)?;
    Ok((whole.read()?, unread))
}

/// `checkpoint`'s bytes with each of `unread` in its list again.
pub(crate) fn write_checkpoint<T: Serialize>(checkpoint: &T, unread: &[Unread]) -> io::Result<Vec<u8>> {
    if unread.is_empty() {
        return serde_json::to_vec(checkpoint).map_err(invalid); // file on disk: her checkpoint, read back at her next spawn
    }
    let whole: Box<RawValue> = Format::of(checkpoint)?;
    let mut fields = whole.fields()?;
    let memory = fields.get(MEMORY).ok_or_else(|| invalid("a checkpoint with no memory"))?;
    let memory = put_back(memory, Part::Memory, unread)?;
    fields.insert(MEMORY.to_owned(), memory);
    let whole: Box<RawValue> = Format::of_fields(fields)?;
    Ok(whole.get().as_bytes().to_vec())
}

/// Her private part from its opened bytes, sealed in a checkpoint `build` wrote.
pub(super) fn read_private(bytes: &[u8], build: &str) -> io::Result<PrivatePart> {
    let refused = match rmp_serde::from_slice(bytes) {
        Ok(part) => return Ok(part),
        Err(refused) => invalid(refused),
    };
    let whole = rmpv::decode::read_value(&mut &*bytes).map_err(invalid)?;
    let (whole, unread) = set_aside(&whole, Part::Private, build)?;
    let mut fields = whole.fields()?;
    let mind = match fields.get(MIND) {
        Some(mind) if !mind.is_nil() => {
            let (mind, unread) = set_aside(mind, Part::Memory, build)?;
            fields.insert(MIND.to_owned(), mind);
            unread
        }
        _ => Vec::new(),
    };
    if unread.is_empty() && mind.is_empty() {
        return Err(refused);
    }
    let mut part: PrivatePart = rmpv::Value::of_fields(fields)?.read()?;
    part.stand_aside(Aside { own: unread, mind });
    Ok(part)
}

/// `part`'s bytes to seal, with each entry that stands aside from it, or from the memory in it, in its list again.
pub(super) fn write_private(part: &PrivatePart) -> io::Result<Vec<u8>> {
    let (unread, mind) = part.aside();
    if unread.is_empty() && mind.is_empty() {
        return rmp_serde::to_vec_named(part).map_err(invalid);
    }
    let whole = put_back(&rmpv::Value::of(part)?, Part::Private, unread)?;
    let mut fields = whole.fields()?;
    if let Some(memory) = fields.get(MIND).filter(|_| !mind.is_empty()) {
        let memory = put_back(memory, Part::Memory, mind)?;
        fields.insert(MIND.to_owned(), memory);
    }
    packed(&rmpv::Value::of_fields(fields)?)
}

/// What stands aside from her private part: of its own lists, and of her mind cycle's memory in it.
pub(super) struct Aside {
    pub(super) own: Vec<Unread>,
    pub(super) mind: Vec<Unread>,
}

impl Unread {
    /// Written in her sealed part's codec, so it goes back there and nowhere else.
    pub(super) fn is_private(&self) -> bool {
        matches!(self.written, Written::MessagePack(_))
    }

    /// The saved results it keeps reachable, as her receipts are keyed.
    pub(super) fn keeps(&self) -> impl Iterator<Item = &String> {
        self.keeps.iter()
    }

    /// Its number, when it is one of the sequence her thoughts and her entries share.
    pub(super) fn occurrence(&self) -> Option<u64> {
        matches!(self.list, List::Entries | List::ActionStatements | List::Thoughts).then_some(self.id)
    }

    /// It is an act.
    pub(super) fn is_act(&self) -> bool {
        self.list == List::Actions
    }
}

impl VolatileSnapshot {
    /// Her authored entries back among the others, all in the order they were made. Their numbers say it: a row put back
    /// beside them moves every position written before it.
    pub(super) fn one_ring(&mut self) {
        for (index, entry) in std::mem::take(&mut self.action_statements) {
            if matches!(entry.kind, super::WmKind::ActionStatement { .. }) {
                self.entries.insert(index.min(self.entries.len()), entry);
            }
        }
        if self.entries.iter().all(|entry| entry.occurrence > 0) {
            self.entries.sort_by_key(|entry| entry.occurrence);
        }
    }
}
