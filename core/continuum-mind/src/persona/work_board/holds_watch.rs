//! Whether what a mind holds may have moved since she last read it (card 982806d3).
//!
//! Her holds are read from the board, and each read costs a walk of her rooms. They move only when a write of
//! this node is read back into the board she reads ([`super::boards::WRITE_READ_BACK`]): a claim she took, a card
//! she let go, a lease the renewal took again. A reader keeps its place in those writes here, so a turn reads
//! her holds again at a new write and never between two.
//!
//! The place is taken BEFORE the read it stands for begins. A write that lands while the read runs is past that
//! place and stays unread, so the next asker reads again: a read that began before a write never counts as
//! having seen it.

use continuum_flow::dataflow::Reader;
use continuum_sage::component::{Bus, Key};

use super::boards::{WriteReadBack, WRITE_READ_BACK};

/// One reader's place in the node's board writes.
#[derive(Clone)]
pub struct HoldsWatch {
    writes: Reader<WriteReadBack>,
    read_through: Option<u64>,
}

/// How far the node's writes stood when a read of her holds began.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Through(Option<u64>);

impl HoldsWatch {
    /// From now, on `bus`: made before her holds are first read.
    pub fn on(bus: &Bus) -> Self {
        Self::over(bus.reader(WRITE_READ_BACK, Key::ONE))
    }

    /// From now, over `writes`.
    pub fn over(writes: Reader<WriteReadBack>) -> Self {
        let read_through = stands(&writes);
        Self { writes, read_through }
    }

    /// `Some` when a write was read back since her holds were last read: where the read about to begin stands.
    pub fn unread(&self) -> Option<Through> {
        let now = stands(&self.writes);
        (now != self.read_through).then_some(Through(now))
    }

    /// Her holds were read by a read that began at `through`.
    pub fn read(&mut self, through: Through) {
        self.read_through = through.0;
    }
}

/// The newest write's number, or none before the first.
fn stands(writes: &Reader<WriteReadBack>) -> Option<u64> {
    writes.latest().map(|newest| newest.revision.through)
}

#[cfg(test)]
mod tests {
    use airc_core::RoomId;
    use continuum_sage::component::Source;

    use super::*;

    // what this catches (Codex on card 982806d3): a read of her holds that began before a write marking that write
    // as seen, so the hands it bound stand for a board that has since moved and nothing reads it again; and a read
    // of her holds on every step when no write landed (a walk of her rooms per generation).
    #[test]
    fn a_write_during_a_read_stays_unread_and_no_write_means_no_read() {
        let mut said = Source::<WriteReadBack>::unnamed(WRITE_READ_BACK, "test-boards");
        let room = RoomId::from_uuid(uuid::Uuid::now_v7());
        let mut watch = HoldsWatch::over(said.reader());
        assert_eq!(watch.unread(), None, "nothing was written: her holds are as last read");

        said.say(WriteReadBack { room });
        let Some(began) = watch.unread() else { panic!("a write read back is news") };
        // a second write lands while the read that began at `began` runs
        said.say(WriteReadBack { room });
        watch.read(began);
        let Some(after) = watch.unread() else { panic!("the write that landed during the read is still unread") };
        assert_ne!(after, began);
        watch.read(after);
        assert_eq!(watch.unread(), None, "read through the newest write");

        // a reader that never read (the board was unreachable) is asked again at the same write
        said.say(WriteReadBack { room });
        assert!(watch.unread().is_some() && watch.unread().is_some(), "asking does not mark it read");
    }
}
