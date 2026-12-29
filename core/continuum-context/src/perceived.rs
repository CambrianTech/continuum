//! One mind's perceived history: every element that answered her, from every activity, in the order she perceived
//! it (THE-WHOLE-MIND.md §7, "One history"; the causality it carries is CONTINUUM-ENGINE.md §6).
//!
//! Arrival is free: anything may [`Perceived::offer`] an element at any time, and each id is taken once. Order is
//! fixed at her step: [`Perceived::seal`] appends her act first (she decided it without what arrived meanwhile), then
//! everything that arrived during the step, causes before effects, then by the moment said, then by id. Links are
//! resolved once, when sealed: a cause not yet perceived stays an open link, and when it arrives its own entry names
//! the entries that were waiting for it. Nothing sealed ever changes, so the history only appends.
//!
//! Each seal returns its [`record::Sealed`], the one durable record of that step. [`Perceived::restore`] rebuilds
//! from those records through the same append the live seal uses, so a recovered history is the live one, byte for
//! byte, and a recorded run replays through this exact code.

pub mod order;
pub mod record;

use std::collections::{HashMap, HashSet};

use crate::cause::{Cause, ElementId, Origin};

/// An activity she is in (a room, a card, a call): which view an element belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Activity(u128);

impl Activity {
    pub const fn from_u128(raw: u128) -> Self {
        Self(raw)
    }

    pub const fn as_u128(self) -> u128 {
        self.0
    }
}

/// Who may read an element's content: everyone who reads its activity, or her alone (her mind room). Its structure
/// (id, links, activity, moment) is readable either way.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum Visibility {
    /// Everyone who reads its activity. A view saved before visibility was kept reads as this, truly:
    /// until then her private thinking ran on a cycle of its own whose view was never saved.
    #[default]
    Shared,
    Private,
}

impl Visibility {
    /// The visibility of what covers both: private when either is.
    pub fn with(self, other: Self) -> Self {
        if self == Self::Private || other == Self::Private { Self::Private } else { Self::Shared }
    }
}

/// One element as it arrives: what it is, what caused it, what it waits on, where and when it was said.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Arrival {
    pub id: ElementId,
    pub cause: Cause,
    /// What a refusal waits on (the submission whose review it needs): the answer, when it lands, renders against it.
    pub waits_on: Option<ElementId>,
    pub activity: Activity,
    /// Milliseconds since the epoch, as its producer said it. Breaks ties only: wall clocks disagree across nodes.
    pub said_ms: u64,
    pub visibility: Visibility,
    pub body: Box<[u8]>,
}

/// Her step counter: one per seal.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Step(u64);

impl Step {
    pub const fn as_u64(self) -> u64 {
        self.0
    }
}

/// An entry's place in her history.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Position(u32);

impl Position {
    pub const fn as_u32(self) -> u32 {
        self.0
    }
}

/// A link as it was when its entry was sealed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Link {
    /// The element it follows, already in her history.
    Held(Position),
    /// An element she had not perceived when this one was sealed.
    Ahead(ElementId),
    Root(Origin),
    Unrecorded,
}

/// One element in her history.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub arrival: Arrival,
    pub step: Step,
    pub cause: Link,
    pub waits_on: Option<Link>,
    /// Earlier entries whose cause or wait was this element, still ahead when they were sealed.
    pub answers: Vec<Position>,
}

/// What an offer did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Offered {
    New,
    /// This id is already in her history or her pending set: a redelivery, which adds nothing.
    Redelivered,
}

/// Who reads a view.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reader {
    /// She does: every content.
    Owner,
    /// Anyone else: private content stays a link.
    Other,
}

/// One entry as a view shows it to one reader: its structure, and its content only when that reader may read it. It
/// never carries the entry itself, so no renderer, log or serialization can reach content the reader may not read
/// (Codex's review of slice 1).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Shown<'h> {
    pub position: Position,
    pub id: ElementId,
    pub step: Step,
    pub cause: Link,
    pub waits_on: Option<Link>,
    pub answers: &'h [Position],
    pub said_ms: u64,
    pub visibility: Visibility,
    pub content: Content<'h>,
}

/// An entry's content as one reader may see it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Content<'h> {
    Readable(&'h [u8]),
    /// Hers alone: the reader sees that it exists and what it links to, never what it says.
    Private,
}

