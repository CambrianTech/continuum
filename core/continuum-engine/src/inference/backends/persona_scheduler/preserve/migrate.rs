//! Where each mind of a format-11 manifest goes when every room she acts in gets a stream of its own (slice B,
//! `continuum_base::mind_room::Stream`). In format 11 one open stream per citizen held whichever room her last turn ran
//! in, keyed by her persona id; her private stream was keyed by her mind room and keeps that id. This is the pure half of
//! the one-shot migration: it decides, it moves nothing. The effectful half re-stamps each moved mind's parked blocks
//! (`PersonaBlocks::reown`) and writes them under the new id; it runs offline, once, and never becomes a loader path.
//!
//! **Nothing is inferred** (Codex, 2026-12-21). Who owns an entry comes only from the node's roster, private-only
//! residents included; an open stream's room only from the served-rooms record of its exact generation, never from her
//! last activity or a missing private entry. Anything unknown, ambiguous or colliding is `Unplaced`, named, and stays
//! as it is: it is never tried in another activity.

use std::collections::{HashMap, HashSet};

use continuum_base::mind_room::{mind_room_id, Stream};
use uuid::Uuid;

use super::served_rooms::Served;
use super::PreservedMind;

/// Every citizen this node hosts, by persona id: the one authority on who an entry belongs to.
pub(in crate::inference::backends::persona_scheduler) struct Roster {
    personas: HashSet<Uuid>,
    /// Her mind room's id, back to her: how a private entry is known as hers.
    private: HashMap<Uuid, Uuid>,
}

impl Roster {
    pub(in crate::inference::backends::persona_scheduler) fn of(personas: impl IntoIterator<Item = Uuid>) -> Self {
        let personas: HashSet<Uuid> = personas.into_iter().collect(); // cold: once, at a migration
        let private = personas.iter().map(|&persona| (mind_room_id(persona), persona)).collect();
        Self { personas, private }
    }
}

/// A mind that has a place in format 12: whose she is, and the stream id her blocks belong to there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::inference::backends::persona_scheduler) struct Placed {
    pub owner: Uuid,
    pub to: Uuid,
}

impl Placed {
    /// Her blocks keep their id (a private stream): nothing is re-stamped or renamed.
    pub(in crate::inference::backends::persona_scheduler) fn stays(&self, mind: &PreservedMind) -> bool {
        self.to == mind.persona
    }
}

/// Why an entry has no place: it stays as format 11 wrote it, held, and nothing moves it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub(in crate::inference::backends::persona_scheduler) enum Unplaced {
    #[error("no citizen on this node's roster owns stream {stream}")]
    NotOnRoster { stream: Uuid },
    #[error("no served-rooms entry names stream {stream} at generation {generation}: its room is unknown")]
    NoServedRoom { stream: Uuid, generation: u64 },
    #[error("stream {stream} at generation {generation} is named with {rooms} different rooms")]
    Ambiguous { stream: Uuid, generation: u64, rooms: usize },
    #[error("{entries} entries would move to stream {to}")]
    Collides { to: Uuid, entries: usize },
}

/// Each entry of the manifest, in its order, with its place or why it has none.
pub(in crate::inference::backends::persona_scheduler) fn plan(manifest: &[PreservedMind], served: &[Served], roster: &Roster) -> Vec<Result<Placed, Unplaced>> {
    let decided: Vec<Result<Placed, Unplaced>> = manifest.iter().map(|mind| place(mind, served, roster)).collect(); // cold: once, at a migration
    let mut at: HashMap<Uuid, usize> = HashMap::new();
    for placed in decided.iter().flatten() {
        *at.entry(placed.to).or_default() += 1;
    }
    decided
        .into_iter()
        .map(|decided| match decided {
            Ok(placed) => match at.get(&placed.to).copied() {
                Some(entries) if entries > 1 => Err(Unplaced::Collides { to: placed.to, entries }),
                _ => Ok(placed),
            },
            unplaced => unplaced,
        })
        .collect()
}

