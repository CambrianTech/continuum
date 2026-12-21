//! The room each stream's blocks last served, bound to the stop that preserved them (THE-WHOLE-MIND §7, order of
//! work step 2, slice A). Today every open room of hers continues one stream, so her preserved blocks hold whichever
//! room her last turn ran in and nothing on disk says which. When each activity gets a stream of its own, her blocks
//! go to that room's stream only if this record names it for the exact generation the manifest holds; with no such
//! entry they stay where they are and that activity starts once from nothing.
//!
//! **Bound by generation, saved before the manifest** (`Preserved::keep_rooms`, then `publish`, at the one stop). An entry is (stream, generation, room). A stop saves this
//! record first and publishes the manifest after: a crash between the two leaves entries for a generation no manifest
//! names, which match nothing, and the entries of the generation that still stands are carried in the same save, so
//! the old pairing resolves as before (Codex, 2026-12-19).

use std::collections::HashMap;

use continuum_saved_state::{Loaded, OwnedFile, Positional, Retention, SaveError, SavedState, Singleton, Store};
use uuid::Uuid;

use super::PreservedMind;

/// One stream's blocks, as one stop preserved them, and the room whose turn last changed them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(in crate::inference::backends::persona_scheduler) struct Served {
    pub stream: Uuid,
    pub generation: u64,
    pub room: Uuid,
}

impl Served {
    fn names(&self, mind: &PreservedMind) -> bool {
        self.stream == mind.persona && self.generation == mind.generation
    }
}

/// The kind: valid under any model (the manifest it is read beside carries the model).
pub(in crate::inference::backends::persona_scheduler) struct ServedRoomsKind;

impl SavedState for ServedRoomsKind {
    const KIND: &'static str = "served-rooms";
    const FORMAT: u32 = 1;
    const RETENTION: Retention = Retention::PerKey { bound: "one per node: an entry per preserved stream of the generations a manifest still names" };
    type Key = Singleton;
    type Contract = ();
    type Value = Positional<Vec<Served>>;
    type Medium = OwnedFile;
}

/// The rooms this core's streams last served: told at each turn that changes a stream's blocks, saved with each stop.
pub(in crate::inference::backends::persona_scheduler) struct ServedRooms {
    store: Store<ServedRoomsKind>,
    /// By stream: the room of the last turn that changed its blocks in this process, or the one its resumed blocks
    /// were preserved with.
    now: HashMap<Uuid, Uuid>,
    /// What the last save holds.
    saved: Vec<Served>,
}

impl ServedRooms {
    pub(super) fn at(dir: std::path::PathBuf) -> Self {
        Self { store: Store::at(dir), now: HashMap::new(), saved: Vec::new() }
    }

    /// At start, beside the manifest just loaded: each resumed stream is in the room its exact generation was saved
    /// with. A record that does not read back names nothing: no stream is taken to be in a room it cannot prove.
    pub(in crate::inference::backends::persona_scheduler) fn resume(&mut self, manifest: &[PreservedMind]) {
        self.saved = match self.store.load(&Singleton, &()) {
            Loaded::Matched(saved) => saved.0.clone(), // cold: once, at start
            _ => Vec::new(),
        };
        self.now = manifest.iter().filter_map(|mind| self.saved.iter().find(|served| served.names(mind)).map(|served| (mind.persona, served.room))).collect(); // cold: once, at start
    }

    /// A turn in `room` changed `stream`'s blocks (a cut, a rewind or the first token of its prefill).
    pub(in crate::inference::backends::persona_scheduler) fn served(&mut self, stream: Uuid, room: Uuid) {
        self.now.insert(stream, room);
    }

    /// The room `stream`'s blocks last served, when known.
    pub(in crate::inference::backends::persona_scheduler) fn room(&self, stream: Uuid) -> Option<Uuid> {
        self.now.get(&stream).copied()
    }

