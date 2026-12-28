//! A frame's receipts: ordered events on the dataflow's own stream (ONE-FRAME-ONE-MEMORY.md, "The frame's contract").
//! Demand and placements are latest state, a late reader may skip frames of them; these are not: every frame's built,
//! landed and gave, each read once in order, a reader that falls behind reading the topic's durable truth by cursor
//! (`dataflow::stream`). Each names what it was derived from, so a wake or a recomputation with no changed input
//! shows as waste.

use std::time::Duration;

use continuum_flow::dataflow::TopicName;

/// The frame receipts' topic.
pub const FRAMES: TopicName = TopicName("frame/receipts");

/// What an entry of a frame runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// A chunk of her prompt, in tokens.
    Prefill,
    /// Her decode row, composed with the frame's other decode rows into one dispatch.
    Decode,
}

/// One entry of a frame: whose, what, and its unit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Entry<K> {
    pub mind: K,
    pub kind: Kind,
    pub unit: u64,
}

/// A frame's receipts, in the order they happen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Receipt<K> {
    /// The frame as built: its number and its entries, the lead first.
    Built { frame: u64, entries: Vec<Entry<K>> },
    /// Its outputs became readable: the time the dispatch took.
    Landed { frame: u64, took: Duration },
    /// What one entry gave its readers: tokens prefilled, or a decode row (a token).
    Gave { frame: u64, mind: K, kind: Kind, did: u64 },
}