fn place(mind: &PreservedMind, served: &[Served], roster: &Roster) -> Result<Placed, Unplaced> {
    let stream = mind.persona;
    if let Some(&owner) = roster.private.get(&stream) {
        return Ok(Placed { owner, to: stream });
    }
    if !roster.personas.contains(&stream) {
        return Err(Unplaced::NotOnRoster { stream });
    }
    let rooms: HashSet<Uuid> = served.iter().filter(|entry| entry.stream == stream && entry.generation == mind.generation).map(|entry| entry.room).collect(); // cold: once per entry, at a migration
    let mut each = rooms.iter();
    match (each.next(), each.next()) {
        (None, _) => Err(Unplaced::NoServedRoom { stream, generation: mind.generation }),
        (Some(&room), None) => Ok(Placed { owner: stream, to: Stream::of(stream, room).id() }),
        (Some(_), Some(_)) => Err(Unplaced::Ambiguous { stream, generation: mind.generation, rooms: rooms.len() }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::inference::backends::persona_scheduler::preserve::Tokens;

    fn mind(stream: Uuid, generation: u64) -> PreservedMind {
        PreservedMind { persona: stream, epoch: 1, basis: String::new(), genes: Vec::new(), generation, record: format!("{stream}.{generation:016x}.cpb"), kv: None,
            tokens: Tokens { name: format!("{stream}.{generation:016x}.tok"), count: 1 }, checkpoints: Vec::new(), answered: None }
    }

    // what this catches: a room guessed for an open stream (from her last activity, another generation's record or the
    // absence of a private entry), an owner guessed for a stream no roster names, a private stream renamed, or two
    // entries published under one stream id so one overwrites the other.
    #[test]
    fn each_entry_goes_only_where_the_roster_and_its_own_generations_record_say() {
        let (aris, benchy, kimi, stranger) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
        let (general, academy) = (Uuid::new_v4(), Uuid::new_v4());
        let roster = Roster::of([aris, benchy, kimi]);
        let manifest = [
            mind(aris, 7),                   // open, served general at 7
            mind(mind_room_id(aris), 7),     // her private stream
            mind(mind_room_id(kimi), 3),     // a private-only resident: no open entry of hers
            mind(benchy, 4),                 // open, but the record names only another generation
            mind(stranger, 1),               // nobody on this node
            mind(kimi, 2),                   // open, two rooms named for one generation
        ];
        let served = [
            Served { stream: aris, generation: 7, room: general },
            Served { stream: benchy, generation: 3, room: academy },
            Served { stream: kimi, generation: 2, room: general },
            Served { stream: kimi, generation: 2, room: academy },
        ];
        let placed = plan(&manifest, &served, &roster);
        assert_eq!(placed[0], Ok(Placed { owner: aris, to: Stream::of(aris, general).id() }), "her open stream goes to the room its generation served");
        assert_eq!(placed[1], Ok(Placed { owner: aris, to: mind_room_id(aris) }), "her private stream keeps its id");
        assert!(placed[1].is_ok_and(|placed| placed.stays(&manifest[1])), "and is not moved");
        assert_eq!(placed[2], Ok(Placed { owner: kimi, to: mind_room_id(kimi) }), "a private-only resident is known by the roster alone");
        assert_eq!(placed[3], Err(Unplaced::NoServedRoom { stream: benchy, generation: 4 }), "another generation's room is never borrowed");
        assert_eq!(placed[4], Err(Unplaced::NotOnRoster { stream: stranger }), "no owner is guessed");
        assert_eq!(placed[5], Err(Unplaced::Ambiguous { stream: kimi, generation: 2, rooms: 2 }), "two rooms for one generation is no room");

        // a held entry and her newer one, both recorded in the same room: one stream id, so neither moves
        let held = [mind(aris, 6), mind(aris, 7)];
        let both = [Served { stream: aris, generation: 6, room: general }, Served { stream: aris, generation: 7, room: general }];
        let to = Stream::of(aris, general).id();
        assert_eq!(plan(&held, &both, &roster), vec![Err(Unplaced::Collides { to, entries: 2 }), Err(Unplaced::Collides { to, entries: 2 })]);
    }
}
