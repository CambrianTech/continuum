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

mod archive;

use super::served_rooms::Served;
use super::PreservedMind;

/// Every citizen this node hosts, by persona id: the one authority on who an entry belongs to.
pub(in crate::inference::backends::persona_scheduler) struct Roster {
    personas: HashSet<Uuid>,
    /// Her mind room's id, back to her: how a private entry is known as hers.
    private: HashMap<Uuid, Uuid>,
    /// Ids the roster names more than once (a persona that is also a mind room, or two citizens' mind rooms that
    /// coincide): no owner is taken from them, whatever the order they were read in (Benchy on 8f6f01c093).
    contested: HashSet<Uuid>,
}

impl Roster {
    pub(in crate::inference::backends::persona_scheduler) fn of(personas: impl IntoIterator<Item = Uuid>) -> Self {
        let personas: HashSet<Uuid> = personas.into_iter().collect(); // cold: once, at a migration
        let mut private = HashMap::new();
        let mut contested: HashSet<Uuid> = HashSet::new();
        for &persona in &personas {
            let room = mind_room_id(persona);
            if private.insert(room, persona).is_some() || personas.contains(&room) {
                contested.insert(room);
            }
        }
        Self { personas, private, contested }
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
    #[error("{entries} entries would hold stream {to} (moved there, or kept there unplaced)")]
    Collides { to: Uuid, entries: usize },
    #[error("stream {stream} is both a citizen's id and a citizen's mind room on the roster")]
    TwoIdentities { stream: Uuid },
    #[error("open stream {stream} at generation {generation} is recorded as serving mind room {room}, where only its owner is a member and never through an open stream")]
    ServedMindRoom { stream: Uuid, generation: u64, room: Uuid },
}

/// Each entry of the manifest, in its order, with its place or why it has none.
pub(in crate::inference::backends::persona_scheduler) fn plan(manifest: &[PreservedMind], served: &[Served], roster: &Roster) -> Vec<Result<Placed, Unplaced>> {
    let decided: Vec<Result<Placed, Unplaced>> = manifest.iter().map(|mind| place(mind, served, roster)).collect(); // cold: once, at a migration
    // every stream id format 12 will hold: where each placed entry goes, and where each unplaced one stays (Codex)
    let mut at: HashMap<Uuid, usize> = HashMap::new();
    for (mind, decided) in manifest.iter().zip(&decided) {
        let held = match decided {
            Ok(placed) => placed.to,
            Err(_) => mind.persona,
        };
        *at.entry(held).or_default() += 1;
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
    if roster.contested.contains(&stream) {
        return Err(Unplaced::TwoIdentities { stream });
    }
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
        // a mind room has one member, its owner, and she is there only on her private stream (PRIVACY-OF-THOUGHT §4
        // 1c; Benchy and Codex on 5863a1c566): an open stream recorded there, hers or another's, is held as it is
        (Some(&room), None) if roster.private.contains_key(&room) || roster.contested.contains(&room) => Err(Unplaced::ServedMindRoom { stream, generation: mind.generation, room }),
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

        // an open stream recorded as serving her own private room contradicts what format 11 was: never merged into it
        let contradicts = [mind(aris, 7), mind(mind_room_id(aris), 7)];
        let private_served = [Served { stream: aris, generation: 7, room: mind_room_id(aris) }];
        assert_eq!(plan(&contradicts, &private_served, &roster)[0], Err(Unplaced::ServedMindRoom { stream: aris, generation: 7, room: mind_room_id(aris) }));
        // nor into another citizen's mind room, where she was never a member; her private stream is untouched by either
        let visited = [Served { stream: aris, generation: 7, room: mind_room_id(benchy) }];
        let refused = plan(&contradicts, &visited, &roster);
        assert_eq!(refused[0], Err(Unplaced::ServedMindRoom { stream: aris, generation: 7, room: mind_room_id(benchy) }));
        assert_eq!(refused[1], Ok(Placed { owner: aris, to: mind_room_id(aris) }));

        // an id the roster names twice (a persona and someone's mind room) is no owner
        let twice = Roster::of([aris, benchy, mind_room_id(benchy)]);
        assert_eq!(plan(&[mind(mind_room_id(benchy), 1)], &[], &twice)[0], Err(Unplaced::TwoIdentities { stream: mind_room_id(benchy) }));

        // a move onto an id an unplaced entry keeps: the move is refused, and the kept entry keeps its own reason, so
        // neither file set is published over the other
        let kept_there = Stream::of(aris, general).id();
        let onto = [mind(aris, 7), mind(kept_there, 1)];
        assert_eq!(plan(&onto, &served, &roster), vec![Err(Unplaced::Collides { to: kept_there, entries: 2 }), Err(Unplaced::NotOnRoster { stream: kept_there })]);
    }
}