/// A record that does not restore: its bytes end early or name a kind that does not exist.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Corrupt {
    Truncated,
    UnknownTag(u8),
    /// A record's step is not the one after the history's last.
    StepOutOfOrder,
    /// A record names an element already in her history.
    Duplicate,
}

/// One mind's history and what has arrived since her last step.
#[derive(Debug, Default)]
pub struct Perceived {
    entries: Vec<Entry>,
    at: HashMap<ElementId, Position>,
    /// Entries sealed with an `Ahead` link, by the element they wait for.
    waiting: HashMap<ElementId, Vec<Position>>,
    pending: Vec<Arrival>,
    pending_ids: HashSet<ElementId>,
    steps: u64,
}

impl Perceived {
    pub fn new() -> Self {
        Self::default()
    }

    /// Her history rebuilt from its records, in order, through the append the live seal uses.
    pub fn restore<'r>(records: impl IntoIterator<Item = &'r [u8]>) -> Result<Self, Corrupt> {
        let mut history = Self::new();
        for bytes in records {
            let sealed = record::Sealed::decode(bytes)?;
            if sealed.step != Step(history.steps) {
                return Err(Corrupt::StepOutOfOrder);
            }
            // Each id once, as a live offer takes it: never already held, never twice in one record.
            let mut in_record = HashSet::with_capacity(sealed.arrivals.len());
            if sealed.arrivals.iter().any(|arrival| history.at.contains_key(&arrival.id) || !in_record.insert(arrival.id)) {
                return Err(Corrupt::Duplicate);
            }
            history.append(sealed.arrivals);
        }
        Ok(history)
    }

    /// Take an element that answered her; each id once.
    pub fn offer(&mut self, arrival: Arrival) -> Offered {
        if self.at.contains_key(&arrival.id) || !self.pending_ids.insert(arrival.id) {
            return Offered::Redelivered;
        }
        self.pending.push(arrival);
        Offered::New
    }

    /// End her step: her act (if she acted, and it is not already held) first, then what arrived meanwhile in its
    /// one order. Returns the step's durable record.
    pub fn seal(&mut self, act: Option<Arrival>) -> record::Sealed {
        let mut batch = std::mem::take(&mut self.pending);
        self.pending_ids.clear();
        let act = act.filter(|act| !self.at.contains_key(&act.id));
        if let Some(act) = &act {
            batch.retain(|arrival| arrival.id != act.id);
        }
        let ordered: Vec<Arrival> = act.into_iter().chain(order::causes_first(batch)).collect();
        let sealed = record::Sealed { step: Step(self.steps), arrivals: ordered.clone() };
        self.append(ordered);
        sealed
    }

    /// The one append, live and on restore: every link resolved against what is held at this point.
    fn append(&mut self, ordered: Vec<Arrival>) {
        let step = Step(self.steps);
        self.steps += 1;
        for arrival in ordered {
            let position = Position(self.entries.len() as u32);
            let cause = match arrival.cause {
                Cause::Of(id) => self.link(id, position),
                Cause::Root(origin) => Link::Root(origin),
                Cause::Unrecorded => Link::Unrecorded,
            };
            let waits_on = arrival.waits_on.map(|id| self.link(id, position));
            let answers: Vec<Position> = self.waiting.remove(&arrival.id).unwrap_or_default(); // unwrap_or_default: nothing waiting on it is an empty list of answers
            self.at.insert(arrival.id, position);
            self.entries.push(Entry { arrival, step, cause, waits_on, answers });
        }
    }

    fn link(&mut self, id: ElementId, from: Position) -> Link {
        match self.at.get(&id) {
            Some(held) => Link::Held(*held),
            None => {
                let waiting = self.waiting.entry(id).or_default();
                if !waiting.contains(&from) {
                    waiting.push(from);
                }
                Link::Ahead(id)
            }
        }
    }

    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    pub fn position_of(&self, id: ElementId) -> Option<Position> {
        self.at.get(&id).copied()
    }

    /// One activity's view: its entries in her history's order, each with the content this reader may read.
    pub fn view(&self, activity: Activity, reader: Reader) -> impl Iterator<Item = Shown<'_>> {
        self.entries.iter().enumerate().filter(move |(_, entry)| entry.arrival.activity == activity).map(
            move |(index, entry)| Shown {
                position: Position(index as u32),
                id: entry.arrival.id,
                step: entry.step,
                cause: entry.cause,
                waits_on: entry.waits_on,
                answers: &entry.answers,
                said_ms: entry.arrival.said_ms,
                visibility: entry.arrival.visibility,
                content: match (entry.arrival.visibility, reader) {
                    (Visibility::Private, Reader::Other) => Content::Private,
                    (Visibility::Private, Reader::Owner) | (Visibility::Shared, _) => {
                        Content::Readable(&entry.arrival.body)
                    }
                },
            },
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn arrival(id: u128, cause: Cause, said_ms: u64) -> Arrival {
        Arrival {
            id: ElementId::from_u128(id),
            cause,
            waits_on: None,
            activity: Activity::from_u128(1),
            said_ms,
            visibility: Visibility::Shared,
            body: Box::from(&b"x"[..]),
        }
    }

    // what this catches: a verdict that landed while she was deciding sealed before her act, which would show her
    // as having read it and ignored it.
    #[test]
    fn her_act_comes_before_what_arrived_while_she_decided() {
        let mut history = Perceived::new();
        history.offer(arrival(10, Cause::Root(Origin::External), 5));
        history.seal(Some(arrival(11, Cause::Root(Origin::ActivityStart), 9)));
        assert!(history.entries().iter().map(|entry| entry.arrival.id.as_u128()).eq([11, 10]));
    }

    // what this catches: a cause perceived after its effect rewriting the effect's sealed entry (her context would
    // change behind the head) instead of naming the effect on its own entry.
    #[test]
    fn a_late_cause_names_what_waited_for_it_without_touching_it() {
        let mut history = Perceived::new();
        history.offer(arrival(2, Cause::Of(ElementId::from_u128(1)), 1));
        history.seal(None);
        history.offer(arrival(1, Cause::Root(Origin::External), 0));
        history.seal(None);
        assert_eq!(history.entries()[0].cause, Link::Ahead(ElementId::from_u128(1)));
        assert_eq!(history.entries()[1].answers, [Position(0)]);
    }

    // what this catches: a redelivery after a reconnect or a crash entering her history twice.
    #[test]
    fn an_id_is_taken_once() {
        let mut history = Perceived::new();
        assert_eq!(history.offer(arrival(1, Cause::Root(Origin::External), 0)), Offered::New);
        assert_eq!(history.offer(arrival(1, Cause::Root(Origin::External), 0)), Offered::Redelivered);
        history.seal(None);
        assert_eq!(history.offer(arrival(1, Cause::Root(Origin::External), 0)), Offered::Redelivered);
        assert_eq!(history.entries().len(), 1);
    }

    // what this catches: a record restoring an id the live offer would have refused, twice in one step or again in a
    // later one; restore and offer must agree on "each id once" (Codex's review of slice 1).
    #[test]
    fn restore_refuses_a_duplicate_within_a_record_and_across_records() {
        let twice = record::Sealed {
            step: Step(0),
            arrivals: vec![arrival(1, Cause::Root(Origin::External), 0), arrival(1, Cause::Root(Origin::External), 0)],
        };
        assert_eq!(Perceived::restore([twice.encode().as_slice()]).map(|_| ()), Err(Corrupt::Duplicate));

        let first = record::Sealed { step: Step(0), arrivals: vec![arrival(1, Cause::Root(Origin::External), 0)] };
        let again = record::Sealed { step: Step(1), arrivals: vec![arrival(1, Cause::Root(Origin::External), 0)] };
        let records = [first.encode(), again.encode()];
        assert_eq!(Perceived::restore(records.iter().map(Vec::as_slice)).map(|_| ()), Err(Corrupt::Duplicate));
    }

    // what this catches: a private element's content reaching another reader through anything a view hands out,
    // including its Debug form (a log line), not only its content field (Codex's review of slice 1).
    #[test]
    fn another_reader_never_receives_private_content() {
        let mut history = Perceived::new();
        let mut private = arrival(1, Cause::Root(Origin::External), 0);
        private.visibility = Visibility::Private;
        private.body = Box::from(&b"her private thought"[..]);
        history.offer(private);
        history.seal(None);
        let other: Vec<Shown<'_>> = history.view(Activity::from_u128(1), Reader::Other).collect();
        assert_eq!(other.len(), 1, "she is seen to have it");
        assert_eq!(other[0].content, Content::Private);
        assert!(!format!("{:?}", other[0]).contains("private thought"));
        let hers = history.view(Activity::from_u128(1), Reader::Owner).next().expect("test: her own view holds it"); // expect: the test's own precondition
        assert_eq!(hers.content, Content::Readable(b"her private thought"));
    }
}
