//! What her priced cache decision lowered (`view/cache.rs`), kept across every start.
//!
//! An item's level has one owner at a time. The decision lowers an item because holding it costs her more than reading
//! it again; a later start sized by fresh grants has room and would render it whole again where it stood, and the
//! engine then reads everything behind it again (Delia, IntelMac, 2026-12-27: lowered 12:26Z, raised 13:18Z, 24.8k
//! tokens, lowered again 17:52Z). So the decision's level is a ceiling for every start after it. The item rises only
//! when she asks for it, and then it arrives whole at her tail as any new occurrence does, never in place.
//!
//! The ceiling is part of the item's price: `view/allot.rs` walks a lowered item's ladder from its ceiling, so the
//! grant is spent as if she holds it there, which she does.
//!
//! An item a start collapsed only for want of room is not held here: a start with room still gives it back.

use std::collections::HashMap;

use crate::epoch::SourceId;
use crate::level::Level;

/// The lowest level a decision gave each item: its pointer or its summary.
#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub(super) struct Lowered(HashMap<SourceId, Level>);

impl Lowered {
    /// Keep what a decision lowered: an item only ever goes down here.
    pub(super) fn keep(&mut self, lowered: &HashMap<SourceId, Level>) {
        for (id, level) in lowered {
            let ceiling = if level.detail() <= Level::Pointer.detail() { Level::Pointer } else { Level::Summary };
            let falls = match self.0.get(id) {
                Some(held) => ceiling.detail() < held.detail(),
                None => level.detail() < Level::Full.detail(),
            };
            if falls {
                self.0.insert(id.to_owned(), ceiling); // cold: once per priced decision; the id outlives the decision's map
            }
        }
    }

    /// The most a start shows of `id`: `None` when no decision lowered it.
    pub(super) fn ceiling(&self, id: &SourceId) -> Option<Level> {
        self.0.get(id).copied()
    }

    /// Forget the items `gone` names: they left their owner for good.
    pub(super) fn release(&mut self, gone: impl Fn(&SourceId) -> bool) {
        self.0.retain(|id, _| !gone(id));
    }
}
