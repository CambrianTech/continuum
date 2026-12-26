//! A checkpointed entry this build cannot read stands aside, and the rest of her memory restores. One act saved with a
//! verdict another build added kept all twelve of a resident's entries from restoring, on every retry (the 5090,
//! 2026-12-26). It stands aside whole: its own bytes, which list it was in, its number, the build that wrote it and what it
//! keeps reachable, written back by every later save until a build that reads it puts it in its place again. It is never
//! shown as something else and never acted on.
//!
//! Her identity and her dependencies are read, not guessed: each list names the fields that carry them
//! ([`List::envelope`]), and an entry whose own do not read refuses the restore as before, her checkpoint untouched.

use std::collections::BTreeMap;
use std::io;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;

use super::action_log::ActionRecord;
use super::{ThoughtRecord, VolatileSnapshot, WmEntry};
use crate::cognition::open_views::OpenView;

/// An entry this build could not read, as it was written.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Unread {
    /// The list it stands aside from ([`List::name`]). Text, so a list another build has does not refuse this one.
    list: String,
    /// Its number in that list's own sequence.
    id: u64,
    /// The saved results it keeps reachable, as her receipts are keyed.
    keeps: Vec<String>,
    /// The build whose save it was read from.
    build: String,
    written: Written,
}

/// An entry's own bytes, in the codec of the part it came from: her sealed part is MessagePack, so a row of it is never
/// written outside the seal.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
enum Written {
    Json(String),
    MessagePack(Vec<u8>),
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

/// The parts of her checkpoint that hold others, and where what stands aside is written.
const MEMORY: &str = "wm";
const MIND: &str = "mind";
const UNREAD: &str = "unread";

/// What a part says of itself beside its lists.
#[derive(Deserialize)]
struct Header {
    /// `None` in her private part: it is sealed in a checkpoint that says it.
    build_sha: Option<String>,
    /// What stood aside at an earlier load; `None` when nothing has.
    unread: Option<Vec<Unread>>,
}

/// `whole` with every entry this build cannot read moved to its `unread`; `None` when each one reads, so whatever refused
/// it is no entry's.
fn set_aside<F: Format>(whole: &F, part: Part, build: &str) -> io::Result<Option<F>> {
    let mut fields = whole.fields()?;
    let Header { build_sha, unread } = whole.read()?;
    let build = match &build_sha {
        Some(own) => own.as_str(),
        None => build,
    };
    let mut aside: Vec<Unread> = Vec::new();
    for list in List::ALL {
        let Some(field) = fields.get(list.name()) else { continue };
        let positions = usize::from(list.is_positioned()) + usize::from(part == Part::Private);
        let mut kept = Vec::new();
        let before = aside.len();
        for element in field.items()? {
            let entry = within(&element, positions)?;
            if list.reads(&entry) {
                kept.push(element);
            } else {
                let (id, keeps) = list.envelope(&entry)?;
                aside.push(Unread { list: list.name().to_owned(), id, keeps, build: build.to_owned(), written: entry.written()? });
            }
        }
        if aside.len() > before {
            fields.insert(list.name().to_owned(), F::of_items(kept)?);
        }
    }
    let mind = match fields.get(MIND) {
        Some(mind) if part == Part::Private && mind.read::<Option<serde::de::IgnoredAny>>()?.is_some() => set_aside(mind, Part::Memory, build)?,
        _ => None,
    };
    if aside.is_empty() && mind.is_none() {
        return Ok(None);
    }
    if let Some(mind) = mind {
        fields.insert(MIND.to_owned(), mind);
    }
    if !aside.is_empty() {
        let unread: Vec<Unread> = unread.into_iter().flatten().chain(aside).collect();
        fields.insert(UNREAD.to_owned(), F::of(&unread)?);
    }
    F::of_fields(fields).map(Some)
}

/// Her checkpoint's shared part from its file's bytes: `whole` strictly, and with what it cannot read set aside.
pub(crate) fn read_checkpoint<T: DeserializeOwned>(bytes: &[u8]) -> io::Result<T> {
    let refused = match serde_json::from_slice(bytes) { // disk boundary: her checkpoint
        Ok(whole) => return Ok(whole),
        Err(refused) => invalid(refused),
    };
    let whole: Box<RawValue> = serde_json::from_slice(bytes).map_err(invalid)?; // disk boundary: the same bytes, held as written
    let mut fields = whole.fields()?;
    let Some(memory) = fields.get(MEMORY) else { return Err(refused) };
    let Some(memory) = set_aside(memory, Part::Memory, "")? else { return Err(refused) };
    fields.insert(MEMORY.to_owned(), memory);
    Format::of_fields(fields).and_then(|whole: Box<RawValue>| whole.read())
}

/// Her private part from its opened bytes, sealed in a checkpoint `build` wrote.
pub(super) fn read_private<T: DeserializeOwned>(bytes: &[u8], build: &str) -> io::Result<T> {
    let refused = match rmp_serde::from_slice(bytes) {
        Ok(part) => return Ok(part),
        Err(refused) => invalid(refused),
    };
    let whole = rmpv::decode::read_value(&mut &*bytes).map_err(invalid)?;
    match set_aside(&whole, Part::Private, build)? {
        Some(whole) => whole.read(),
        None => Err(refused),
    }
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
        [List::Entries, List::ActionStatements, List::Thoughts].iter().any(|list| list.name() == self.list).then_some(self.id)
    }

