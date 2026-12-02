//! What a block is, where it came from, and a short history of its own states with what each cost (Joel, 2026-12-02:
//! "easy to learn from if the encapsulated object maintains what it is and from where. This makes it far easier to
//! find patterns. Can even keep a small history of its states. You'd find the expensive objects and optimize them").
//! The cache and any learner read it from the block itself: which kinds, from which producers, cost the most making
//! and moving.

use std::collections::VecDeque;
use std::num::NonZeroUsize;
use std::time::Duration;

use parking_lot::Mutex;

use super::watch::Change;
use crate::cause::ElementId;

/// What a block is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    /// A person's or a peer's message.
    Message,
    /// What a tool returned.
    ToolResult,
    /// A file at one revision.
    FileRevision,
    /// A span she generated (her thinking, her answer, her calls).
    Generated,
    /// A perception: an image, a sound, a scene.
    Perception,
    /// A head many sequences open with: identity, tool schemas, a template's control tokens.
    SharedHead,
}

/// What it is and where it came from: the producer occurrence it followed from (a tool call, her turn, a sense).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Origin {
    pub kind: Kind,
    pub from: ElementId,
}

/// One state the block passed through.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Entry {
    /// The frame it happened in (its birth frame for `Born`, its last for `Died`).
    pub frame: u64,
    pub change: Change,
    /// How long making a form took, for `Made`.
    pub took: Option<Duration>,
    /// The bytes the form holds, for `Made`.
    pub bytes: usize,
}

/// What a block has cost over its life.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Cost {
    /// Forms made, and the time making them took.
    pub makes: u64,
    pub making: Duration,
    /// Bytes its made forms hold.
    pub bytes: usize,
}

pub(crate) struct History {
    keep: NonZeroUsize,
    recent: Mutex<(VecDeque<Entry>, Cost, u64)>,
}

impl History {
    pub(crate) fn new(keep: NonZeroUsize, born: u64) -> Self {
        Self { keep, recent: Mutex::new((VecDeque::with_capacity(keep.get()), Cost::default(), born)) }
    }

    /// Record `entry`: the newest `keep` are held, the lifetime cost sums every one.
    pub(crate) fn record(&self, entry: Entry) {
        let mut recent = self.recent.lock();
        let (entries, cost, last) = &mut *recent;
        if let Some(took) = entry.took {
            cost.makes += 1;
            cost.making += took;
            cost.bytes += entry.bytes;
        }
        *last = (*last).max(entry.frame);
        if entries.len() == self.keep.get() {
            entries.pop_front();
        }
        entries.push_back(entry);
    }

    /// The last frame anything happened in.
    pub(crate) fn last_frame(&self) -> u64 {
        self.recent.lock().2
    }

    pub(crate) fn entries(&self) -> Vec<Entry> {
        self.recent.lock().0.iter().copied().collect()
    }

    pub(crate) fn cost(&self) -> Cost {
        self.recent.lock().1
    }
}