    /// This stop's record, saved before its manifest is published: an entry for each mind of `manifest` this stop
    /// wrote (one `standing` does not already hold) whose room is known, and every saved entry a mind of `standing`
    /// (the last complete generation and what this core holds unread) still names, so whichever manifest stands
    /// after this stop finds its own. A mind whose write failed keeps her standing entry and the room saved with it,
    /// never the room of the turn whose blocks were not written.
    pub(in crate::inference::backends::persona_scheduler) fn keep(&mut self, manifest: &[PreservedMind], standing: &[&PreservedMind]) -> Result<(), SaveError> {
        let written = manifest.iter().filter(|mind| !standing.contains(&mind));
        let new = written.filter_map(|mind| self.room(mind.persona).map(|room| Served { stream: mind.persona, generation: mind.generation, room }));
        let carried = self.saved.iter().filter(|served| standing.iter().any(|mind| served.names(mind))).copied();
        let next: Vec<Served> = new.chain(carried).collect(); // cold: once per stop
        let next = Positional(next);
        self.store.save(&Singleton, &(), &next)?;
        self.saved = next.0;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::inference::backends::persona_scheduler::preserve::Tokens;

    fn mind(stream: Uuid, generation: u64) -> PreservedMind {
        PreservedMind { persona: stream, owner: crate::inference::backends::persona_scheduler::preserve::Owner::Of(stream), epoch: 1, basis: String::new(), genes: Vec::new(), generation, record: format!("{stream}.{generation:016x}.cpb"), kv: None,
            tokens: Tokens { name: format!("{stream}.{generation:016x}.tok"), count: 0 }, checkpoints: Vec::new(), answered: None }
    }

    // what this catches: a stop that crashes after this record and before its manifest labelling the blocks that
    // still stand with the room of blocks that were never published (A's KV read as B's), or dropping the standing
    // generation's room so her blocks could never be moved to their activity.
    #[test]
    fn a_stop_that_never_publishes_leaves_the_standing_generations_room() {
        let dir = tempfile::tempdir().expect("test: a temp dir"); // expect: the test's own precondition
        let (her, a, b) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
        let mut rooms = ServedRooms::at(dir.path().to_path_buf());
        rooms.served(her, a);
        let first = mind(her, 1);
        rooms.keep(std::slice::from_ref(&first), &[]).expect("test: the first stop's record saves"); // expect: the test's own precondition

        // the next life: resumed from generation 1, she works in room B, and its stop dies before the manifest
        let mut next = ServedRooms::at(dir.path().to_path_buf());
        next.resume(std::slice::from_ref(&first));
        assert_eq!(next.room(her), Some(a), "her resumed blocks are in the room they were preserved with");
        next.served(her, b);
        next.keep(&[mind(her, 2)], &[&first]).expect("test: the second stop's record saves"); // expect: the test's own precondition

        // generation 1 still stands: it reads as A; had generation 2 been published it would read as B
        let mut after = ServedRooms::at(dir.path().to_path_buf());
        after.resume(std::slice::from_ref(&first));
        assert_eq!(after.room(her), Some(a), "the standing generation keeps its own room");
        after.resume(&[mind(her, 2)]);
        assert_eq!(after.room(her), Some(b), "the published generation reads its own");
        // a generation this record never saw names no room
        after.resume(&[mind(her, 3)]);
        assert_eq!(after.room(her), None, "blocks of an unrecorded generation are in no known room");
    }

    // what this catches: a stream resumed and never touched losing its room at the next stop (its blocks are handed
    // over again under a new generation), or a stream whose room was never known being given one.
    #[test]
    fn an_untouched_resumed_stream_keeps_its_room_and_an_unknown_one_gets_none() {
        let dir = tempfile::tempdir().expect("test: a temp dir"); // expect: the test's own precondition
        let (her, other, a) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
        let mut rooms = ServedRooms::at(dir.path().to_path_buf());
        rooms.served(her, a);
        let first = [mind(her, 1), mind(other, 1)];
        rooms.keep(&first, &[]).expect("test: saves"); // expect: the test's own precondition
        let mut next = ServedRooms::at(dir.path().to_path_buf());
        next.resume(&first);
        let second = [mind(her, 2), mind(other, 2)];
        next.keep(&second, &[&first[0], &first[1]]).expect("test: saves"); // expect: the test's own precondition
        let mut after = ServedRooms::at(dir.path().to_path_buf());
        after.resume(&second);
        assert_eq!((after.room(her), after.room(other)), (Some(a), None));
    }
}