    /// It is an act.
    pub(super) fn is_act(&self) -> bool {
        self.list == List::Actions.name()
    }

    /// The entry, when this build reads it.
    fn entry<T: DeserializeOwned>(&self) -> Option<T> {
        match &self.written {
            Written::Json(text) => serde_json::from_str(text).ok(), // disk boundary: an entry of her checkpoint, as it was written
            Written::MessagePack(bytes) => rmp_serde::from_slice(bytes).ok(),
        }
    }

    /// Back in `list` when this build reads it and the list does not hold it already.
    fn rejoins<T: DeserializeOwned>(&self, list: &mut Vec<T>, id: impl Fn(&T) -> u64) -> bool {
        match self.entry::<T>() {
            Some(entry) if !list.iter().any(|held| id(held) == id(&entry)) => {
                list.push(entry);
                true
            }
            _ => false,
        }
    }
}

impl VolatileSnapshot {
    /// Put back every entry that stood aside and that this build reads, each in its place by its number; the others stay
    /// aside. The lists are then in order of what each entry is numbered, never of a position a missing one has shifted.
    pub(crate) fn rejoin(&mut self) {
        if self.unread.is_empty() {
            return;
        }
        self.one_ring();
        for unread in std::mem::take(&mut self.unread) {
            let back = match List::ALL.into_iter().find(|list| list.name() == unread.list) {
                Some(List::Entries | List::ActionStatements) => unread.rejoins(&mut self.entries, |entry| entry.occurrence),
                Some(List::Actions) => unread.rejoins(&mut self.actions, |act| act.seq),
                Some(List::Thoughts) => unread.rejoins(&mut self.thoughts, |thought| thought.occurrence),
                Some(List::OpenViews) => unread.rejoins(&mut self.open_views, |view| view.touched_seq),
                None => false,
            };
            if !back {
                self.unread.push(unread);
            }
        }
        self.entries.sort_by_key(|entry| entry.occurrence);
        self.actions.sort_by_key(|act| act.seq);
        self.thoughts.sort_by_key(|thought| thought.occurrence);
        self.open_views.sort_by_key(|view| view.touched_seq);
    }

    /// Her authored entries back among the others, where each stood.
    pub(super) fn one_ring(&mut self) {
        for (index, entry) in std::mem::take(&mut self.action_statements) {
            if matches!(entry.kind, super::WmKind::ActionStatement { .. }) {
                self.entries.insert(index.min(self.entries.len()), entry);
            }
        }
    }
}
